"""Single-use authenticated audio-only bridge to the restricted Realtime adapter."""

import argparse
import asyncio
import json
import logging
import math
import os
import struct
import sys
from contextlib import asynccontextmanager

from websockets.asyncio.server import serve
from websockets.exceptions import ConnectionClosed

from .desktop_realtime import CHUNK_LIMIT, INPUT_LIMIT, SESSION_SECONDS, LiveRoute, open_audio
from .live.base import LiveEvent
from .server import Hub

HEADER = struct.Struct(">BdI")
FIXTURE_MODEL = "fixture-audio"
FIXTURE_PCM = b"\x00\x00" * 2400


class InputGate:
    def __init__(self, model, *, fixture=False):
        self.model = model
        self.fixture = fixture
        self.started = False
        self.stopped = False
        self.seq = 0
        self.total = 0

    def accept(self, raw):
        if self.stopped:
            raise ValueError("session ended")
        if isinstance(raw, bytes):
            kind, ts, seq = HEADER.unpack_from(raw)
            pcm = raw[HEADER.size :]
            if (
                not self.started
                or kind != 2
                or not math.isfinite(ts)
                or ts < 0
                or seq != self.seq + 1
                or not pcm
                or len(pcm) % 2
                or len(pcm) > CHUNK_LIMIT
                or self.total + len(pcm) > INPUT_LIMIT
                or (self.fixture and pcm != FIXTURE_PCM)
            ):
                raise ValueError("invalid realtime audio packet")
            self.seq = seq
            self.total += len(pcm)
            return pcm
        event = json.loads(raw)
        if not self.started:
            data = event.get("data")
            if (
                event.get("type") != "realtime.start"
                or not isinstance(data, dict)
                or set(data) != {"model", "microphone", "playback"}
                or data["model"] != self.model
                or data["microphone"] is not True
                or data["playback"] is not True
            ):
                raise ValueError("realtime approval required")
            self.started = True
            return "start"
        if event == {"type": "realtime.stop", "data": {}}:
            self.stopped = True
            return "stop"
        raise ValueError("unsupported realtime event")


class FixtureConnection:
    def __init__(self):
        self.events = asyncio.Queue(maxsize=16)

    async def send_audio(self, pcm):
        if pcm != FIXTURE_PCM:
            raise ValueError("nonfixture audio")
        for event in (
            LiveEvent("activity", active=True),
            LiveEvent("activity", active=False),
            LiveEvent("audio_out", audio=FIXTURE_PCM),
            LiveEvent("transcript_out", text="Fixture reply."),
            LiveEvent("turn_complete"),
        ):
            self.events.put_nowait(event)

    async def receive(self):
        return await self.events.get()


@asynccontextmanager
async def fixture_connection():
    yield FixtureConnection()


async def emit(ws, kind, **data):
    await asyncio.wait_for(ws.send(json.dumps({"type": kind, "data": data})), 2)


async def pump(ws, connection, gate):
    """Cancel both directions before acknowledging a stop."""

    async def input_loop():
        async for raw in ws:
            item = gate.accept(raw)
            if item == "stop":
                return
            await connection.send_audio(item)
        raise ValueError("local client disconnected")

    async def output_loop():
        seq = 0
        while True:
            ev = await connection.receive()
            if ev.kind == "audio_out":
                seq += 1
                await asyncio.wait_for(ws.send(HEADER.pack(3, 0.0, seq) + ev.audio), 2)
            elif ev.kind == "transcript_out":
                await emit(ws, "realtime.transcript", text=ev.text)
            elif ev.kind == "activity":
                await emit(ws, "realtime.activity", active=ev.active)
            elif ev.kind == "interrupted":
                await emit(ws, "realtime.interrupted")
            elif ev.kind == "turn_complete":
                await emit(ws, "realtime.turn")
            else:
                raise ValueError("unsupported provider output")

    tasks = [asyncio.create_task(input_loop()), asyncio.create_task(output_loop())]
    try:
        done, _ = await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
        for task in done:
            task.result()
    finally:
        for task in tasks:
            task.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)


class RealtimeHub(Hub):
    def __init__(self, token, route, credential, *, fixture=False):
        super().__init__(None, session_token=token)
        self.route = route
        self.credential = credential
        self.fixture = fixture
        self.used = False

    async def websocket(self, ws):
        if self.used or ws.request.path != "/v1/session":
            await ws.close(1008, "realtime session unavailable")
            return
        self.used = True
        gate = InputGate(self.route.model, fixture=self.fixture)
        try:
            async with asyncio.timeout(SESSION_SECONDS):
                gate.accept(await asyncio.wait_for(ws.recv(), 10))
                cm = (
                    fixture_connection()
                    if self.fixture
                    else open_audio(
                        self.route,
                        self.credential,
                        microphone_approved=True,
                        playback_approved=True,
                    )
                )
                async with cm as connection:
                    await emit(ws, "realtime.ready", model=self.route.model, rate=24000)
                    await pump(ws, connection, gate)
                await emit(ws, "realtime.stopped")
        except ConnectionClosed:
            pass
        except Exception:
            await ws.close(1008, "restricted realtime session failed")


async def run(port, token, route, credential, fixture):
    logger = logging.getLogger("freefall.desktop.realtime.child")
    logger.setLevel(logging.WARNING)
    logger.propagate = False
    logger.addHandler(logging.NullHandler())
    hub = RealtimeHub(token, route, credential, fixture=fixture)
    async with serve(
        hub.websocket,
        "127.0.0.1",
        port,
        max_size=8192,
        max_queue=4,
        origins=[None],
        logger=logger,
        process_request=hub.authorize_handshake,
    ):
        await asyncio.to_thread(sys.stdin.buffer.read)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--model")
    mode.add_argument("--fixture", action="store_true")
    args = parser.parse_args()
    token = os.environ.pop("FREEFALL_DESKTOP_SESSION_TOKEN", "")
    credential = os.environ.pop("OPENAI_API_KEY", "")
    if not 1 <= args.port <= 65535 or len(token) != 64 or any(c not in "0123456789abcdef" for c in token):
        return 2
    if args.fixture and credential:
        return 2
    try:
        route = LiveRoute(FIXTURE_MODEL if args.fixture else args.model)
    except ValueError:
        return 2
    if not args.fixture and (
        not credential or len(credential) > 4096 or any(not 33 <= ord(c) <= 126 for c in credential)
    ):
        return 2
    asyncio.run(run(args.port, token, route, credential, args.fixture))
    return 0


if __name__ == "__main__":
    sys.exit(main())
