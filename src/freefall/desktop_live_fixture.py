"""Owned local Live protocol fixture and explicitly enabled device diagnostic.

No provider keys or remote model. Default fixture accepts synthetic PCM only.

Uses the real LiveAgent pumps and Session wire events, with a fixed
deterministic backend that has no tools, network or device access.
"""

import argparse
import asyncio
import json
import logging
import math
import os
import struct
import sys
import tempfile

from websockets.asyncio.server import serve
from websockets.exceptions import ConnectionClosed

from .config import Config
from .desktop_cloud import session_data
from .live import LiveAgent, LiveEvent, Resolver
from .live.agent import voiced
from .live.fake import FakeLiveBackend
from .server import Hub
from .server.session import Session

SPEC = "fake:windows-live-preview"
HEADER = struct.Struct(">BdI")
# Exactly 100 ms per input or output chunk.
CHUNK = 4800
MAX_CHUNKS = 150
TONE = struct.pack("<h", 2000) * (CHUNK // 2)
SILENCE = bytes(CHUNK)


class PreviewBackend(FakeLiveBackend):
    def __init__(self, *, local_device=False):
        super().__init__("windows-live-preview", script=[[], []], silence_ms=300)
        self.responded = False
        self.local_device = local_device

    async def send_audio(self, pcm, rate):
        if voiced(pcm) and not self._speaking and self.responded:
            await self.q.put(LiveEvent("interrupted"))
        await super().send_audio(pcm, rate)

    async def _respond(self, calls):
        self.responded = True
        await self.q.put(LiveEvent("transcript_out", text="Synthetic Live reply."))
        # A quiet audible diagnostic tone instead of the fixture's DC sample.
        pcm = (
            b"".join(struct.pack("<h", int(900 * math.sin(i * math.tau * 440 / 24000))) for i in range(CHUNK // 2))
            if self.local_device
            else TONE
        )
        await self.q.put(LiveEvent("audio_out", audio=pcm))
        await self.q.put(LiveEvent("turn_complete"))


class LiveInput:
    def __init__(self, *, local_device=False):
        self.local_device = local_device
        self.on = False
        self.used = False
        self.seq = 0

    def accept(self, msg):
        if isinstance(msg, bytes):
            kind, ts, seq = HEADER.unpack_from(msg)
            pcm = msg[HEADER.size :]
            if (
                not self.on
                or kind != 2
                or not math.isfinite(ts)
                or ts < 0
                or seq != self.seq + 1
                or seq > MAX_CHUNKS
                or len(pcm) != CHUNK
                or (not self.local_device and pcm not in (TONE, SILENCE))
            ):
                raise ValueError("invalid synthetic Live input")
            self.seq = seq
            return "audio"
        event = json.loads(msg)
        kind, data = event["type"], event["data"]
        if kind == "live.start" and not self.used and data == {"provider": SPEC, "speak": True}:
            self.on = self.used = True
            return "start"
        if kind == "live.stop" and self.on and data == {}:
            self.on = False
            return "stop"
        raise ValueError("unsupported Live fixture event")


class LiveHub(Hub):
    def __init__(self, cfg, token, *, local_device=False):
        super().__init__(cfg, session_token=token)
        self.used = False
        self.local_device = local_device

    async def websocket(self, ws):
        if self.used or ws.request.path != "/v1/session":
            await ws.close(1008, "Live fixture unavailable")
            return
        self.used = True
        session = Session(self.cfg, ws)
        gate = LiveInput(local_device=self.local_device)
        try:
            async with asyncio.timeout(30):
                await session.create(session_data(await ws.recv()))
                async for msg in ws:
                    action = gate.accept(msg)
                    if action == "start":
                        backend = PreviewBackend(local_device=self.local_device)
                        resolver = Resolver(None, None, session.ring.newest)
                        agent = LiveAgent(session, backend, resolver, None, speak=True)
                        await agent.start()
                        session.live = agent
                        await session.emit("live.state", on=True, provider=SPEC, fps=1.0, audio_rate=24000)
                    elif action == "audio":
                        session.media(msg)
                    else:
                        await session.live_stop()
                        return
        except ConnectionClosed:
            pass
        except Exception:
            await ws.close(1008, "Live fixture protocol rejected")
        finally:
            await session.close()


async def run(port, token, *, local_device=False):
    logger = logging.getLogger("freefall.desktop.live.fixture")
    logger.setLevel(logging.WARNING)
    logger.propagate = False
    logger.addHandler(logging.NullHandler())
    with tempfile.TemporaryDirectory(prefix="freefall-live-fixture-") as directory:
        cfg = Config(
            provider="fake:demo",
            decider="fake",
            stt="fake:search",
            live_provider=SPEC,
            grounder="",
            pointer="",
            app_notes=False,
            log_sessions=False,
            data_dir=directory,
            runs_dir=directory,
            key_envs={},
        )
        hub = LiveHub(cfg, token, local_device=local_device)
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
    parser.add_argument("--local-device", action="store_true")
    args = parser.parse_args()
    token = os.environ.pop("FREEFALL_DESKTOP_SESSION_TOKEN", "")
    if not 1 <= args.port <= 65535 or len(token) != 64 or any(c not in "0123456789abcdef" for c in token):
        return 2
    asyncio.run(run(args.port, token, local_device=args.local_device))
    return 0


if __name__ == "__main__":
    sys.exit(main())
