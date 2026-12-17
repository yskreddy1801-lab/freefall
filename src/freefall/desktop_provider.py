"""Restricted desktop cloud-provider configuration, not yet an enabled launch mode.

A bundled catalog is shared with Rust. No user/CWD config is loaded; the
fixed endpoint takes precedence over FREEFALL_*_BASE_URL overrides.
Transport hardening and native consent integration are separate gates.
"""

import json
import os
import re
from dataclasses import dataclass
from importlib.resources import files

from .config import Config

_MODEL = re.compile(r"[A-Za-z0-9][A-Za-z0-9._/:-]{0,127}\Z")


@dataclass(frozen=True)
class ProviderRoute:
    spec: str
    vendor: str
    base_url: str
    endpoint: str
    credential_env: str


def resolve(spec: str) -> ProviderRoute:
    vendor, sep, model = spec.partition(":")
    catalog = json.loads(files("freefall").joinpath("desktop_providers.json").read_text(encoding="utf-8"))
    if vendor not in catalog:
        raise ValueError("provider not yet enabled for desktop")
    if not sep or not _MODEL.fullmatch(model) or ".." in model or "//" in model or model.endswith(("/", ":")):
        raise ValueError("invalid model identifier")
    entry = catalog[vendor]
    endpoint = entry["endpoint"]
    if vendor == "gemini":
        model = model.removeprefix("models/")
        if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}", model) or ".." in model:
            raise ValueError("invalid Gemini model identifier")
        endpoint = endpoint.replace("{model}", model)
    return ProviderRoute(spec, vendor, entry["base_url"], endpoint, entry["credential_env"])


class DesktopProviderConfig(Config):
    """A single approved route, no environment endpoint overrides.

    This is not a sandbox: the trusted process must still restrict session
    events, credentials and actual HTTP transport before enabling cloud use.
    """

    def __init__(self, route: ProviderRoute, credential: str, directory: str):
        super().__init__(
            provider=route.spec,
            decider="local",
            stt="fake:search",
            live_provider="",
            grounder="",
            pointer="",
            app_notes=False,
            log_sessions=False,
            data_dir=directory,
            runs_dir=directory,
            key_envs={route.vendor: [route.credential_env] if route.credential_env else []},
            base_urls={route.vendor: route.base_url},
            dry_run=True,
        )
        self._route = route
        self._credential = credential

    def base_url_unchecked(self, vendor: str) -> str:
        if vendor != self._route.vendor:
            raise ValueError("unapproved provider destination")
        return self._route.base_url

    def api_key(self, vendor: str) -> str | None:
        if vendor != self._route.vendor:
            return None
        return self._credential or None


def prepare(spec: str, directory: str) -> DesktopProviderConfig:
    route = resolve(spec)
    if not route.credential_env:
        return DesktopProviderConfig(route, "", directory)
    key = os.environ.get(route.credential_env, "")
    if not key or len(key) > 4096 or any(not 33 <= ord(c) <= 126 for c in key):
        raise ValueError("invalid or missing selected provider credential")
    return DesktopProviderConfig(route, key, directory)
