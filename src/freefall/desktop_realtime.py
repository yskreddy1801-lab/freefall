"""Restricted, audio-only OpenAI Realtime transport for the Windows preview.

The owned desktop_realtime_child is the only new caller. No native GUI
launch mode is enabled yet. No planner, tools, images, config,
proxy, redirects, automatic reconnect, or provider switching.
"""

import asyncio
import base64
import json
import logging
import re
import ssl
from contextlib import asynccontextmanager
from dataclasses import dataclass
from urllib.parse import urlencode

import certifi
from websockets.asyncio.client import connect

from .live.base import LiveEvent

ENDPOINT = "wss://api.openai.com/v1/realtime"
RATE = 24000
CHUNK_LIMIT = 4800
INPUT_LIMIT = RATE * 2 * 15
OUTPUT_LIMIT = RATE * 2 * 60
SESSION_SECONDS = 60
MODEL = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}\Z")
FORMAT = {"type": "audio/pcm", "rate": RATE}


class LiveTransportError(RuntimeError):
    pass


class NoRedirect(connect):
    """websockets 15.0.1 calls this hook before trying a new URI.

    Return the original exception; never forward Authorization to a redirect.
    The dependency is pinned; the local redirect regression guards upgrades.
    """

    def process_redirect(self, exc):
        return exc


@dataclass(frozen=True)
class LiveRoute:
    model: str

    def __post_init__(self):
        if not MODEL.fullmatch(self.model) or ".." in self.model:
            raise ValueError("invalid realtime model identifier")

    @property
    def url(self):
        return ENDPOINT + "?" + urlencode({"model": self.model})

    @property
    def disclosure(self):
        return (
            f"OpenAI Realtime model {self.model}, destination {ENDPOINT}. "
            "Microphone audio is sent to OpenAI; charges and retention apply. "
            "Audio playback may be audible to others. No screen, tools, or computer actions. "
            "Maximum 15 seconds of transmitted microphone audio in a 60-second session."
        )


def setup_message():
    return {
        "type": "session.update",
        "session": {
            "type": "realtime",
            "instructions": "You are a conversational voice assistant. You cannot see or control the computer.",
            "output_modalities": ["audio"],
            "audio": {
                "input": {
                    "format": dict(FORMAT),
                    "turn_detection": {
                        "type": "server_vad",
                        "silence_duration_ms": 300,
                        "create_response": True,
                        "interrupt_response": True,
                    },
                },
                "output": {"format": dict(FORMAT)},
            },
            "tools": [],
            "tool_choice": "none",
        },
    }


def check_session(session, route):
    audio = session.get("audio", {})
    vad = audio.get("input", {}).get("turn_detection", {})
    if (
        session.get("type") != "realtime"
        or session.get("model") != route.model
        or session.get("tools") != []
        or session.get("tool_choice") != "none"
        or session.get("output_modalities") != ["audio"]
        or audio.get("input", {}).get("format") != FORMAT
        or audio.get("output", {}).get("format") != FORMAT
        or vad.get("type") != "server_vad"
        or vad.get("create_response") is not True
        or vad.get("interrupt_response") is not True
    ):
        raise LiveTransportError("provider did not acknowledge the approved session")


def event_json(raw):
    if not isinstance(raw, str):
        raise LiveTransportError("unexpected provider binary message")
    event = json.loads(raw)
    if not isinstance(event, dict) or not isinstance(event.get("type"), str):
        raise LiveTransportError("invalid provider event")
    return event


class AudioConnection:
    """One approved connection; use a single reader and serialized writes."""

    def __init__(self, ws):
        self._ws = ws
        self._lock = asyncio.Lock()
        self._sent = 0
        self._received = 0
        self._closed = False

    async def send_audio(self, pcm):
        async with self._lock:
            if (
                self._closed
                or not isinstance(pcm, bytes)
                or not pcm
                or len(pcm) % 2
                or len(pcm) > CHUNK_LIMIT
                or self._sent + len(pcm) > INPUT_LIMIT
            ):
                self._closed = True
                raise LiveTransportError("invalid or oversized realtime audio")
            self._sent += len(pcm)
            try:
                await asyncio.wait_for(
                    self._ws.send(
                        json.dumps({"type": "input_audio_buffer.append", "audio": base64.b64encode(pcm).decode()})
                    ),
                    2,
                )
            except Exception:
                self._closed = True
                raise LiveTransportError("realtime audio send failed") from None

    async def receive(self):
        """Return only approved conversational events; never dispatch tools."""
        if self._closed:
            raise LiveTransportError("realtime session closed")
        try:
            while True:
                event = event_json(await self._ws.recv())
                kind = event["type"]
                if kind == "response.output_audio.delta":
                    pcm = base64.b64decode(event["delta"], validate=True)
                    if not pcm or len(pcm) % 2 or len(pcm) > 48000 or self._received + len(pcm) > OUTPUT_LIMIT:
                        raise LiveTransportError("invalid realtime voice output")
                    self._received += len(pcm)
                    return LiveEvent("audio_out", audio=pcm)
                if kind in {"response.output_audio_transcript.delta", "response.output_text.delta"}:
                    text = event["delta"]
                    if not isinstance(text, str) or len(text.encode("utf-8")) > 4096:
                        raise LiveTransportError("invalid realtime transcript")
                    return LiveEvent("transcript_out", text=text)
                if kind in {"input_audio_buffer.speech_started", "input_audio_buffer.speech_stopped"}:
                    return LiveEvent("activity", active=kind.endswith("started"))
                if kind == "response.done":
                    status = event.get("response", {}).get("status")
                    if status == "cancelled":
                        return LiveEvent("interrupted")
                    if status != "completed":
                        raise LiveTransportError("realtime response did not complete")
                    return LiveEvent("turn_complete")
                if kind == "error" or "function_call" in kind or kind in {"session.created", "session.updated"}:
                    raise LiveTransportError("unexpected provider event")
                if kind in {"response.output_item.added", "response.output_item.done", "conversation.item.added"}:
                    if event.get("item", {}).get("type") != "message":
                        raise LiveTransportError("non-message provider output rejected")
                # Other lifecycle acknowledgments carry no executable data.
        except Exception:
            self._closed = True
            raise LiveTransportError("realtime receive failed") from None

    def close(self):
        self._closed = True


@asynccontextmanager
async def open_audio(route, credential, *, microphone_approved=False, playback_approved=False):
    if microphone_approved is not True or playback_approved is not True:
        raise LiveTransportError("separate microphone and playback approval required")
    if not isinstance(route, LiveRoute) or not isinstance(credential, str) or not credential:
        raise LiveTransportError("invalid realtime selection")
    if len(credential) > 4096 or any(not 33 <= ord(c) <= 126 for c in credential):
        raise LiveTransportError("invalid realtime credential")
    logger = logging.getLogger("freefall.desktop.realtime")
    logger.setLevel(logging.WARNING)
    logger.propagate = False
    if not logger.handlers:
        logger.addHandler(logging.NullHandler())
    try:
        async with asyncio.timeout(SESSION_SECONDS):
            async with NoRedirect(
                route.url,
                ssl=ssl.create_default_context(cafile=certifi.where()),
                additional_headers={"Authorization": f"Bearer {credential}"},
                proxy=None,
                open_timeout=10,
                close_timeout=2,
                max_size=131072,
                max_queue=8,
                compression=None,
                logger=logger,
            ) as ws:
                first = event_json(await asyncio.wait_for(ws.recv(), 5))
                if first["type"] != "session.created":
                    raise LiveTransportError("missing realtime session")
                await asyncio.wait_for(ws.send(json.dumps(setup_message())), 2)
                ack = event_json(await asyncio.wait_for(ws.recv(), 5))
                if ack["type"] != "session.updated":
                    raise LiveTransportError("missing realtime configuration acknowledgment")
                check_session(ack["session"], route)
                connection = AudioConnection(ws)
                try:
                    yield connection
                finally:
                    connection.close()
    except Exception:
        # Provider errors can echo credentials or transcript contents.
        raise LiveTransportError("restricted realtime session failed") from None
