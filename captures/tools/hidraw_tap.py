#!/usr/bin/env python3
"""Passive reader for a Keychron config node. Opens it read-only; never writes.

Sees input reports only. Feature reports are control transfers answered to
whoever asked, so they never reach this queue: the WebHID hook is the only
place they show up.

    uv run --no-project captures/tools/hidraw_tap.py [m6|m5-8k|ultra-link] [log]

Lines match webhid_hook.js: <unix time> <pid> RX <report id> <bytes>.
"""

import glob
import os
import select
import sys
import time

# pid -> (page bytes, report-id bytes) the config node's descriptor must hold
NODES = {
    "m6": (0xD03F, b"\x05\x8c", b"\x85\xb1"),
    "m5-8k": (0xD048, b"\x06\xc1\xff", b"\x85\xb3"),
    # the 8K's 2.4G dongle; same config collection as the wired mouse
    "ultra-link": (0xD028, b"\x06\xc1\xff", b"\x85\xb3"),
}
VID = 0x3434


def find(pid, page, report):
    want = f"HID_ID=0003:{VID:08X}:{pid:08X}"
    for node in sorted(glob.glob("/sys/class/hidraw/hidraw*")):
        with open(f"{node}/device/uevent") as f:
            if want not in f.read().split("\n"):
                continue
        with open(f"{node}/device/report_descriptor", "rb") as f:
            desc = f.read()
        if page in desc and report in desc:
            return "/dev/" + os.path.basename(node)
    return None


def fold(payload):
    end = len(payload)
    while end and payload[end - 1] == 0:
        end -= 1
    body = " ".join(f"{b:02x}" for b in payload[:end])
    zeros = len(payload) - end
    if not zeros:
        return body
    return f"{body}{' ' if body else ''}…(+{zeros} zero)"


def main():
    model = sys.argv[1] if len(sys.argv) > 1 else "m6"
    if model not in NODES:
        sys.exit(f"unknown model {model!r}; one of {', '.join(NODES)}")
    pid, page, report = NODES[model]

    path = find(pid, page, report)
    if path is None:
        sys.exit(f"no config node for {VID:04x}:{pid:04x}; plugged in, and readable?")

    out = open(sys.argv[2], "a", buffering=1) if len(sys.argv) > 2 else None
    fd = os.open(path, os.O_RDONLY)
    print(f"# reading {path} ({VID:04x}:{pid:04x}), Ctrl-C to stop", file=sys.stderr)

    try:
        while True:
            ready, _, _ = select.select([fd], [], [], 1.0)
            if not ready:
                continue
            data = os.read(fd, 4096)
            if not data:
                continue
            text = f"{time.time():.3f} {pid:04x} RX {data[0]:02x} {fold(data[1:])}"
            print(text, flush=True)
            if out:
                print(text, file=out)
    except KeyboardInterrupt:
        pass
    finally:
        os.close(fd)


if __name__ == "__main__":
    main()
