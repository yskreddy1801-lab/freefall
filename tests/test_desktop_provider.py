"""The desktop policy must fail closed without making a provider request."""

import pytest

from freefall.desktop_provider import prepare, resolve
from freefall.providers import get_provider


@pytest.mark.parametrize(
    "spec,endpoint",
    [
        ("openai:gpt-test", "https://api.openai.com/v1/responses"),
        ("openrouter:vendor/model:free", "https://openrouter.ai/api/v1/chat/completions"),
        ("anthropic:claude-test", "https://api.anthropic.com/v1/messages"),
        (
            "gemini:models/gemini-test",
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-test:streamGenerateContent?alt=sse",
        ),
        ("ollama:vision-test", "http://127.0.0.1:11434/v1/chat/completions"),
    ],
)
def test_routes(spec, endpoint):
    assert resolve(spec).endpoint == endpoint


@pytest.mark.parametrize(
    "spec",
    [
        "fake:demo",
        "openai-compatible:model",
        "chatgpt:",
        "openai:",
        "openai:../model",
        "openai:model\n",
        "openrouter:vendor//model",
        "openai:https://other.test",
        "openai:model?x",
        "gemini:a/b",
        "gemini:a:b",
        "gemini:models/../x",
    ],
)
def test_reject_unapproved_route(spec):
    with pytest.raises(ValueError):
        resolve(spec)


@pytest.mark.parametrize("key", ["", "contains whitespace", "line\n", "é"])
def test_reject_invalid_credential(monkeypatch, tmp_path, key):
    monkeypatch.setenv("OPENAI_API_KEY", key)
    with pytest.raises(ValueError, match="credential"):
        prepare("openai:gpt-test", str(tmp_path))


@pytest.mark.parametrize("vendor", ["openai", "openrouter"])
def test_config_ignores_rerouting_and_other_keys(monkeypatch, tmp_path, vendor):
    route = resolve(vendor + ":test-model")
    monkeypatch.setenv(route.credential_env, "test-only-credential")
    monkeypatch.setenv("FREEFALL_" + vendor.upper() + "_BASE_URL", "https://unapproved.invalid/v1")
    monkeypatch.setenv("FREEFALL_PROVIDER", "fake:demo")
    monkeypatch.setenv("ANTHROPIC_API_KEY", "unselected-key")
    cfg = prepare(route.spec, str(tmp_path))
    monkeypatch.setenv(route.credential_env, "changed-after-approval")
    assert cfg.provider == route.spec
    assert cfg.base_url(vendor) == route.base_url
    assert cfg.api_key(vendor) == "test-only-credential"
    assert cfg.api_key("anthropic") is None
    assert cfg.decider == "local"
    assert cfg.dry_run
    assert not cfg.app_notes and not cfg.log_sessions and not cfg.live_provider and not cfg.pointer
    assert "test-only-credential" not in str(cfg.public_dict())
    assert "test-only-credential" not in repr(cfg)
    with pytest.raises(ValueError, match="unapproved"):
        cfg.base_url("anthropic")
    provider = get_provider(route.spec, cfg)
    assert provider.base_url == route.base_url


def test_local_route_ignores_cloud_keys(monkeypatch, tmp_path):
    monkeypatch.setenv("OPENAI_API_KEY", "test-only-credential")
    monkeypatch.setenv("FREEFALL_OLLAMA_BASE_URL", "https://unapproved.invalid")
    cfg = prepare("ollama:vision-test", str(tmp_path))
    assert cfg.api_key("ollama") is None
    assert cfg.base_url("ollama") == "http://127.0.0.1:11434/v1"
