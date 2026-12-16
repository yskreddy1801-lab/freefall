"""Local speech protocol tests; no real speech, network, or model download."""

import asyncio
import json
import struct

import pytest

from freefall.desktop_speech import MAX_PCM, Utterance, transcribe

BEGIN = json.dumps({"type": "speech.begin", "data": {"rate": 24000}})
END = json.dumps({"type": "input.audio.end", "data": {}})


def packet(seq, pcm=b"\0\0", kind=2):
    return struct.pack(">BdI", kind, 0.0, seq) + pcm


def test_bounded_single_utterance():
    u = Utterance()
    assert u.accept(BEGIN) is None
    for seq in range(1, 16):
        assert u.accept(packet(seq, b"\0" * 48000)) is None
    assert len(u.pcm) == MAX_PCM
    with pytest.raises(ValueError):
        u.accept(packet(16))
    assert len(u.accept(END)) == MAX_PCM
    with pytest.raises(ValueError):
        u.accept(END)


@pytest.mark.parametrize("bad", [packet(1, kind=1), packet(1, b"x"), packet(2), packet(1, b""), END])
def test_rejects_bad_audio(bad):
    u = Utterance()
    u.accept(BEGIN)
    with pytest.raises(ValueError):
        u.accept(bad)


def test_silence_and_explicit_fixture():
    assert asyncio.run(transcribe(b"\0" * 48000)) == ""
    assert asyncio.run(transcribe(b"\0" * 48000, fixture=True)) == "local speech transport fixture"
