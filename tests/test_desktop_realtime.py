"""Desktop Realtime transport policy; no external service or actual key."""

import asyncio
import base64
import json
import ssl

import pytest
from websockets.asyncio.server import serve
from websockets.exceptions import InvalidStatus

from freefall.desktop_realtime import CHUNK_BYTES, DirectConnect, DesktopRealtime, live_route
from freefall.providers.base import ProviderError
from freefall.types import Frame

SPEC = "openai-realtime:test-model"
URL = "wss://api.openai.com/v1/realtime?model=test-model"


class FakeSocket:
    def __init__(self, events):
        self.incoming = iter(events)
        self.sent = []
        self.closed = False

    async def __aenter__(self):
        return self

    async def __aexit__(self, *_):
        self.closed = True

    async def recv(self):
        return json.dumps(next(self.incoming))

    async def send(self, raw):
        self.sent.append(json.loads(raw))


def updated(**overrides):
    return {
        "type": "session.updated",
        "session": {"model": "test-model", "tools": [], "output_modalities": ["audio"], **overrides},
    }


def test_route_and_credentials():
    assert live_route(SPEC) == ("test-model", URL)
    for invalid in (
        "openai:test-model",
        "openai-realtime:",
        "openai-realtime:a/b",
        "openai-realtime:a?x",
        "openai-realtime:a:b",
        "openai-realtime:a..b",
        "openai-realtime:a\n",
    ):
        with pytest.raises(ValueError):
            live_route(invalid)
    with pytest.raises(ValueError):
        DesktopRealtime(SPEC, "wss://other.test", "test-only-key")
    with pytest.raises(ValueError):
        DesktopRealtime(SPEC, URL, "bad key")


def test_exact_connection_and_audio_only_protocol():
    async def scenario():
        socket = FakeSocket(
            [
                {"type": "session.created"},
                updated(),
                {"type": "response.created", "response": {"id": "r1"}},
                {
                    "type": "response.output_audio.delta",
                    "response_id": "r1",
                    "delta": base64.b64encode(bytes(CHUNK_BYTES)).decode(),
                },
                {"type": "response.done", "response": {"id": "r1", "status": "completed"}},
                {"type": "response.function_call_arguments.done", "name": "act", "arguments": "{}"},
            ]
        )
        calls = []

        def connector(uri, **kwargs):
            calls.append((uri, kwargs))
            return socket

        backend = DesktopRealtime(SPEC, URL, "test-only-key", connector=connector)
        with pytest.raises(ProviderError):
            await backend.send_audio(bytes(CHUNK_BYTES), 24000)
        await backend.connect("untrusted instructions", [])
        uri, kw = calls[0]
        assert uri == URL and kw["proxy"] is None
        assert kw["ssl"].verify_mode == ssl.CERT_REQUIRED and kw["ssl"].check_hostname
        assert kw["additional_headers"] == {"Authorization": "Bearer test-only-key"}
        update = socket.sent[0]["session"]
        assert update["tools"] == [] and update["tool_choice"] == "none"
        assert update["output_modalities"] == ["audio"]
        assert "untrusted instructions" not in update["instructions"]
        assert update["audio"]["output"]["format"]["rate"] == 24000
        await backend.send_audio(bytes(CHUNK_BYTES), 24000)
        assert socket.sent[-1]["type"] == "input_audio_buffer.append"
        assert len(base64.b64decode(socket.sent[-1]["audio"])) == CHUNK_BYTES
        for bad in (b"", b"x", bytes(CHUNK_BYTES + 2)):
            with pytest.raises(ProviderError):
                await backend.send_audio(bad, 24000)
        with pytest.raises(ProviderError):
            await backend.send_frame(None)
        with pytest.raises(ProviderError):
            await backend.send_text("not approved")
        with pytest.raises(ProviderError):
            await backend.send_tool_result("call", "act", {})
        events = backend.events()
        assert (await anext(events)).kind == "response_started"
        assert (await anext(events)).kind == "audio_out"
        assert (await anext(events)).kind == "turn_complete"
        with pytest.raises(ProviderError):
            await anext(events)
        await backend.close()
        assert socket.closed
        with pytest.raises(ValueError):
            await backend.connect("", [])
        assert len(calls) == 1

    asyncio.run(scenario())


def test_changed_session_is_rejected_before_audio():
    async def scenario():
        socket = FakeSocket([updated(model="other")])
        backend = DesktopRealtime(SPEC, URL, "test-only-key", connector=lambda *a, **kw: socket)
        with pytest.raises(ProviderError):
            await backend.connect("", [])
        assert socket.closed
        with pytest.raises(ProviderError):
            await backend.send_audio(bytes(CHUNK_BYTES), 24000)
        assert len(socket.sent) == 1

    asyncio.run(scenario())


def test_redirect_is_not_followed_even_on_loopback():
    async def scenario():
        seen = []

        async def handler(ws):
            seen.append(ws.request.path)

        def redirect(conn, request):
            if request.path == "/first":
                response = conn.respond(302, "redirect")
                response.headers["Location"] = "/second"
                return response
            return None

        async with serve(handler, "127.0.0.1", 0, process_request=redirect) as server:
            port = server.sockets[0].getsockname()[1]
            with pytest.raises(InvalidStatus):
                async with DirectConnect(f"ws://127.0.0.1:{port}/first", proxy=None):
                    pytest.fail("redirect was followed")
        assert not seen

    asyncio.run(scenario())


def test_interruption_discards_old_audio_and_keeps_session():
    async def scenario():
        def audio(rid, value):
            return {
                "type": "response.output_audio.delta",
                "response_id": rid,
                "delta": base64.b64encode(bytes([value]) * CHUNK_BYTES).decode(),
            }

        socket = FakeSocket(
            [
                updated(),
                {"type": "response.created", "response": {"id": "old"}},
                audio("old", 1),
                {"type": "input_audio_buffer.speech_started"},
                audio("old", 2),
                {"type": "input_audio_buffer.speech_stopped"},
                {"type": "response.created", "response": {"id": "new"}},
                {"type": "response.done", "response": {"id": "old", "status": "cancelled"}},
                audio("old", 3),
                audio("new", 4),
                {"type": "response.done", "response": {"id": "new", "status": "completed"}},
            ]
        )
        backend = DesktopRealtime(SPEC, URL, "test-only-key", connector=lambda *a, **kw: socket)
        await backend.connect("", [])
        try:
            events = backend.events()
            observed = [await anext(events) for _ in range(8)]
            assert [ev.kind for ev in observed] == [
                "response_started",
                "audio_out",
                "activity",
                "interrupted",
                "activity",
                "response_started",
                "audio_out",
                "turn_complete",
            ]
            assert observed[1].audio == bytes([1]) * CHUNK_BYTES
            assert observed[6].audio == bytes([4]) * CHUNK_BYTES
            assert not socket.closed
        finally:
            await backend.close()

    asyncio.run(scenario())


def test_unknown_response_audio_fails_closed():
    async def scenario():
        socket = FakeSocket(
            [
                updated(),
                {
                    "type": "response.output_audio.delta",
                    "response_id": "unknown",
                    "delta": base64.b64encode(bytes(CHUNK_BYTES)).decode(),
                },
            ]
        )
        backend = DesktopRealtime(SPEC, URL, "test-only-key", connector=lambda *a, **kw: socket)
        await backend.connect("", [])
        try:
            with pytest.raises(ProviderError):
                await anext(backend.events())
        finally:
            await backend.close()

    asyncio.run(scenario())


def test_approved_vision_retires_old_images_without_tools():
    async def scenario():
        socket = FakeSocket([updated()])
        backend = DesktopRealtime(SPEC, URL, "test-only-key", connector=lambda *a, **kw: socket, screen=True)
        frame = Frame(b"synthetic", 32, 24, 0)
        with pytest.raises(ProviderError):
            await backend.send_frame(frame)
        await backend.connect("", [])
        for _ in range(3):
            assert await backend.send_frame(frame)
        assert len(backend._images) == 2
        assert any(event["type"] == "conversation.item.delete" for event in socket.sent)
        assert socket.sent[0]["session"]["tools"] == []
        assert socket.sent[0]["session"]["tool_choice"] == "none"
        with pytest.raises(ProviderError):
            await backend.send_frame(frame, "unapproved note")
        with pytest.raises(ProviderError):
            await backend.send_tool_result("call", "act", {})
        await backend.close()

    asyncio.run(scenario())
