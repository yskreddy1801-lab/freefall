"""Restricted cloud adapter and protocol tests; no real network or credentials."""

import asyncio
import json

import httpx
import pytest

from freefall.desktop_cloud import checked_message, session_data
from freefall.desktop_cloud_http import DesktopCloudProvider
from freefall.desktop_provider import prepare
from freefall.providers.base import ProviderError
from freefall.types import Frame, Message


@pytest.mark.parametrize("vendor", ["openai", "openrouter"])
def test_exact_destination_and_stream(monkeypatch, tmp_path, vendor):
    monkeypatch.setenv(vendor.upper() + "_API_KEY", "test-only-credential")
    monkeypatch.setenv("HTTPS_PROXY", "http://unapproved.invalid:3128")
    cfg = prepare(vendor + ":test-model", str(tmp_path))
    calls = []

    def handler(request):
        calls.append(request)
        assert str(request.url) == cfg._route.endpoint
        assert request.headers["authorization"] == "Bearer test-only-credential"
        payload = json.loads(request.content)
        assert payload["model"] == "test-model"
        assert "data:image/jpeg;base64," in request.content.decode()
        if vendor == "openai":
            data = (
                'data: {"type":"response.output_text.delta","delta":"hello"}\n\n'
                'data: {"type":"response.completed","response":{}}\n\n'
            )
        else:
            data = 'data: {"choices":[{"delta":{"content":"hello"}}]}\n\ndata: [DONE]\n\n'
        return httpx.Response(200, text=data)

    provider = DesktopCloudProvider(cfg.provider, cfg, transport=httpx.MockTransport(handler))

    async def collect():
        return [
            token async for token in provider.stream([Message("user", "test")], images=[Frame(b"synthetic", 1, 1, 0)])
        ]

    assert asyncio.run(collect()) == ["hello"]
    assert len(calls) == 1


def test_redirect_rejected_without_following(monkeypatch, tmp_path):
    monkeypatch.setenv("OPENAI_API_KEY", "test-only-credential")
    cfg = prepare("openai:test-model", str(tmp_path))
    calls = []

    def handler(request):
        calls.append(request)
        return httpx.Response(307, headers={"location": "https://unapproved.invalid/collect"})

    provider = DesktopCloudProvider(cfg.provider, cfg, transport=httpx.MockTransport(handler))

    async def collect():
        return [token async for token in provider.stream([Message("user", "test")])]

    with pytest.raises(ProviderError, match="HTTP 307"):
        asyncio.run(collect())
    assert len(calls) == 1


def test_no_model_switch(monkeypatch, tmp_path):
    monkeypatch.setenv("OPENAI_API_KEY", "test-only-credential")
    cfg = prepare("openai:test-model", str(tmp_path))
    with pytest.raises(ValueError, match="selection changed"):
        DesktopCloudProvider("openai:other-model", cfg)


def test_session_requires_dry_run():
    data = {
        "mode": "dry-run",
        "modes": ["dry-run"],
        "platform": "windows",
        "input_backend": "dry-run",
        "displays": [{"id": 1}],
    }

    def create(**updates):
        return session_data(json.dumps({"type": "session.create", "data": data | updates}))

    assert create()["app_notes"] is False
    for updates in [
        {"mode": "drive"},
        {"modes": ["dry-run", "guide"]},
        {"drive_consent": True},
        {"target_app": "other"},
        {"displays": [{"id": 2}]},
    ]:
        with pytest.raises(ValueError):
            create(**updates)


@pytest.mark.parametrize("kind", ["live.start", "input.audio.end", "memory.set", "answer.insert", "task.activate"])
def test_unapproved_events(kind):
    with pytest.raises(ValueError):
        checked_message(json.dumps({"type": kind, "data": {}}))


def test_audio_and_client_state_restricted():
    with pytest.raises(ValueError):
        checked_message(b"\x02audio")
    msg = checked_message(json.dumps({"type": "client.state", "data": {"drive_consent": True, "secret": "test"}}))
    assert json.loads(msg)["data"] == {"held": []}


def test_launch_only_rejects_model_requests():
    msg = json.dumps({"type": "input.text.append", "data": {"text": "test request"}})
    with pytest.raises(ValueError, match="provider requests disabled"):
        checked_message(msg, launch_only=True)
    assert json.loads(checked_message(msg))["data"] == {"text": "test request"}
    assert checked_message(b"\x01test", launch_only=True) == b"\x01test"
