"""Single-use owned audio-only Realtime relay, no planner, tools or screen."""

import argparse
import asyncio
import json
import logging
import math
import os
import struct
import sys

from websockets.asyncio.server import serve
from websockets.exceptions import ConnectionClosed

from .desktop_cloud import session_data
from .desktop_realtime import CHUNK_BYTES, MAX_CHUNKS, DesktopRealtime, live_route
from .live.base import LiveEvent
from .server import Hub

HEADER = struct.Struct(">BdI")


class CloudInput:
    def __init__(self, spec):
        self.spec = spec
        self.seq = 0

    def audio(self, msg):
        kind, stamp, seq = HEADER.unpack_from(msg)
        pcm = msg[HEADER.size :]
        if (
            kind != 2
            or not math.isfinite(stamp)
            or stamp < 0
            or seq != self.seq + 1
            or seq > MAX_CHUNKS
            or len(pcm) != CHUNK_BYTES
        ):
            raise ValueError("invalid desktop Live input")
        self.seq = seq
        return pcm


class FixtureBackend:
    """Explicit test-only backend. Never creates a provider connection."""

    def __init__(self):
        self.q = asyncio.Queue(maxsize=8)
        self.sent = False

    async def connect(self, system, tools):
        if tools:
            raise ValueError("tools disabled")

    async def send_audio(self, pcm, rate):
        if not self.sent:
            self.sent = True
            await self.q.put(LiveEvent("response_started"))
            await self.q.put(LiveEvent("transcript_out", text="Mock Realtime relay reply"))
            await self.q.put(LiveEvent("audio_out", audio=bytes(CHUNK_BYTES)))
            await self.q.put(LiveEvent("turn_complete"))

    async def events(self):
        while True:
            yield await self.q.get()

    async def close(self):
        pass


async def emit(ws, kind, **data):
    await ws.send(json.dumps({"type": kind, "data": data}, allow_nan=False))


async def input_pump(ws, backend, spec):
    gate = CloudInput(spec)
    async for msg in ws:
        if isinstance(msg, bytes):
            await backend.send_audio(gate.audio(msg), 24000)
        elif json.loads(msg) == {"type": "live.stop", "data": {}}:
            return
        else:
            raise ValueError("unsupported desktop Live event")
    raise ValueError("desktop Live client disconnected")


async def output_pump(ws, backend):
    seq = 0
    user = ""
    agent = ""
    speaking = False
    interrupted = True
    async for ev in backend.events():
        if ev.kind == "activity":
            speaking = ev.active
            if speaking:
                interrupted = True
                user = ""
                agent = ""
            await emit(ws, "live.activity", who="user", active=speaking)
        elif ev.kind == "interrupted":
            agent = ""
            interrupted = True
            await emit(ws, "live.activity", who="agent", active=False, interrupted=True)
        elif ev.kind == "response_started":
            if speaking:
                raise ValueError("response started during speech")
            interrupted = False
            agent = ""
            await emit(ws, "live.activity", who="agent", active=True)
        elif ev.kind == "transcript_in":
            user = (ev.text if ev.final else user + ev.text)[-1000:]
            await emit(ws, "live.transcript", role="user", text=user, final=ev.final)
        elif ev.kind == "transcript_out" and not speaking and not interrupted:
            agent = (agent + ev.text)[-1000:]
            await emit(ws, "live.transcript", role="agent", text=agent, final=False)
        elif ev.kind == "audio_out" and not speaking and not interrupted:
            if not ev.audio or len(ev.audio) % 2 or len(ev.audio) > 96000:
                raise ValueError("invalid desktop Live output")
            for offset in range(0, len(ev.audio), CHUNK_BYTES):
                seq += 1
                await ws.send(HEADER.pack(3, float(seq) / 10, seq) + ev.audio[offset : offset + CHUNK_BYTES])
        elif ev.kind == "turn_complete":
            if agent:
                await emit(ws, "live.transcript", role="agent", text=agent, final=True)
            agent = ""
        elif ev.kind in ("error", "closed", "tool_call", "tool_cancel"):
            raise ValueError("desktop Live provider unavailable")
    raise ValueError("desktop Live provider stream ended")


class CloudHub(Hub):
    def __init__(self, token, spec, backend_factory):
        super().__init__(None, session_token=token)
        self.spec = spec
        self.backend_factory = backend_factory
        self.used = False

    async def websocket(self, ws):
        if self.used or ws.request.path != "/v1/session":
            await ws.close(1008, "desktop Live unavailable")
            return
        self.used = True
        backend = None
        tasks = []
        try:
            async with asyncio.timeout(340):
                session_data(await ws.recv())
                await emit(ws, "session.created", provider=self.spec)
                if json.loads(await ws.recv()) != {
                    "type": "live.start",
                    "data": {"provider": self.spec, "speak": True},
                }:
                    raise ValueError("approved Live selection required")
                backend = self.backend_factory()
                await backend.connect("", [])
                await emit(ws, "live.state", on=True, provider=self.spec, audio_rate=24000)
                inp = asyncio.create_task(input_pump(ws, backend, self.spec))
                out = asyncio.create_task(output_pump(ws, backend))
                tasks = [inp, out]
                done, pending = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
                for task in pending:
                    task.cancel()
                await asyncio.gather(*pending, return_exceptions=True)
                for task in done:
                    task.result()
                if inp not in done:
                    raise ValueError("provider stopped")
                await backend.close()
                backend = None
                await emit(ws, "live.state", on=False, provider=self.spec)
        except ConnectionClosed:
            pass
        except Exception:
            await ws.close(1008, "desktop Live failed or interrupted")
        finally:
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
            if backend is not None:
                await backend.close()


async def run(port, token, spec, endpoint, key, *, fixture=False):
    if live_route(spec)[1] != endpoint:
        raise ValueError("Live endpoint mismatch")
    factory = FixtureBackend if fixture else lambda: DesktopRealtime(spec, endpoint, key)
    logger = logging.getLogger("freefall.desktop.live.cloud")
    logger.setLevel(logging.WARNING)
    logger.propagate = False
    logger.addHandler(logging.NullHandler())
    hub = CloudHub(token, spec, factory)
    async with serve(
        hub.websocket,
        "127.0.0.1",
        port,
        max_size=8192,
        origins=[None],
        logger=logger,
        process_request=hub.authorize_handshake,
    ):
        await asyncio.to_thread(sys.stdin.buffer.read)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--provider", required=True)
    parser.add_argument("--endpoint", required=True)
    parser.add_argument("--fixture", action="store_true")
    args = parser.parse_args()
    token = os.environ.pop("FREEFALL_DESKTOP_SESSION_TOKEN", "")
    key = os.environ.pop("OPENAI_API_KEY", "")
    if not 1 <= args.port <= 65535 or len(token) != 64 or any(c not in "0123456789abcdef" for c in token):
        return 2
    if args.fixture and (args.provider != "openai-realtime:test-model" or key != "test-only-key"):
        return 2
    if not args.fixture and (not key or len(key) > 4096 or any(not 33 <= ord(c) <= 126 for c in key)):
        return 2
    asyncio.run(run(args.port, token, args.provider, args.endpoint, key, fixture=args.fixture))
    return 0


if __name__ == "__main__":
    sys.exit(main())
