"""Single-route desktop model adapter. No ambient proxy or redirect routing."""

import json

import httpx

from .commands import model_space
from .desktop_provider import DesktopProviderConfig, resolve
from .providers.anthropic import API_VERSION, build_payload as anthropic_payload
from .providers.gemini import build_payload as gemini_payload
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
        self.coordinate_space = "norm1000" if route.vendor == "gemini" else model_space(self.model)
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
        headers = {"Authorization": f"Bearer {self._key}"} if self._key else {}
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
        elif route.vendor == "anthropic":
            headers = {"x-api-key": self._key, "anthropic-version": API_VERSION}
            body = anthropic_payload(self.model, messages, images, max_tokens)
        elif route.vendor == "gemini":
            headers = {"x-goog-api-key": self._key}
            body = gemini_payload(messages, images, max_tokens, None)
        else:
            body = build_payload(self.model, messages, images, max_tokens)
            if route.vendor == "ollama":
                body.pop("stream_options", None)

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
                async with client.stream("POST", route.endpoint, headers=headers, json=body) as response:
                    self.timing.mark_headers()
                    if not response.is_success:
                        # Never reflect a gateway error body into logs or UI.
                        raise ProviderError(f"desktop provider HTTP {response.status_code}")
                    gemini_finished = False
                    async for line in response.aiter_lines():
                        if not line.startswith("data:"):
                            continue
                        data = line[5:].strip()
                        if data == "[DONE]":
                            if route.vendor in ("openrouter", "ollama"):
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
                        elif route.vendor == "anthropic":
                            kind = event.get("type")
                            if kind == "message_stop":
                                self.timing.mark_done()
                                return
                            if kind == "error":
                                raise ProviderError("desktop provider rejected the request")
                            delta = event.get("delta", {})
                            deltas = [delta.get("text")] if kind == "content_block_delta" else []
                        elif route.vendor == "gemini":
                            if "error" in event:
                                raise ProviderError("desktop provider rejected the request")
                            candidates = event.get("candidates") or []
                            gemini_finished = gemini_finished or any(
                                c.get("finishReason") == "STOP" for c in candidates
                            )
                            deltas = [
                                part.get("text")
                                for candidate in candidates
                                for part in candidate.get("content", {}).get("parts", [])
                                if not part.get("thought")
                            ]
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
                    if route.vendor == "gemini" and gemini_finished:
                        self.timing.mark_done()
                        return
                    raise ProviderError("desktop provider stream ended prematurely")
        except (httpx.HTTPError, ValueError, AttributeError, TypeError):
            raise ProviderError("desktop provider transport or response failed") from None
