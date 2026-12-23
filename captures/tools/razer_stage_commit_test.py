#!/usr/bin/env python3
"""Does a Razer mouse take the stage writes commit sends (04/06, VARSTORE)?

WRITES TO FLASH. Same bytes as set_stages: ids 1-based, enabled stages only.
Each step writes one table, then reads back flash, RAM and the live DPI and
says whether each is what was written. The original table goes back to
flash and RAM, and the live DPI, at the end whatever happened. Exits
non-zero if anything didn't come back.

Steps: unchanged rewrite; one DPI changed; active moved (2+ stages); then
the count: grow to n+1 and to 5 if under 5, drop one stage if at 5.

Usage: uv run --no-project razer_stage_commit_test.py /dev/hidrawN
"""
import argparse
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from razer_wire import NOSTORE, VARSTORE, WireError, exchange, need_ok, razer_node  # noqa: E402

MAX_STAGES = 5
STAGE_LEN = 7
STAGES_SIZE = 0x26
EXTRA_DPIS = [800, 1600, 3200, 6400]  # under every current Razer mouse's max


def read_table(fd, storage):
    """(active, [(x, y), ...]). Ids must read 1..=count, as set_stages writes them."""
    where = "flash" if storage else "RAM"
    a = need_ok(fd, f"stage read ({where})", 0x04, 0x86, STAGES_SIZE, bytes([storage]))
    active, count = a.args[1], a.args[2]
    dpis = []
    for i in range(count):
        s = a.args[3 + i * STAGE_LEN : 3 + (i + 1) * STAGE_LEN]
        if s[0] != i + 1:
            raise WireError(f"{where} stage {i} has id {s[0]}, expected {i + 1}")
        dpis.append((int.from_bytes(s[1:3], "big"), int.from_bytes(s[3:5], "big")))
    return active, dpis


def read_live(fd):
    a = need_ok(fd, "live DPI read", 0x04, 0x85, 0x07, bytes([NOSTORE]))
    return int.from_bytes(a.args[1:3], "big"), int.from_bytes(a.args[3:5], "big")


def table_args(storage, active, dpis):
    args = bytearray([storage, active, len(dpis)])
    for i, (x, y) in enumerate(dpis):
        args += bytes([i + 1]) + x.to_bytes(2, "big") + y.to_bytes(2, "big") + b"\x00\x00"
    return bytes(args)


def write_table(fd, storage, table):
    a = exchange(fd, 0x04, 0x06, STAGES_SIZE, table_args(storage, *table))
    time.sleep(0.02)
    return a.status_name()


def write_live(fd, x, y):
    args = bytes([NOSTORE]) + x.to_bytes(2, "big") + y.to_bytes(2, "big") + b"\x00\x00"
    return exchange(fd, 0x04, 0x05, 0x07, args).status_name()


def show(table):
    active, dpis = table
    stages = " ".join(f"[{i + 1}]{x}" + ("" if x == y else f"x{y}") for i, (x, y) in enumerate(dpis))
    return f"active {active}/{len(dpis)}  {stages}"


def mark(same):
    return "same" if same else "DIFFERS"


def step(fd, label, table):
    """Write table to flash; True if flash, RAM and live all match it."""
    status = write_table(fd, VARSTORE, table)
    flash, ram, live = read_table(fd, VARSTORE), read_table(fd, NOSTORE), read_live(fd)
    active, dpis = table
    want_live = dpis[active - 1]
    print(label)
    print(f"  wrote: {show(table)}  -> {status}")
    print(f"  flash: {show(flash)}  {mark(flash == table)}")
    print(f"  RAM:   {show(ram)}  {mark(ram == table)}")
    print(f"  live:  {live[0]}x{live[1]}  {mark(live == want_live)} (active stage is {want_live[0]}x{want_live[1]})")
    return status == "ok" and flash == table and ram == table and live == want_live


def steps_for(orig):
    """(label, table) for this mouse's table."""
    active, dpis = orig
    n = len(dpis)
    out = [("1. unchanged rewrite", orig)]

    i = next((j for j in range(n) if j != active - 1), 0)
    new = 900 if dpis[i] == (800, 800) else 800
    changed = list(dpis)
    changed[i] = (new, new)
    which = "the active one" if i == active - 1 else "not the active one"
    out.append((f"2. stage {i + 1} to {new}, {which}", (active, changed)))

    if n > 1:
        moved = active - 1 if active > 1 else 2
        out.append((f"3. active {active} -> {moved}", (moved, dpis)))

    if n < MAX_STAGES:
        extra = [(d, d) for d in EXTRA_DPIS]
        out.append((f"4. grow to {n + 1} stages", (active, dpis + extra[:1])))
        if n + 1 < MAX_STAGES:
            out.append((f"5. grow to {MAX_STAGES} stages", (active, dpis + extra[: MAX_STAGES - n])))
    else:
        drop = n - 1 if active != n else 0
        kept = [d for j, d in enumerate(dpis) if j != drop]
        new_active = active - 1 if drop < active - 1 else active
        out.append((f"4. drop stage {drop + 1} (disabled in Piper)", (new_active, kept)))
    return out


def restore(fd, orig, live0):
    """Flash, then RAM and live only if they didn't follow. True if all back."""
    write_table(fd, VARSTORE, orig)
    if read_table(fd, NOSTORE) != orig:
        print("  RAM didn't follow the flash write; writing it too")
        write_table(fd, NOSTORE, orig)
    if read_live(fd) != live0:
        print("  live DPI didn't follow; writing it too")
        write_live(fd, *live0)
    flash, ram, live = read_table(fd, VARSTORE), read_table(fd, NOSTORE), read_live(fd)
    print(f"after\n  flash: {show(flash)}\n  RAM:   {show(ram)}\n  live:  {live[0]}x{live[1]}")
    return (flash, ram, live) == (orig, orig, live0)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("node", help="/dev/hidrawN, the config interface")
    opts = parser.parse_args()

    product, name = razer_node(opts.node)
    print(f"# {opts.node}  1532:{product:04x}  {name}")
    with open(opts.node, "rb+", buffering=0) as f:
        fd = f.fileno()
        flash0, ram0, live0 = read_table(fd, VARSTORE), read_table(fd, NOSTORE), read_live(fd)
        print(f"before\n  flash: {show(flash0)}\n  RAM:   {show(ram0)}\n  live:  {live0[0]}x{live0[1]}")
        if flash0 != ram0:
            sys.exit("flash and RAM already differ; not writing")
        orig = flash0

        results = []
        try:
            for label, table in steps_for(orig):
                results.append((label, step(fd, label, table)))
        except WireError as e:
            print(f"stopped: {e}")
            results.append(("(stopped)", False))
        finally:
            try:
                restored = restore(fd, orig, live0)
            except WireError as e:
                print(f"restore stopped: {e}\n  original: {show(orig)}, live {live0[0]}x{live0[1]}")
                restored = False

        print("\nsummary")
        for label, good in results:
            print(f"  {'as written' if good else 'NOT as written'}  {label}")
        if not restored:
            sys.exit("NOT RESTORED")
        print("restored")


if __name__ == "__main__":
    main()
