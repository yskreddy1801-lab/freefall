"""Authenticated single-session desktop cloud server.

No MCP endpoint, no user config, no audio/live, no provider override events.
The native owner obtains consent for the actual capture source. Launch-only
CI sessions reject all requests that could invoke an external model.
"""

import argparse
import asyncio
import json
import logging
import os
import sys
import tempfile

from websockets.asyncio.server import serve
from websockets.exceptions import ConnectionClosed

from .desktop_provider import prepare, resolve
from .server import Hub
from .server.session import Session

_ALLOWED = frozenset(
    {"media.frame.meta", "input.text.append", "client.state", "computer.command.results", "computer.input.nack"}
)


def session_data(raw):
    if not isinstance(raw, str):
        raise ValueError("expected session.create")
    event = json.loads(raw)
    if event["type"] != "session.create":
        raise ValueError("expected session.create")
    data = event["data"]
    if (
        data.get("mode") != "dry-run"
        or data.get("modes") != ["dry-run"]
        or data.get("drive_consent") is True
        or data.get("target_app")
        or data.get("platform") != "windows"
        or data.get("input_backend") != "dry-run"
    ):
        raise ValueError("desktop cloud requires primary-display dry-run")
    displays = data.get("displays")
    if not isinstance(displays, list) or len(displays) != 1 or displays[0].get("id") != 1:
        raise ValueError("desktop cloud requires display 1")
    # No extra capabilities, notes or live provider selection.
    return {
        "mode": "dry-run",
        "modes": ["dry-run"],
        "displays": displays,
        "platform": "windows",
        "capture": "screen",
        "app_notes": False,
        "confirmations": True,
        "capabilities": [],
    }


def checked_message(msg, *, launch_only=False):
    if isinstance(msg, bytes):
        # Binary media kind 1 is a screen frame; no microphone/voice data.
        if not msg or msg[0] != 1:
            raise ValueError("desktop cloud accepts screen frames only")
        return msg
    event = json.loads(msg)
    kind = event["type"]
    data = event["data"]
    if kind not in _ALLOWED or not isinstance(data, dict):
        raise ValueError("desktop cloud event not enabled")
    if kind == "input.text.append":
        if launch_only:
            raise ValueError("provider requests disabled in launch-only session")
        text = data.get("text")
        if not isinstance(text, str) or not text.strip() or len(text.encode("utf-8")) > 16384:
            raise ValueError("invalid request")
        event["data"] = {"text": text}
    elif kind == "client.state":
        # No client-provided hints or consent change.
        event["data"] = {"held": []}
    elif kind == "media.frame.meta":
        if data.get("display") != 1:
            raise ValueError("unapproved display")
    return json.dumps(event)


class DesktopHub(Hub):
    def __init__(self, cfg, token, *, launch_only=False):
        super().__init__(cfg, session_token=token)
        self.used = False
        self.launch_only = launch_only

    async def websocket(self, ws):
        if self.used or ws.request.path != "/v1/session":
            await ws.close(1008, "desktop session unavailable")
            return
        self.used = True
        session = Session(self.cfg, ws)
        try:
            await session.create(session_data(await asyncio.wait_for(ws.recv(), 10)))
            async for msg in ws:
                await session.receive(checked_message(msg, launch_only=self.launch_only))
        except ConnectionClosed:
            pass
        except Exception:
            # Do not disclose raw exceptions or request contents.
            await ws.close(1008, "desktop protocol rejected")
        finally:
            await session.close()


async def run(port, token, spec, endpoint, *, launch_only=False):
    logger = logging.getLogger("freefall.desktop.cloud")
    logger.setLevel(logging.WARNING)
    logger.propagate = False
    logger.addHandler(logging.NullHandler())
    with tempfile.TemporaryDirectory(prefix="freefall-cloud-") as directory:
        if resolve(spec).endpoint != endpoint:
            raise ValueError("approved endpoint changed")
        cfg = prepare(spec, directory)
        hub = DesktopHub(cfg, token, launch_only=launch_only)
        async with serve(
            hub.websocket,
            "127.0.0.1",
            port,
            max_size=8 << 20,
            origins=[None],
            logger=logger,
            process_request=hub.authorize_handshake,
        ):
            await asyncio.to_thread(sys.stdin.buffer.read)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--provider", required=True)
    parser.add_argument("--endpoint", required=True)
    parser.add_argument("--launch-only", action="store_true")
    args = parser.parse_args()
    token = os.environ.pop("FREEFALL_DESKTOP_SESSION_TOKEN", "")
    if not 1 <= args.port <= 65535 or len(token) != 64 or any(c not in "0123456789abcdef" for c in token):
        return 2
    asyncio.run(run(args.port, token, args.provider, args.endpoint, launch_only=args.launch_only))
    return 0


if __name__ == "__main__":
    sys.exit(main())
