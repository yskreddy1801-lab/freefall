"""Realtime bridge gate and local authenticated fixture tests."""

import asyncio
import json

import pytest
from websockets.asyncio.client import connect
from websockets.asyncio.server import serve
from websockets.exceptions import InvalidStatus

from freefall.desktop_realtime import LiveRoute
from freefall.desktop_realtime_child import FIXTURE_MODEL, FIXTURE_PCM, HEADER, InputGate, RealtimeHub

START = json.dumps({"type": "realtime.start", "data": {"model": FIXTURE_MODEL, "microphone": True, "playback": True}})
STOP = json.dumps({"type": "realtime.stop", "data": {}})


def test_gate_rejects_unapproved_and_non_audio():
    g = InputGate(FIXTURE_MODEL, fixture=True)
    with pytest.raises(ValueError):
        g.accept(HEADER.pack(2, 0.0, 1) + FIXTURE_PCM)
    with pytest.raises(ValueError):
        g.accept(START.replace("true", "1"))
    assert g.accept(START) == "start"
    for bad in (
        HEADER.pack(1, 0.0, 1) + FIXTURE_PCM,
        HEADER.pack(2, 0.0, 2) + FIXTURE_PCM,
        HEADER.pack(2, 0.0, 1) + b"\1\0",
        json.dumps({"type": "input.text.append", "data": {"text": "test"}}),
    ):
        with pytest.raises(ValueError):
            g.accept(bad)
    assert g.accept(HEADER.pack(2, 0.0, 1) + FIXTURE_PCM) == FIXTURE_PCM
    assert g.accept(STOP) == "stop"
    with pytest.raises(ValueError):
        g.accept(START)


def test_authenticated_child_fixture():
    async def exercise():
        token = "a" * 64
        hub = RealtimeHub(token, LiveRoute(FIXTURE_MODEL), "", fixture=True)
        async with serve(hub.websocket, "127.0.0.1", 0, process_request=hub.authorize_handshake) as server:
            url = f"ws://127.0.0.1:{server.sockets[0].getsockname()[1]}/v1/session"
            with pytest.raises(InvalidStatus):
                async with connect(url, proxy=None):
                    pytest.fail("unauthorized connection accepted")
            async with connect(url, proxy=None, additional_headers={"Authorization": f"Bearer {token}"}) as ws:
                await ws.send(START)
                assert json.loads(await ws.recv())["type"] == "realtime.ready"
                await ws.send(HEADER.pack(2, 0.0, 1) + FIXTURE_PCM)
                assert json.loads(await ws.recv())["data"] == {"active": True}
                assert json.loads(await ws.recv())["data"] == {"active": False}
                assert await ws.recv() == HEADER.pack(3, 0.0, 1) + FIXTURE_PCM
                assert json.loads(await ws.recv())["data"] == {"text": "Fixture reply."}
                assert json.loads(await ws.recv())["type"] == "realtime.turn"
                await ws.send(STOP)
                assert json.loads(await ws.recv())["type"] == "realtime.stopped"

    asyncio.run(exercise())
