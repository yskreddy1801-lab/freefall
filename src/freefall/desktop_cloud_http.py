"""Single-route desktop model adapter. No ambient proxy or redirect routing."""

import json

import httpx

from .desktop_provider import DesktopProviderConfig, resolve
from .providers.base import ProviderError, StreamTiming
from .providers.openai_compatible import build_payload
from .providers.openai_responses import inputs


class DesktopCloudProvider:
    supports_images = True
    supports_audio_in = False

    def __init__(self, spec: str, config: DesktopProviderConfig, *, transport=None):
        route = resolve(spec)
        if spec != config.provider or route != config._route:
            raise ValueError("provider selection changed")
        self.name = spec
        self.model = spec.split(":", 1)[1]
        self.base_url = route.base_url
        self._route = route
        self._key = config.api_key(route.vendor)
        self._transport = transport  # test-only injection, never a wire option
        self.timing = StreamTiming()

    async def stream(self, messages, *, images=(), tools=(), max_tokens=800):
        if tools:
            raise ProviderError("desktop cloud tools are not enabled")
        self.timing = StreamTiming()
        route = self._route
        if route.vendor == "openai":
            body = {
                "model": self.model,
                "input": inputs(messages, images),
                "stream": True,
                "store": False,
                "max_output_tokens": max_tokens,
            }
            # Preserve text legibility in desktop screenshots. The shared
            # adapter remains unchanged for non-desktop callers.
            if images:
                for item in body["input"]:
                    content = item["content"]
                    if isinstance(content, list):
                        for part in content:
                            if part.get("type") == "input_image":
                                part["detail"] = "high"
        else:
            body = build_payload(self.model, messages, images, max_tokens)

        async def exact_destination(request):
            if request.method != "POST" or request.url != httpx.URL(route.endpoint):
                raise ProviderError("unapproved desktop network destination")

        try:
            async with httpx.AsyncClient(
                timeout=httpx.Timeout(60.0, connect=10.0),
                trust_env=False,
                verify=True,
                follow_redirects=False,
                event_hooks={"request": [exact_destination]},
                transport=self._transport,
            ) as client:
                async with client.stream(
                    "POST", route.endpoint, headers={"Authorization": f"Bearer {self._key}"}, json=body
                ) as response:
                    self.timing.mark_headers()
                    if not response.is_success:
                        # Never reflect a gateway error body into logs or UI.
                        raise ProviderError(f"desktop provider HTTP {response.status_code}")
                    async for line in response.aiter_lines():
                        if not line.startswith("data:"):
                            continue
                        data = line[5:].strip()
                        if data == "[DONE]":
                            if route.vendor == "openrouter":
                                self.timing.mark_done()
                                return
                            break
                        event = json.loads(data)
                        if route.vendor == "openai":
                            kind = event.get("type")
                            if kind == "response.completed":
                                self.timing.mark_done()
                                return
                            if kind in ("error", "response.failed", "response.incomplete", "response.refusal.done"):
                                raise ProviderError("desktop provider rejected the request")
                            deltas = [event.get("delta")] if kind == "response.output_text.delta" else []
                        else:
                            if "error" in event:
                                raise ProviderError("desktop provider rejected the request")
                            deltas = [
                                (choice.get("delta") or {}).get("content") for choice in event.get("choices") or []
                            ]
                        for delta in deltas:
                            if isinstance(delta, str) and delta:
                                self.timing.mark_token()
                                yield delta
                    raise ProviderError("desktop provider stream ended prematurely")
        except (httpx.HTTPError, ValueError, AttributeError, TypeError):
            raise ProviderError("desktop provider transport or response failed") from None
