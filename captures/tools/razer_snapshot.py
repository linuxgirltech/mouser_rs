#!/usr/bin/env python3
"""Save what a Razer mouse is set to, and put it back later.

save: reads only. Stage table (flash), poll byte, and one LED's effect
bytes and brightness, into a JSON file.
restore: WRITES TO FLASH. Writes back whatever differs, the effect as the
exact bytes saved, then reads everything again and says if it matches.

Usage: uv run --no-project razer_snapshot.py save /dev/hidrawN LED FILE
       uv run --no-project razer_snapshot.py restore /dev/hidrawN FILE
"""
import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from razer_stage_commit_test import read_table, show, write_table  # noqa: E402
from razer_wire import VARSTORE, exchange, need_ok, razer_node  # noqa: E402


def read_all(fd, led):
    active, dpis = read_table(fd, VARSTORE)
    poll = need_ok(fd, "poll read", 0x00, 0x85, 0x01).args[0]
    effect = need_ok(fd, "effect read", 0x0F, 0x82, 0x0C, bytes([VARSTORE, led])).args
    bright = need_ok(fd, "brightness read", 0x0F, 0x84, 0x03, bytes([VARSTORE, led])).args[2]
    return {
        "active": active,
        "dpis": [list(d) for d in dpis],
        "poll": poll,
        "led": led,
        "effect": effect.hex(" "),
        "brightness": bright,
    }


def describe(s):
    table = (s["active"], [tuple(d) for d in s["dpis"]])
    hz = {1: 1000, 2: 500, 4: 250, 8: 125}.get(s["poll"], "?")
    return (
        f"  stages:     {show(table)}\n"
        f"  poll:       {s['poll']:02x} ({hz} Hz)\n"
        f"  LED {s['led']:02x}:     [{s['effect']}]\n"
        f"  brightness: {s['brightness']}"
    )


def same_effect(a, b):
    # Byte 0 is the storage byte; reads answer 00 whatever was asked.
    return bytes.fromhex(a)[1:] == bytes.fromhex(b)[1:]


def restore(fd, want):
    led = want["led"]
    now = read_all(fd, led)
    table = (want["active"], [tuple(d) for d in want["dpis"]])
    if (now["active"], now["dpis"]) != (want["active"], want["dpis"]):
        print(f"  stages     -> {write_table(fd, VARSTORE, table)}")
    if now["poll"] != want["poll"]:
        print(f"  poll       -> {exchange(fd, 0x00, 0x05, 0x01, bytes([want['poll']])).status_name()}")
    if not same_effect(now["effect"], want["effect"]):
        args = bytes([VARSTORE]) + bytes.fromhex(want["effect"])[1:]
        print(f"  effect     -> {exchange(fd, 0x0F, 0x02, 0x0C, args).status_name()}")
    if now["brightness"] != want["brightness"]:
        args = bytes([VARSTORE, led, want["brightness"]])
        print(f"  brightness -> {exchange(fd, 0x0F, 0x04, 0x03, args).status_name()}")
    after = read_all(fd, led)
    print(f"after\n{describe(after)}")
    return (
        (after["active"], after["dpis"], after["poll"], after["brightness"])
        == (want["active"], want["dpis"], want["poll"], want["brightness"])
        and same_effect(after["effect"], want["effect"])
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="what", required=True)
    save = sub.add_parser("save")
    save.add_argument("node")
    save.add_argument("led", type=lambda s: int(s, 16), help="hex: 04 DeathAdder, 0a Pro Click")
    save.add_argument("file")
    back = sub.add_parser("restore")
    back.add_argument("node")
    back.add_argument("file")
    opts = parser.parse_args()

    product, name = razer_node(opts.node)
    with open(opts.node, "rb+", buffering=0) as f:
        fd = f.fileno()
        if opts.what == "save":
            snap = read_all(fd, opts.led)
            snap["product"] = f"1532:{product:04x}"
            Path(opts.file).write_text(json.dumps(snap, indent=2) + "\n")
            print(f"# {opts.node}  1532:{product:04x}  {name}\nsaved to {opts.file}\n{describe(snap)}")
            return
        want = json.loads(Path(opts.file).read_text())
        if want["product"] != f"1532:{product:04x}":
            sys.exit(f"{opts.file} is from {want['product']}, this is 1532:{product:04x}")
        print(f"# {opts.node}  1532:{product:04x}  {name}\nrestoring\n{describe(want)}")
        if not restore(fd, want):
            sys.exit("NOT RESTORED")
        print("restored")


if __name__ == "__main__":
    main()
