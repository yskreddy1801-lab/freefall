"""Local speech protocol tests; no real speech, network, or model download."""

import asyncio
import json
import os
import struct
import threading
from types import SimpleNamespace

import pytest

from freefall import desktop_speech
from freefall.desktop_speech import MAX_PCM, ModelVerificationError, SpeechHub, SpeechStageError, Utterance, transcribe

BEGIN = json.dumps({"type": "speech.begin", "data": {"rate": 24000}})
END = json.dumps({"type": "input.audio.end", "data": {}})


def packet(seq, pcm=b"\0\0", kind=2):
    return struct.pack(">BdI", kind, 0.0, seq) + pcm


def test_bounded_single_utterance():
    u = Utterance()
    assert u.accept(BEGIN) is None
    for seq in range(1, 16):
        assert u.accept(packet(seq, b"\0" * 48000)) is None
    assert len(u.pcm) == MAX_PCM
    with pytest.raises(ValueError):
        u.accept(packet(16))
    assert len(u.accept(END)) == MAX_PCM
    with pytest.raises(ValueError):
        u.accept(END)


@pytest.mark.parametrize("bad", [packet(1, kind=1), packet(1, b"x"), packet(2), packet(1, b""), END])
def test_rejects_bad_audio(bad):
    u = Utterance()
    u.accept(BEGIN)
    with pytest.raises(ValueError):
        u.accept(bad)


def test_silence_and_explicit_fixture():
    assert asyncio.run(transcribe(b"\0" * 48000)) == ""
    assert asyncio.run(transcribe(b"\0" * 48000, fixture=True)) == "local speech transport fixture"


class SpeechSocket:
    request = SimpleNamespace(path="/v1/session")

    def __init__(self, inputs):
        self.inputs = iter(inputs)
        self.sent = []
        self.closed = []

    async def recv(self):
        return next(self.inputs)

    async def send(self, value):
        self.sent.append(json.loads(value))

    async def close(self, *args):
        self.closed.append(args)


@pytest.mark.parametrize(
    "error,code",
    [
        (ModelVerificationError("private model path"), "model_unavailable"),
        (RuntimeError("private inference detail"), "inference_failed"),
        (TimeoutError("private inference timeout detail"), "inference_timeout"),
        (SpeechStageError("model_verify_timeout"), "model_verify_timeout"),
        (SpeechStageError("model_load_timeout"), "model_load_timeout"),
        (SpeechStageError("model_load_failed"), "model_load_failed"),
        (SpeechStageError("private diagnostic not in allowlist"), "inference_failed"),
    ],
)
def test_worker_errors_are_bounded_codes(monkeypatch, error, code):
    async def fail(*args, **kwargs):
        raise error

    monkeypatch.setattr(desktop_speech, "transcribe", fail)
    socket = SpeechSocket([BEGIN, packet(1), END])
    asyncio.run(SpeechHub("a" * 64).websocket(socket))
    assert socket.sent == [{"type": "speech.error", "data": {"code": code}}]
    assert socket.closed[0][0] == 1008


def test_invalid_audio_gets_distinct_error():
    socket = SpeechSocket([BEGIN, packet(2)])
    asyncio.run(SpeechHub("a" * 64).websocket(socket))
    assert socket.sent == [{"type": "speech.error", "data": {"code": "audio_invalid"}}]


def test_one_shot_server_does_not_heartbeat_during_inference(monkeypatch):
    from contextlib import asynccontextmanager

    captured = {}

    @asynccontextmanager
    async def fake_serve(*args, **kwargs):
        captured.update(kwargs)
        yield

    monkeypatch.setattr(desktop_speech, "serve", fake_serve)
    monkeypatch.setattr(desktop_speech, "wait_for_parent", lambda fd: None)
    asyncio.run(desktop_speech.run(12345, "a" * 64, False, 0))
    assert captured["ping_interval"] is None
    assert captured["max_size"] == 48013
    assert captured["process_request"] is not None


def test_worker_distinguishes_model_load_and_decode(monkeypatch):
    monkeypatch.setattr(desktop_speech, "heard_speech", lambda *_: True)
    monkeypatch.setattr(desktop_speech, "verify_model", lambda: None)
    stages = []

    class TestModel:
        def __init__(self, spec):
            assert spec == "whisper:small"

        async def warm(self):
            stages.append("load")

        async def transcribe(self, pcm, rate):
            assert rate == 24000
            stages.append("decode")
            return "hello world"

    monkeypatch.setattr(desktop_speech, "LocalTranscription", TestModel)
    assert asyncio.run(transcribe(bytes(48000))) == "hello world"
    assert stages == ["load", "decode"]


def test_model_load_timeout_is_classified(monkeypatch):
    monkeypatch.setattr(desktop_speech, "heard_speech", lambda *_: True)
    monkeypatch.setattr(desktop_speech, "verify_model", lambda: None)
    monkeypatch.setattr(desktop_speech, "LOAD_TIMEOUT", 0.01)

    class SlowModel:
        def __init__(self, spec):
            pass

        async def warm(self):
            await asyncio.sleep(1)

    monkeypatch.setattr(desktop_speech, "LocalTranscription", SlowModel)
    with pytest.raises(SpeechStageError, match="model_load_timeout"):
        asyncio.run(transcribe(bytes(48000)))


def test_parent_lifetime_read_waits_on_private_pipe_until_eof():
    read_fd, write_fd = os.pipe()
    parent_fd = desktop_speech.isolate_lifetime_pipe(read_fd)
    done = threading.Event()

    def watch():
        desktop_speech.wait_for_parent(parent_fd)
        done.set()

    worker = threading.Thread(target=watch, daemon=True)
    worker.start()
    try:
        assert parent_fd != read_fd
        assert not os.get_inheritable(parent_fd)
        assert not os.get_inheritable(read_fd)
        assert not done.wait(0.05)
        # Native imports may inspect stdin even while the lifetime watcher
        # blocks. Its original descriptor must now be NUL, not the pipe.
        assert os.read(read_fd, 1) == b""
        os.fstat(read_fd)
        os.write(write_fd, b"unexpected data")
        assert not done.wait(0.05)
    finally:
        os.close(write_fd)
        worker.join(2)
        os.close(parent_fd)
        os.close(read_fd)
    assert done.is_set()


def test_model_load_diagnostics_are_symbolic_and_bounded(monkeypatch):
    def fake_frames():
        frame = SimpleNamespace(
            f_globals={"__name__": "onnxruntime.capi"},
            f_code=SimpleNamespace(co_name="initialize"),
            f_lineno=123,
            f_back=SimpleNamespace(
                f_globals={"__name__": "private.module"},
                f_code=SimpleNamespace(co_name="secret"),
                f_lineno=456,
                f_back=None,
            ),
        )
        return {1: frame}

    monkeypatch.setattr(desktop_speech.sys, "_current_frames", fake_frames)
    assert desktop_speech.model_load_diagnostics() == ("onnxruntime.capi:initialize:123",)


def test_model_load_timeout_preserves_symbolic_diagnostics(monkeypatch):
    async def fail(*args, **kwargs):
        raise SpeechStageError("model_load_timeout", ("onnxruntime.capi:initialize:123",))

    monkeypatch.setattr(desktop_speech, "transcribe", fail)
    socket = SpeechSocket([BEGIN, packet(1), END])
    asyncio.run(SpeechHub("a" * 64).websocket(socket))
    assert socket.sent == [
        {
            "type": "speech.error",
            "data": {"code": "model_load_timeout", "diagnostics": ["onnxruntime.capi:initialize:123"]},
        }
    ]
