#!/usr/bin/env python3
# Copyright 2026 Mark Alan Boykin
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
# SPDX-License-Identifier: MPL-2.0
"""Round-trip one message each way between mere-comms' LXMF adapter and stock LXMF.

Stock is the Python reference, LXMF 1.3.2 on RNS 1.6.2, used only through its public
API, installed in a virtualenv outside this repository. Run it with that
interpreter from anywhere:

    /path/to/venv/bin/python -I crates/comms/oracle/lxmf_stock_round_trip.py

It starts the `lxmf_stock` example (or the executable `MURM_LXMF_STOCK` names),
which listens for a Reticulum TCP interface on loopback, and runs stock in this
process as a TCP client from a fresh config directory. Both sides keep stock
RNS 1.6.2's own network stamp rules. Stock announces a delivery destination that
asks a stamp cost of 8 and enforces it, as the adapter's does.

Passes only when both directions hold:
  1. The adapter sends; stock's delivery callback gets the title, content and
     message id the adapter reported, with its signature and stamp valid; the
     adapter reports the proof stock sent as `ProtocolAcknowledged`.
  2. Stock sends; stock itself records the message DELIVERED, which needs the
     adapter's proof; the adapter shows the same id, title and content, as
     `ReceivedDirect`.
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import tempfile
import threading
import time
from pathlib import Path

import LXMF
import RNS


HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
STOCK_SEED = bytes([0x53] * 64)
STOCK_TITLE = b"STOCK TITLE"
STOCK_CONTENT = b"STOCK BODY"
MURM_TITLE = b"MURM TITLE"
MURM_CONTENT = b"MURM BODY"
STAMP_COST = 8
# Each side mines a destination stamp for its announce under RNS 1.6.2's rules
# before the other can hear it; in Python that can take minutes.
ANNOUNCE_WAIT = 600
DELIVERY_WAIT = 60


class Example:
    """The adapter's process, its output read line by line."""

    def __init__(self) -> None:
        executable = os.environ.get("MURM_LXMF_STOCK")
        command = (
            [executable]
            if executable
            else ["cargo", "run", "--quiet", "-p", "mere-comms", "--features",
                  "lxmf-adapter", "--example", "lxmf_stock"]
        )
        self.process = subprocess.Popen(
            command, cwd=REPO, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT, text=True, bufsize=1,
        )
        self.lines: list[str] = []
        threading.Thread(target=self._pump, daemon=True).start()

    def _pump(self) -> None:
        assert self.process.stdout is not None
        for raw in self.process.stdout:
            line = raw.rstrip()
            self.lines.append(line)
            print(f"  [adapter] {line}", flush=True)

    def match(self, pattern: str, timeout: float) -> str | None:
        deadline = time.time() + timeout
        while time.time() < deadline:
            for line in list(self.lines):
                found = re.fullmatch(pattern, line)
                if found:
                    return found.group(1)
            if self.process.poll() is not None:
                break
            time.sleep(0.1)
        for line in list(self.lines):
            found = re.fullmatch(pattern, line)
            if found:
                return found.group(1)
        return None

    def tell(self, line: str) -> None:
        assert self.process.stdin is not None
        self.process.stdin.write(line + "\n")
        self.process.stdin.flush()

    def stop(self) -> None:
        try:
            self.process.wait(timeout=15)
        except subprocess.TimeoutExpired:
            self.process.kill()


def verdict(label: str, ok: bool) -> bool:
    print(f"{label}: {'PASS' if ok else 'FAIL'}", flush=True)
    return ok


def main() -> int:
    print(f"LXMF {LXMF.__version__} / RNS {RNS.__version__}", flush=True)
    example = Example()
    port = example.match(r"LISTENING (\d+)", 900)
    adapter_hex = example.match(r"DESTINATION ([0-9a-f]{32})", 30)
    if port is None or adapter_hex is None:
        example.process.kill()
        print("the adapter did not start")
        return 1
    adapter_destination = bytes.fromhex(adapter_hex)

    config = Path(tempfile.mkdtemp(prefix="murm-lxmf-stock-"))
    (config / "config").write_text(
        "[reticulum]\n"
        "  enable_transport=No\n"
        "  share_instance=No\n"
        "  panic_on_interface_error=No\n"
        "\n[logging]\n"
        "  loglevel=4\n"
        "\n[interfaces]\n"
        "  [[adapter]]\n"
        "    type=TCPClientInterface\n"
        "    enabled=yes\n"
        "    target_host=127.0.0.1\n"
        f"    target_port={port}\n",
        encoding="utf-8",
    )
    exit_code = 1
    started = time.time()
    RNS.Reticulum(configdir=str(config))
    try:
        identity = RNS.Identity.from_bytes(STOCK_SEED)
        router = LXMF.LXMRouter(
            identity=identity, storagepath=str(config / "lxmf"), enforce_stamps=True
        )
        source = router.register_delivery_identity(
            identity, display_name="Stock LXMF", stamp_cost=STAMP_COST
        )
        delivered: list[LXMF.LXMessage] = []
        arrived = threading.Event()

        def on_delivery(message: LXMF.LXMessage) -> None:
            delivered.append(message)
            print(f"  stock: received {message.hash.hex()}", flush=True)
            arrived.set()

        router.register_delivery_callback(on_delivery)
        heard: list[RNS.Identity] = []
        heard_event = threading.Event()

        class AdapterAnnounce:
            aspect_filter = "lxmf.delivery"

            def received_announce(self, destination_hash, announced_identity, app_data) -> None:
                if destination_hash == adapter_destination and not heard_event.is_set():
                    heard.append(announced_identity)
                    heard_event.set()

        RNS.Transport.register_announce_handler(AdapterAnnounce())
        source.announce()
        print(f"  stock: delivery destination {source.hash.hex()}", flush=True)
        # A message's signature verifies only against its sender's announce, and under
        # RNS 1.6.2 an announce goes out once its destination stamp is mined. So the
        # adapter is told whom to write once stock has heard it, as outrider's oracle
        # sends once the receiver has heard the sender.
        if not verdict("stock heard the adapter's announce", heard_event.wait(timeout=ANNOUNCE_WAIT)):
            return exit_code
        print(f"  stock: heard the adapter after {time.time() - started:.1f} s", flush=True)
        example.tell(f"STOCK {source.hash.hex()}")

        # 1. The adapter sends to stock.
        arrived.wait(timeout=ANNOUNCE_WAIT)
        sent_id = example.match(r"SENT ([0-9a-f]{64})", 30)
        status = example.match(r"STATUS (\w+)", 10)
        got = delivered[0] if delivered else None
        print(f"  stock: direction 1 settled at {time.time() - started:.1f} s, stamp value "
              f"{got.stamp_value if got is not None else None}", flush=True)
        one = all([
            verdict("stock received the adapter's message", got is not None),
            verdict("stock read its title and content",
                    got is not None and bytes(got.title) == MURM_TITLE
                    and bytes(got.content) == MURM_CONTENT),
            verdict("stock and the adapter agree on its id",
                    got is not None and sent_id == bytes(got.hash).hex()),
            verdict("stock's signature check passed",
                    got is not None and got.signature_validated),
            verdict(f"stock found its stamp valid at cost {STAMP_COST}",
                    got is not None and got.stamp_valid),
            verdict("the adapter reports stock's proof as ProtocolAcknowledged",
                    status == "ProtocolAcknowledged"),
        ])

        # 2. Stock sends to the adapter.
        two = False
        if heard:
            outbound = RNS.Destination(heard[0], RNS.Destination.OUT, RNS.Destination.SINGLE,
                                       "lxmf", "delivery")
            message = LXMF.LXMessage(outbound, source, STOCK_CONTENT, title=STOCK_TITLE)
            router.handle_outbound(message)
            deadline = time.time() + DELIVERY_WAIT
            while time.time() < deadline and message.state != LXMF.LXMessage.DELIVERED:
                time.sleep(0.1)
            print(f"  stock: sent {message.hash.hex()}, state {message.state}, "
                  f"method {message.method}, at {time.time() - started:.1f} s", flush=True)
            received_id = example.match(r"RECEIVED ([0-9a-f]{64})", 30)
            title = example.match(r"TITLE ([0-9a-f]*)", 5)
            content = example.match(r"CONTENT ([0-9a-f]*)", 5)
            received_status = example.match(r"RECEIVED_STATUS (\w+)", 5)
            two = all([
                verdict("stock sent direct", message.method == LXMF.LXMessage.DIRECT),
                verdict("stock records it DELIVERED, on the adapter's proof",
                        message.state == LXMF.LXMessage.DELIVERED),
                verdict("the adapter shows the same id", received_id == message.hash.hex()),
                verdict("the adapter shows its title and content",
                        title == STOCK_TITLE.hex() and content == STOCK_CONTENT.hex()),
                verdict("the adapter reports it ReceivedDirect",
                        received_status == "ReceivedDirect"),
            ])

        example.stop()
        verdict("ADAPTER_TO_STOCK", one)
        verdict("STOCK_TO_ADAPTER", two)
        ok = verdict("MURM_LXMF_STOCK_ROUND_TRIP", one and two)
        exit_code = 0 if ok else 1
        return exit_code
    finally:
        if example.process.poll() is None:
            example.process.kill()
        # Stock writes its state on exit; remove the directory after it has.
        RNS.Reticulum.exit_handler()
        shutil.rmtree(config, ignore_errors=True)
        RNS.exit(exit_code)


if __name__ == "__main__":
    raise SystemExit(main())
