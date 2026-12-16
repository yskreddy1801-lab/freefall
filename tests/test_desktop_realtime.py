"""Restricted realtime transport: mock provider and local redirect only."""

import asyncio
import base64
import json

import pytest
from websockets.asyncio.server import serve
from websockets.exceptions import InvalidStatus

from freefall import desktop_realtime as rt


def test_route_and_consent():
    route = rt.LiveRoute("gpt-realtime-test")
    assert route.url == "wss://api.openai.com/v1/realtime?model=gpt-realtime-test"
    for model in ("", "../other", "a?x=1", "a/b", "a:b", "a\n"):
        with pytest.raises(ValueError):
            rt.LiveRoute(model)

    async def denied():
        async with rt.open_audio(route, "test-only-key", microphone_approved=True):
            pytest.fail("unapproved playback")

    with pytest.raises(rt.LiveTransportError, match="approval"):
        asyncio.run(denied())


def test_mock_handshake_pcm_and_events(monkeypatch):
    route = rt.LiveRoute("gpt-realtime-test")
    session = rt.setup_message()["session"] | {"model": route.model}
    pcm = b"\0\0" * 2400
    events = [
        {"type": "session.created"},
        {"type": "session.updated", "session": session},
        {"type": "input_audio_buffer.speech_started"},
        {"type": "input_audio_buffer.speech_stopped"},
        {"type": "response.output_audio.delta", "delta": base64.b64encode(pcm).decode()},
        {"type": "response.done", "response": {"status": "cancelled"}},
        {"type": "response.function_call_arguments.done", "arguments": "{}"},
    ]
    sent = []

    class Socket:
        async def recv(self):
            return json.dumps(events.pop(0))

        async def send(self, raw):
            sent.append(json.loads(raw))

    class Connector:
        def __init__(self, url, **kwargs):
            assert url == route.url
            assert kwargs["proxy"] is None
            assert kwargs["ssl"].check_hostname
            assert kwargs["additional_headers"] == {"Authorization": "Bearer test-only-key"}

        async def __aenter__(self):
            return Socket()

        async def __aexit__(self, *exc):
            return False

    monkeypatch.setattr(rt, "NoRedirect", Connector)

    async def exercise():
        async with rt.open_audio(
            route, "test-only-key", microphone_approved=True, playback_approved=True
        ) as conn:
            await conn.send_audio(pcm)
            assert (await conn.receive()).active
            assert not (await conn.receive()).active
            assert (await conn.receive()).audio == pcm
            assert (await conn.receive()).kind == "interrupted"
            with pytest.raises(rt.LiveTransportError):
                await conn.receive()
            with pytest.raises(rt.LiveTransportError):
                await conn.send_audio(pcm)

    asyncio.run(exercise())
    assert sent[0]["session"]["tools"] == []
    assert sent[0]["session"]["tool_choice"] == "none"
    assert sent[1] == {"type": "input_audio_buffer.append", "audio": base64.b64encode(pcm).decode()}
    assert len(sent) == 2


def test_ack_and_audio_bounds():
    route = rt.LiveRoute("test-model")
    session = rt.setup_message()["session"] | {"model": route.model}
    rt.check_session(session, route)
    for update in ({"model": "other"}, {"tools": [{"type": "function"}]}, {"tool_choice": "auto"}):
        with pytest.raises(rt.LiveTransportError):
            rt.check_session(session | update, route)

    class Socket:
        async def send(self, raw):
            pass

    async def exercise():
        conn = rt.AudioConnection(Socket())
        for _ in range(150):
            await conn.send_audio(b"\0" * 4800)
        with pytest.raises(rt.LiveTransportError):
            await conn.send_audio(b"\0\0")

    asyncio.run(exercise())


def test_actual_local_redirect_is_not_followed():
    async def exercise():
        reached = []

        async def target(ws):
            reached.append(True)

        async with serve(target, "127.0.0.1", 0) as destination:
            port = destination.sockets[0].getsockname()[1]

            def redirect(connection, request):
                response = connection.respond(302, "redirect")
                response.headers["Location"] = f"ws://127.0.0.1:{port}/other"
                return response

            async with serve(target, "127.0.0.1", 0, process_request=redirect) as source:
                port = source.sockets[0].getsockname()[1]
                with pytest.raises(InvalidStatus):
                    async with rt.NoRedirect(
                        f"ws://127.0.0.1:{port}/test",
                        proxy=None,
                        additional_headers={"Authorization": "Bearer test-only-key"},
                    ):
                        pytest.fail("redirect followed")
        assert reached == []

    asyncio.run(exercise())
