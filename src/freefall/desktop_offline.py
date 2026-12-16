"""Owned, synthetic-data-only desktop integration harness.

Not the normal server or a production provider. No user config is loaded,
no MCP control endpoint is created, and only the authenticated owner connects.
"""

import argparse
import asyncio
import logging
import os
import sys
import tempfile

from websockets.asyncio.server import serve

from .config import Config
from .server import Hub


async def run(port, token):
    logger = logging.getLogger("freefall.desktop.offline")
    logger.setLevel(logging.WARNING)
    logger.propagate = False
    logger.addHandler(logging.NullHandler())
    with tempfile.TemporaryDirectory(prefix="freefall-offline-") as directory:
        cfg = Config(
            provider="fake:demo",
            decider="fake",
            stt="fake:search",
            live_provider="",
            grounder="",
            pointer="",
            app_notes=False,
            log_sessions=False,
            data_dir=directory,
            runs_dir=directory,
            key_envs={},
        )
        hub = Hub(cfg, session_token=token)
        async with serve(
            hub.websocket,
            "127.0.0.1",
            port,
            max_size=8 << 20,
            origins=[None],
            logger=logger,
            process_request=hub.authorize_handshake,
        ):
            # Parent owns the lifetime pipe. EOF closes the listener and sessions.
            await asyncio.to_thread(sys.stdin.buffer.read)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    args = parser.parse_args()
    token = os.environ.pop("FREEFALL_DESKTOP_SESSION_TOKEN", "")
    if not 1 <= args.port <= 65535 or len(token) != 64 or any(c not in "0123456789abcdef" for c in token):
        return 2
    asyncio.run(run(args.port, token))
    return 0


if __name__ == "__main__":
    sys.exit(main())
