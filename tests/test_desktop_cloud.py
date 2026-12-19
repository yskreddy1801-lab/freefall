"""Restricted cloud adapter and protocol tests; no real network or credentials."""

import asyncio
import json
import struct
from io import BytesIO

import httpx
import pytest
from PIL import Image

from freefall.desktop_cloud import DesktopSession, PrivateFrames, checked_message, read_only_answer, session_data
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


def test_private_session_requires_exact_approved_app():
    data = {
        "mode": "dry-run",
        "modes": ["dry-run"],
        "platform": "windows",
        "input_backend": "dry-run",
        "displays": [{"id": 1}],
        "target_app": "fixture.exe",
    }

    def create(**updates):
        return session_data(json.dumps({"type": "session.create", "data": data | updates}), private_app="fixture.exe")

    assert create()["capture"] == "app"
    for updates in [{"target_app": None}, {"target_app": "other.exe"}, {"capture": "screen"}]:
        with pytest.raises(ValueError):
            create(**updates)


def test_private_frame_requires_matching_metadata():
    def check(kind, data):
        return checked_message(json.dumps({"type": kind, "data": data}), private_app="fixture.exe")

    frame = struct.pack(">BdI", 1, 1.0, 7) + b"fixture"
    meta = {"seq": 7, "display": 1, "region": [0, 0, 100, 100], "windows": 1}
    frames = PrivateFrames()
    assert frames.accept(frame) == ()
    for update in [{"region": None}, {"windows": 0}, {"display": 2}]:
        with pytest.raises(ValueError):
            check("media.frame.meta", meta | update)
    with pytest.raises(ValueError):
        frames.accept(check("media.frame.meta", meta | {"seq": 8}))
    with pytest.raises(ValueError):
        frames.accept(check("input.text.append", {"text": "test"}))
    accepted = check("media.frame.meta", meta)
    assert frames.accept(accepted) == (frame, accepted)
    assert frames.accept(check("ax.elements", {"elements": []})) == ()
    with pytest.raises(ValueError):
        check("ax.elements", {"elements": [{"value": "secret"}]})
    with pytest.raises(ValueError):
        frames.accept(frame)


def test_background_requires_exact_mode_backend_and_private_app():
    data = {
        "mode": "background",
        "modes": ["dry-run", "background"],
        "platform": "windows",
        "input_backend": "win32-uia-only",
        "displays": [{"id": 1}],
        "target_app": "fixture.exe",
    }

    def create(**updates):
        return session_data(
            json.dumps({"type": "session.create", "data": data | updates}),
            private_app="fixture.exe",
            background=True,
        )

    assert create()["capabilities"] == ["ax.query", "ax.elements"]
    assert create()["mode"] == "background"
    for updates in [
        {"mode": "drive"},
        {"modes": ["dry-run", "background", "drive"]},
        {"drive_consent": True},
        {"input_backend": "win32"},
        {"target_app": "other.exe"},
        {"capture": "screen"},
    ]:
        with pytest.raises(ValueError):
            create(**updates)
    with pytest.raises(ValueError):
        session_data(json.dumps({"type": "session.create", "data": data}), private_app="fixture.exe")
    with pytest.raises(ValueError):
        session_data(json.dumps({"type": "session.create", "data": data}), background=True)


def test_background_accessibility_and_confirmations_are_mode_bound():
    def check(kind, data, *, background=True):
        return checked_message(
            json.dumps({"type": kind, "data": data}), private_app="fixture.exe", background=background
        )

    assert check("ax.elements", {"elements": [{"title": "fixture"}]})
    assert check("ax.result", {"app": "fixture.exe", "elements": []})
    assert check("confirm.reply", {"confirm_id": "test", "approved": False})
    assert check("confirm.reply", {"confirm_id": "test", "approved": True})
    for kind, data in [
        ("ax.result", {"app": "other.exe", "elements": []}),
        ("ax.elements", {"elements": [{}] * 1001}),
        ("confirm.reply", {"confirm_id": "test", "approved": "true"}),
        ("confirm.reply", {"confirm_id": "", "approved": True}),
        ("confirm.reply", {"confirm_id": "test"}),
        ("live.start", {}),
    ]:
        with pytest.raises(ValueError):
            check(kind, data)
    with pytest.raises(ValueError):
        check("ax.elements", {"elements": [{"title": "fixture"}]}, background=False)
    with pytest.raises(ValueError):
        check("confirm.reply", {"confirm_id": "test", "approved": False}, background=False)


def test_guide_session_is_read_only_and_requires_explicit_launch():
    data = {
        "mode": "guide",
        "modes": ["dry-run", "guide"],
        "platform": "windows",
        "input_backend": "dry-run",
        "displays": [{"id": 1}],
    }
    raw = json.dumps({"type": "session.create", "data": data})
    assert session_data(raw, guide=True)["mode"] == "guide"
    assert session_data(raw, guide=True)["capabilities"] == []
    data["capabilities"] = ["draw.windows", "draw", "tools"]
    raw = json.dumps({"type": "session.create", "data": data})
    assert session_data(raw, guide=True)["capabilities"] == ["draw.windows"]
    with pytest.raises(ValueError):
        session_data(raw)
    with pytest.raises(ValueError):
        session_data(raw, guide=True, private_app="fixture.exe")
    with pytest.raises(ValueError):
        session_data(raw, guide=True, background=True)


def test_private_drive_requires_explicit_consent_and_target():
    data = {
        "mode": "drive",
        "modes": ["dry-run", "drive"],
        "platform": "windows",
        "input_backend": "win32-private-drive",
        "drive_consent": True,
        "displays": [{"id": 1}],
        "target_app": "fixture.exe",
    }

    def create(**updates):
        return session_data(
            json.dumps({"type": "session.create", "data": data | updates}),
            private_app="fixture.exe",
            drive=True,
        )

    assert create()["drive_consent"] is True
    for updates in [
        {"drive_consent": False},
        {"target_app": None},
        {"input_backend": "win32"},
        {"mode": "background"},
        {"capture": "screen"},
    ]:
        with pytest.raises(ValueError):
            create(**updates)
    raw = json.dumps({"type": "session.create", "data": data})
    with pytest.raises(ValueError):
        session_data(raw, drive=True)
    with pytest.raises(ValueError):
        session_data(raw, drive=True, background=True, private_app="fixture.exe")


def test_read_only_vision_sends_actual_jpeg_and_never_commands(monkeypatch, tmp_path):
    import base64

    monkeypatch.setenv("OPENAI_API_KEY", "test-only-credential")
    cfg = prepare("openai:test-model", str(tmp_path))
    buffer = BytesIO()
    Image.new("RGB", (32, 24), "blue").save(buffer, format="JPEG")
    jpeg = buffer.getvalue()
    calls = []

    def handler(request):
        body = json.loads(request.content)
        calls.append(body)
        parts = body["input"][-1]["content"]
        assert parts[0] == {"type": "input_text", "text": "What is visible?"}
        assert parts[1]["type"] == "input_image"
        assert parts[1]["detail"] == "high"
        assert base64.b64decode(parts[1]["image_url"].split(",", 1)[1]) == jpeg
        assert "tools" not in body
        assert body["store"] is False
        return httpx.Response(
            200,
            text='data: {"type":"response.output_text.delta","delta":"A blue rectangle."}\n\n'
            'data: {"type":"response.completed","response":{}}\n\n',
        )

    provider = DesktopCloudProvider(cfg.provider, cfg, transport=httpx.MockTransport(handler))
    assert asyncio.run(read_only_answer(provider, Frame(jpeg, 32, 24, 0), "What is visible?", 300)) == (
        "A blue rectangle."
    )
    with pytest.raises(ProviderError, match="screen frame"):
        asyncio.run(read_only_answer(provider, None, "What is visible?", 300))
    assert len(calls) == 1


@pytest.mark.parametrize(
    "vendor,events,header",
    [
        (
            "anthropic",
            [
                {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "hello"}},
                {"type": "message_stop"},
            ],
            "x-api-key",
        ),
        (
            "gemini",
            [
                {"candidates": [{"content": {"parts": [{"text": "hello"}]}, "finishReason": "STOP"}]},
            ],
            "x-goog-api-key",
        ),
        ("ollama", [{"choices": [{"delta": {"content": "hello"}}]}, "[DONE]"], None),
    ],
)
def test_new_vision_routes_use_correct_payload_and_credentials(monkeypatch, tmp_path, vendor, events, header):
    if vendor != "ollama":
        monkeypatch.setenv(vendor.upper() + "_API_KEY", "test-only-credential")
    cfg = prepare(vendor + ":test-model", str(tmp_path))

    def handler(request):
        assert str(request.url) == cfg._route.endpoint
        payload = json.loads(request.content)
        assert "c3ludGhldGlj" in json.dumps(payload)
        if header:
            assert request.headers[header] == "test-only-credential"
        assert "authorization" not in request.headers
        return httpx.Response(
            200,
            text="".join(
                "data: " + (event if isinstance(event, str) else json.dumps(event)) + "\n\n" for event in events
            ),
        )

    provider = DesktopCloudProvider(cfg.provider, cfg, transport=httpx.MockTransport(handler))

    async def collect():
        return [
            token async for token in provider.stream([Message("user", "test")], images=[Frame(b"synthetic", 1, 1, 0)])
        ]

    assert asyncio.run(collect()) == ["hello"]


def test_mcp_task_policy_respects_explicit_session_approval(monkeypatch):
    from freefall.server.session import Session

    async def delegated(self, op, **args):
        return (op, args)

    monkeypatch.setattr(Session, "call", delegated)
    session = object.__new__(DesktopSession)
    session.local = False
    session.target_app = "fixture.exe"
    session.capture_mode = "app"
    session.mode = "background"
    session.mcp_enabled = True
    assert asyncio.run(session.call("run_task", text="Inspect the approved application")) == (
        "run_task",
        {"text": "Inspect the approved application"},
    )
    for op, args in [
        ("set_mode", {"mode": "drive"}),
        ("run_task", {"text": "test", "provider": "other:model"}),
        ("act", {"lines": ["click 1 1"]}),
    ]:
        with pytest.raises(ValueError):
            asyncio.run(session.call(op, **args))
    session.mcp_enabled = False
    with pytest.raises(ValueError):
        asyncio.run(session.call("run_task", text="test"))


def test_mcp_typed_action_requires_background_approval_and_exact_args(monkeypatch):
    from types import SimpleNamespace

    session = object.__new__(DesktopSession)
    session.local = False
    session.target_app = "fixture.exe"
    session.capture_mode = "app"
    session.mode = "background"
    session.mcp_enabled = True
    session.mcp_paused = False
    calls = []

    async def raw(lines, *, expected_table):
        calls.append((lines, expected_table))
        return ["done"]

    async def fresh():
        pass

    async def label(_status):
        pass

    session.idle = lambda: None
    session.fresh = fresh
    session.label = label
    session.brain = lambda: SimpleNamespace(raw=raw)
    args = {"table": "t1", "n": 3, "action": "type", "text": 'sample "value"'}
    assert asyncio.run(session.call("element_action", **args)) == ["done"]
    assert calls[0][1] == "t1"
    for invalid in (
        {**args, "n": True},
        {**args, "action": "click"},
        {**args, "provider": "other"},
        {**args, "text": "\n"},
    ):
        with pytest.raises(ValueError):
            asyncio.run(session.call("element_action", **invalid))
    session.mcp_paused = True
    with pytest.raises(ValueError):
        asyncio.run(session.call("element_action", **args))
    session.mcp_paused = False
    session.mode = "dry-run"
    with pytest.raises(ValueError):
        asyncio.run(session.call("element_action", **args))
    assert len(calls) == 1


def test_windows_guide_ink_accepts_only_plain_paths():
    from types import SimpleNamespace

    from freefall.brain.loop import Brain, BrainConfig
    from freefall.commands import Command
    from freefall.draw import DrawBudget

    brain = Brain.__new__(Brain)
    brain.cfg = BrainConfig(guide=True, draw=False, windows_draw=True)
    brain.clock = SimpleNamespace(now=lambda: 0.0)
    brain.draw_budget = DrawBudget()
    shapes = [
        ("stroke", {"pts": [[10, 10], [20, 20]]}),
        ("pen", {"x": 10, "y": 10, "moves": [[10, 10]]}),
        ("marker", {"x": 10, "y": 10, "moves": [[10, 10]]}),
    ]
    for verb, args in shapes:
        cmd = Command(verb, args, verb)
        assert brain._draw_refusal(cmd) is None
        assert brain._draw_refusal(Command(verb, args | {"keep": True}, verb)) is not None
        assert brain._draw_refusal(Command(verb, args | {"id": "ink", "keep": True}, verb)) is None
        assert brain._draw_refusal(Command(verb, args | {"color": "red"}, verb)) is not None
    assert brain._draw_refusal(Command("erase", {"id": "ink"}, "erase @ink")) is None
    assert brain._draw_refusal(Command("erase", {"x": 0, "y": 0, "w": 10, "h": 10}, "erase")) is not None
    brain.cfg.windows_draw = False
    assert brain._draw_refusal(Command("stroke", shapes[0][1], "stroke")) is not None
