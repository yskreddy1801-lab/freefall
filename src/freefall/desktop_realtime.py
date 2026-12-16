"""Restricted audio-only OpenAI Realtime transport for Windows desktop.

This adapter is not yet wired into the native Live window. No connection
is made until the owning session calls connect after user consent. The
existing general-purpose Live backend remains unchanged.
"""

import asyncio
import json
import logging
import re
import ssl

import certifi
from websockets.asyncio.client import connect

from .live.openai import OpenAIRealtimeBackend
from .providers.base import ProviderError

_PREFIX = "openai-realtime:"
_MODEL = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}\Z")
ENDPOINT = "wss://api.openai.com/v1/realtime"
MAX_CHUNKS = 150
CHUNK_BYTES = 4800
INSTRUCTIONS = "You are an audio-only conversational assistant. Respond to the user's speech. You have no tools or screen."


def live_route(spec):
    if not isinstance(spec, str) or not spec.startswith(_PREFIX):
        raise ValueError("unsupported desktop Live provider")
    model = spec[len(_PREFIX) :]
    if not _MODEL.fullmatch(model) or ".." in model:
        raise ValueError("invalid desktop Live model")
    return model, f"{ENDPOINT}?model={model}"


class DirectConnect(connect):
    """websockets 15.0.1 returns an exception instead of following a redirect."""

    def process_redirect(self, exc):
        return exc


class DesktopRealtime(OpenAIRealtimeBackend):
    """One fixed, non-reconnecting audio-only session; no tools or images."""

    def __init__(self, spec, endpoint, credential, *, connector=DirectConnect):
        model, expected = live_route(spec)
        if endpoint != expected:
            raise ValueError("approved Live endpoint changed")
        if not isinstance(credential, str) or not credential or len(credential) > 4096:
            raise ValueError("invalid Live credential")
        if any(not 33 <= ord(c) <= 126 for c in credential):
            raise ValueError("invalid Live credential")
        super().__init__(model, api_key=credential, speak=True)
        self._endpoint = expected
        self._connector = connector
        self._attempted = False
        self._ready = False
        self._chunks = 0

    def url(self):
        return self._endpoint

    def session_update(self, system, tools):
        if tools:
            raise ValueError("desktop Live tools disabled")
        update = super().session_update(INSTRUCTIONS, [])
        session = update["session"]
        session["tool_choice"] = "none"
        session["audio"]["output"] = {"format": {"type": "audio/pcm", "rate": 24000}}
        return update

    async def connect(self, system, tools):
        if self._attempted or tools:
            raise ValueError("desktop Live is single-use and tool-free")
        self._attempted = True
        logger = logging.getLogger("freefall.desktop.realtime")
        logger.setLevel(logging.WARNING)
        logger.propagate = False
        logger.addHandler(logging.NullHandler())
        cm = self._connector(
            self._endpoint,
            ssl=ssl.create_default_context(cafile=certifi.where()),
            additional_headers={"Authorization": f"Bearer {self._key}"},
            proxy=None,
            open_timeout=10,
            close_timeout=2,
            max_size=1 << 20,
            max_queue=8,
            compression=None,
            logger=logger,
        )
        try:
            self._ws = await cm.__aenter__()
            self._cm = cm
            await self._send(self.session_update(INSTRUCTIONS, []))
            # No audio until the service acknowledges the requested session.
            # The parent parser does not wait for this acknowledgement.
            async with asyncio.timeout(10):
                while True:
                    raw = await self._ws.recv()
                    event = json.loads(raw)
                    kind = event.get("type")
                    if kind == "session.updated":
                        session = event.get("session") or {}
                        if session.get("model") != self.model or session.get("tools") != []:
                            raise ValueError("provider changed approved Live session")
                        if session.get("output_modalities") != ["audio"]:
                            raise ValueError("provider changed Live output")
                        self._ready = True
                        break
                    if kind != "session.created":
                        raise ValueError("unexpected Live startup event")
        except asyncio.CancelledError:
            await self.close()
            raise
        except Exception:
            await self.close()
            raise ProviderError("approved Realtime connection failed") from None

    async def send_audio(self, pcm, rate):
        if not self._ready or rate != 24000 or len(pcm) != CHUNK_BYTES or self._chunks >= MAX_CHUNKS:
            raise ProviderError("invalid or expired desktop Live audio stream")
        self._chunks += 1
        try:
            async with asyncio.timeout(2):
                await super().send_audio(pcm, rate)
        except Exception:
            raise ProviderError("desktop Live audio send failed") from None

    async def send_frame(self, frame, note=""):
        raise ProviderError("desktop Live screen sharing disabled")

    async def send_text(self, text):
        raise ProviderError("desktop Live text input disabled")

    async def send_tool_result(self, call_id, name, result):
        raise ProviderError("desktop Live tools disabled")

    async def events(self):
        try:
            async for event in super().events():
                if event.kind in ("tool_call", "error"):
                    raise ProviderError("desktop Live unexpected provider event")
                if event.kind == "audio_out" and (not event.audio or len(event.audio) % 2 or len(event.audio) > 96000):
                    raise ProviderError("invalid desktop Live audio response")
                if event.kind in ("transcript_in", "transcript_out") and len(event.text.encode("utf-8")) > 4096:
                    raise ProviderError("desktop Live transcript too large")
                yield event
        except Exception:
            raise ProviderError("desktop Live provider stream failed") from None

    async def close(self):
        self._ready = False
        await super().close()
