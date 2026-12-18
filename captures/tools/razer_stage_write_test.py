#!/usr/bin/env python3
"""Does a Razer mouse take a DPI stage table write (04/06)?

WRITES, to RAM and once to flash. Each step changes one thing and reads
back; the original table goes back to both, and the live DPI, at the end
whatever happened. Exits non-zero if anything didn't come back.
Usage: uv run --no-project captures/tools/razer_stage_write_test.py /dev/hidrawN
"""
import argparse
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from razer_probe import STATUS, query  # noqa: E402

TID = 0xFF
NOSTORE = 0x00
VARSTORE = 0x01
STAGE_LEN = 7


def decode(args):
    """storage, active, count, then 7 bytes a stage: id, X BE, Y BE, 00 00."""
    active, count = args[1], args[2]
    stages = []
    for i in range(count):
        s = args[3 + i * STAGE_LEN : 3 + (i + 1) * STAGE_LEN]
        stages.append((s[0], int.from_bytes(s[1:3], "big"), int.from_bytes(s[3:5], "big")))
    return active, stages


def show(table):
    active, stages = table
    return f"active {active}, " + " ".join(f"[{i}]{x}" + ("" if x == y else f"x{y}") for i, x, y in stages)


def read_stages(fd, storage):
    resp, crc_ok = query(fd, TID, 0x04, 0x86, 0x26, bytes([storage]))
    if resp[0] != 2 or not crc_ok:
        sys.exit(f"stage read failed: status {resp[0]:#04x}")
    return decode(resp[8 : 8 + resp[5]])


def read_live(fd):
    resp, crc_ok = query(fd, TID, 0x04, 0x85, 0x07, bytes([NOSTORE]))
    if resp[0] != 2 or not crc_ok:
        sys.exit(f"DPI read failed: status {resp[0]:#04x}")
    return int.from_bytes(resp[9:11], "big"), int.from_bytes(resp[11:13], "big")


def write_stages(fd, storage, table):
    active, stages = table
    args = bytearray([storage, active, len(stages)])
    for sid, x, y in stages:
        args += bytes([sid]) + x.to_bytes(2, "big") + y.to_bytes(2, "big") + b"\x00\x00"
    resp, crc_ok = query(fd, TID, 0x04, 0x06, 0x26, bytes(args))
    time.sleep(0.02)
    return STATUS.get(resp[0], hex(resp[0]))


def write_live(fd, x, y):
    args = bytes([NOSTORE]) + x.to_bytes(2, "big") + y.to_bytes(2, "big") + b"\x00\x00"
    query(fd, TID, 0x04, 0x05, 0x07, args)
    time.sleep(0.02)


def with_stage(table, index, dpi):
    active, stages = table
    stages = list(stages)
    sid, _, _ = stages[index]
    stages[index] = (sid, dpi, dpi)
    return active, stages


def step(fd, label, storage, table):
    status = write_stages(fd, storage, table)
    ram, flash, live = read_stages(fd, NOSTORE), read_stages(fd, VARSTORE), read_live(fd)
    print(f"{label}")
    print(f"  wrote ({'flash' if storage else 'RAM'}): {show(table)}  -> {status}")
    print(f"  RAM:   {show(ram)}")
    print(f"  flash: {show(flash)}")
    print(f"  live:  {live[0]}x{live[1]}")
    return ram, flash, live


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("node", help="/dev/hidrawN, the config interface")
    opts = parser.parse_args()

    with open(opts.node, "rb+", buffering=0) as f:
        fd = f.fileno()
        ram0, flash0, live0 = read_stages(fd, NOSTORE), read_stages(fd, VARSTORE), read_live(fd)
        print(f"before\n  RAM:   {show(ram0)}\n  flash: {show(flash0)}\n  live:  {live0[0]}x{live0[1]}")
        if ram0 != flash0:
            sys.exit("RAM and flash already differ; not writing")
        orig = flash0
        active0, stages0 = orig
        if active0 < 2:
            sys.exit("needs the active stage to be 2 or more, to move it down")

        try:
            step(fd, "1. unchanged rewrite", NOSTORE, orig)
            step(fd, "2. stage 1 to 500, not the active one", NOSTORE, with_stage(orig, 0, 500))
            step(fd, f"3. active {active0} -> {active0 - 1}", NOSTORE, (active0 - 1, stages0))
            zero_based = (active0, [(i, x, y) for i, (_, x, y) in enumerate(stages0)])
            step(fd, "4. stage ids 0-based, as openrazer writes them", NOSTORE, zero_based)
            step(fd, "5. stage 1 to 500, to flash", VARSTORE, with_stage(orig, 0, 500))
        finally:
            write_stages(fd, VARSTORE, orig)
            write_stages(fd, NOSTORE, orig)
            write_live(fd, *live0)
            ram, flash, live = read_stages(fd, NOSTORE), read_stages(fd, VARSTORE), read_live(fd)
            print(f"after\n  RAM:   {show(ram)}\n  flash: {show(flash)}\n  live:  {live[0]}x{live[1]}")
            if (ram, flash, live) != (orig, orig, live0):
                sys.exit("NOT RESTORED")
            print("restored")


if __name__ == "__main__":
    main()
