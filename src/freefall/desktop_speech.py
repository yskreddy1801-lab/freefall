"""One-shot authenticated Windows local speech worker.

Accept only bounded PCM16 24 kHz mono audio. No planner, model download,
remote STT, configuration loading, screen, or cloud session.
"""

import argparse
import asyncio
import hashlib
import json
import logging
import math
import os
import re
import struct
import sys

from websockets.asyncio.server import serve
from websockets.exceptions import ConnectionClosed

from .audio.local_speech import MODELS, LocalTranscription, model_dir, problem
from .audio.utterance import clean_transcript, heard_speech
from .server import Hub

RATE = 24000
MAX_PCM = RATE * 2 * 15
HEADER = struct.Struct(">BdI")
MODEL = "whisper:small"
RECEIVE_TIMEOUT = 10
VERIFY_TIMEOUT = 15
LOAD_TIMEOUT = 60
INFERENCE_TIMEOUT = 180
TOTAL_WORK_TIMEOUT = VERIFY_TIMEOUT + LOAD_TIMEOUT + INFERENCE_TIMEOUT + 5


class ModelVerificationError(ValueError):
    """The installed model failed its readiness or integrity check."""


class SpeechStageError(RuntimeError):
    """A fixed, safe stage code; the client must still enforce its deadline."""

    def __init__(self, code, diagnostics=()):
        super().__init__(code)
        self.diagnostics = diagnostics


def model_load_diagnostics():
    """Bounded symbolic stacks; no filenames, arguments, locals or exception text."""
    modules = (
        "freefall.audio.local_speech",
        "onnx_asr",
        "onnxruntime",
        "numpy",
        "sympy",
        "platform",
        "subprocess",
        "importlib",
        "_frozen_importlib",
        "_frozen_importlib_external",
        "ctypes",
        "coloredlogs",
        "humanfriendly",
        "colorama",
        "pyreadline3",
        "threading",
    )
    result = []
    for frame in sys._current_frames().values():
        depth = 0
        while frame is not None and depth < 64 and len(result) < 32:
            module = frame.f_globals.get("__name__", "")
            function = frame.f_code.co_name
            if (
                isinstance(module, str)
                and any(module == name or module.startswith(name + ".") for name in modules)
                and re.fullmatch(r"[a-zA-Z0-9_.<>]{1,120}", module)
                and re.fullmatch(r"[a-zA-Z0-9_.<>]{1,80}", function)
            ):
                result.append(f"{module}:{function}:{frame.f_lineno}")
            frame = frame.f_back
            depth += 1
    return tuple(result)


def isolate_lifetime_pipe(fd):
    """Keep the parent's pipe private, and present NUL as standard input."""
    parent_fd = os.dup(fd)
    try:
        os.set_inheritable(parent_fd, False)
        null_fd = os.open(os.devnull, os.O_RDONLY | getattr(os, "O_BINARY", 0))
        try:
            # Windows native DLL initialization can inspect fd 0 (including
            # NumPy's BLAS runtime). A pending read on the original pipe can
            # deadlock that inspection, even when using unbuffered os.read.
            # Redirect fd 0 to NUL before starting any lifetime reader.
            os.dup2(null_fd, fd, inheritable=False)
        finally:
            os.close(null_fd)
    except BaseException:
        os.close(parent_fd)
        raise
    return parent_fd


def wait_for_parent(fd):
    # The parent writes no data; EOF (or a broken pipe) means it has gone away.
    try:
        while os.read(fd, 4096):
            pass
    except BrokenPipeError:
        return


class Utterance:
    def __init__(self):
        self.pcm = bytearray()
        self.seq = 0
        self.started = False
        self.ended = False

    def accept(self, msg):
        if self.ended:
            raise ValueError("utterance ended")
        if not self.started:
            if not isinstance(msg, str) or json.loads(msg) != {"type": "speech.begin", "data": {"rate": RATE}}:
                raise ValueError("expected speech.begin")
            self.started = True
            return None
        if isinstance(msg, bytes):
            kind, stamp, seq = HEADER.unpack_from(msg)
            pcm = msg[HEADER.size :]
            if (
                kind != 2
                or not math.isfinite(stamp)
                or stamp < 0
                or seq != self.seq + 1
                or not pcm
                or len(pcm) % 2
                or len(pcm) > RATE * 2
                or len(self.pcm) + len(pcm) > MAX_PCM
            ):
                raise ValueError("invalid audio packet")
            self.seq = seq
            self.pcm.extend(pcm)
            return None
        if json.loads(msg) != {"type": "input.audio.end", "data": {}} or not self.pcm:
            raise ValueError("invalid utterance end")
        self.ended = True
        return bytes(self.pcm)


def verify_model():
    if problem(MODEL):
        raise ModelVerificationError("installed local speech model required")
    folder = model_dir(MODEL)
    try:
        for name, (_, size, expected) in MODELS[MODEL].files.items():
            with (folder / name).open("rb") as file:
                digest = hashlib.file_digest(file, "sha256").hexdigest()
            if (folder / name).stat().st_size != size or digest != expected:
                raise ModelVerificationError("local speech model integrity check failed")
    except OSError as exc:
        raise ModelVerificationError("local speech model could not be read") from exc


async def transcribe(pcm, *, fixture=False):
    if fixture:
        return "local speech transport fixture"
    if not heard_speech(pcm, RATE):
        return ""
    try:
        await asyncio.wait_for(asyncio.to_thread(verify_model), VERIFY_TIMEOUT)
    except TimeoutError as exc:
        raise SpeechStageError("model_verify_timeout") from exc
    model = LocalTranscription(MODEL)
    try:
        await asyncio.wait_for(model.warm(), LOAD_TIMEOUT)
    except TimeoutError as exc:
        raise SpeechStageError("model_load_timeout", model_load_diagnostics()) from exc
    except Exception as exc:
        raise SpeechStageError("model_load_failed") from exc
    try:
        text = clean_transcript(await asyncio.wait_for(model.transcribe(pcm, RATE), INFERENCE_TIMEOUT))
    except TimeoutError as exc:
        raise SpeechStageError("inference_timeout") from exc
    if len(text.encode("utf-8")) > 16384:
        raise ValueError("transcript too large")
    return text


class SpeechHub(Hub):
    def __init__(self, token, *, fixture=False):
        super().__init__(None, session_token=token)
        self.fixture = fixture
        self.used = False

    async def websocket(self, ws):
        if self.used or ws.request.path != "/v1/session":
            await ws.close(1008, "speech session unavailable")
            return
        self.used = True
        utterance = Utterance()
        stage = "audio"
        try:
            async with asyncio.timeout(RECEIVE_TIMEOUT):
                while (pcm := utterance.accept(await ws.recv())) is None:
                    pass
            stage = "inference"
            text = await asyncio.wait_for(transcribe(pcm, fixture=self.fixture), TOTAL_WORK_TIMEOUT)
            await ws.send(json.dumps({"type": "speech.result", "data": {"text": text}}))
        except ConnectionClosed:
            pass
        except TimeoutError:
            await self.failure(ws, "audio_timeout" if stage == "audio" else "inference_timeout")
        except ModelVerificationError:
            await self.failure(ws, "model_unavailable")
        except SpeechStageError as exc:
            code = str(exc)
            if code not in {"model_verify_timeout", "model_load_timeout", "model_load_failed", "inference_timeout"}:
                code = "inference_failed"
            await self.failure(ws, code, exc.diagnostics if code == "model_load_timeout" else ())
        except Exception:
            await self.failure(ws, "audio_invalid" if stage == "audio" else "inference_failed")
        finally:
            utterance.pcm.clear()

    @staticmethod
    async def failure(ws, code, diagnostics=()):
        # Never forward exception messages, paths or audio. On a model-load
        # timeout include only bounded symbolic runtime stacks for diagnosis.
        data = {"code": code}
        if diagnostics:
            data["diagnostics"] = diagnostics
        try:
            await ws.send(json.dumps({"type": "speech.error", "data": data}))
            await ws.close(1008, "local speech request failed")
        except ConnectionClosed:
            pass


async def run(port, token, fixture, parent_fd):
    logger = logging.getLogger("freefall.desktop.speech")
    logger.setLevel(logging.WARNING)
    logger.propagate = False
    logger.addHandler(logging.NullHandler())
    hub = SpeechHub(token, fixture=fixture)
    async with serve(
        hub.websocket,
        "127.0.0.1",
        port,
        max_size=48013,
        # The owned loopback process handles one bounded utterance; a
        # heartbeat must not abort CPU-heavy inference. Request and client
        # deadlines still bound the operation, and stdin EOF owns lifetime.
        ping_interval=None,
        origins=[None],
        logger=logger,
        process_request=hub.authorize_handshake,
    ):
        await asyncio.to_thread(wait_for_parent, parent_fd)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--fixture", action="store_true")
    args = parser.parse_args()
    token = os.environ.pop("FREEFALL_DESKTOP_SESSION_TOKEN", "")
    if not 1 <= args.port <= 65535 or len(token) != 64 or any(c not in "0123456789abcdef" for c in token):
        return 2
    parent_fd = isolate_lifetime_pipe(sys.stdin.fileno())
    try:
        asyncio.run(run(args.port, token, args.fixture, parent_fd))
    finally:
        os.close(parent_fd)
    return 0


if __name__ == "__main__":
    sys.exit(main())
