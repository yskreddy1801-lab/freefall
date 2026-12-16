"""Strict local Live fixture gate, no device access."""

import json

import pytest

from freefall.desktop_live_fixture import HEADER, SILENCE, SPEC, TONE, LiveInput


def event(kind, data):
    return json.dumps({"type": kind, "data": data})


def test_live_fixture_fixed_provider_and_synthetic_media():
    g = LiveInput()
    packet = HEADER.pack(2, 0.1, 1) + TONE
    with pytest.raises(ValueError):
        g.accept(packet)
    with pytest.raises(ValueError):
        g.accept(event("live.start", {"provider": "openai-realtime:other", "speak": True}))
    assert g.accept(event("live.start", {"provider": SPEC, "speak": True})) == "start"
    assert g.accept(packet) == "audio"
    for invalid in [
        packet,
        HEADER.pack(1, 0.2, 2) + TONE,
        HEADER.pack(2, 0.2, 2) + b"other audio",
        event("input.text.append", {"text": "do something"}),
    ]:
        with pytest.raises(ValueError):
            g.accept(invalid)
    assert g.accept(HEADER.pack(2, 0.2, 2) + SILENCE) == "audio"
    assert g.accept(event("live.stop", {})) == "stop"
    with pytest.raises(ValueError):
        g.accept(event("live.start", {"provider": SPEC, "speak": True}))


def test_device_gate_is_explicit_and_still_bounded():
    pcm = b"\x01\x00" * 2400
    fixture = LiveInput()
    device = LiveInput(local_device=True)
    for gate in (fixture, device):
        gate.accept(event("live.start", {"provider": SPEC, "speak": True}))
    with pytest.raises(ValueError):
        fixture.accept(HEADER.pack(2, 0.1, 1) + pcm)
    assert device.accept(HEADER.pack(2, 0.1, 1) + pcm) == "audio"
    with pytest.raises(ValueError):
        device.accept(HEADER.pack(2, 0.2, 2) + pcm[:-2])
    with pytest.raises(ValueError):
        device.accept(HEADER.pack(1, 0.2, 2) + pcm)
