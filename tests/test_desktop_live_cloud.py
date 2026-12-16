"""Exercise desktop cloud relay interruption and restart without network access."""

import asyncio
import json

import pytest

from freefall.desktop_live_cloud import HEADER, output_pump
from freefall.desktop_realtime import CHUNK_BYTES
from freefall.live.base import LiveEvent


def test_relay_interruption_and_fresh_response():
    class Socket:
        def __init__(self):
            self.sent = []

        async def send(self, value):
            self.sent.append(value)

    class Backend:
        async def events(self):
            for event in [
                LiveEvent("response_started"),
                LiveEvent("transcript_out", text="old"),
                LiveEvent("audio_out", audio=bytes([1]) * CHUNK_BYTES),
                LiveEvent("activity", active=True),
                LiveEvent("interrupted"),
                LiveEvent("audio_out", audio=bytes([2]) * CHUNK_BYTES),
                LiveEvent("activity", active=False),
                LiveEvent("audio_out", audio=bytes([3]) * CHUNK_BYTES),
                LiveEvent("response_started"),
                LiveEvent("transcript_out", text="new"),
                LiveEvent("audio_out", audio=bytes([4]) * CHUNK_BYTES),
                LiveEvent("turn_complete"),
            ]:
                yield event

    async def scenario():
        ws = Socket()
        with pytest.raises(ValueError, match="provider stream ended"):
            await output_pump(ws, Backend())
        audio = [v for v in ws.sent if isinstance(v, bytes)]
        assert [v[HEADER.size:] for v in audio] == [
            bytes([1]) * CHUNK_BYTES, bytes([4]) * CHUNK_BYTES
        ]
        assert [HEADER.unpack_from(v)[2] for v in audio] == [1, 2]
        messages = [json.loads(v) for v in ws.sent if isinstance(v, str)]
        assert any(m["data"].get("interrupted") is True for m in messages)
        finals = [m["data"]["text"] for m in messages
                  if m["type"] == "live.transcript" and m["data"]["final"]]
        assert finals == ["new"]

    asyncio.run(scenario())
