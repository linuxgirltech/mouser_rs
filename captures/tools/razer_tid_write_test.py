#!/usr/bin/env python3
"""Does a Razer mouse check the transaction id on writes?

WRITES. Sets the live DPI (04/05 with NOSTORE: RAM only, flash untouched)
once per transaction id, reads it back each time, then puts the original
back. The stored DPI is checked before and after and never written. A
replug also undoes it.
Usage: uv run --no-project captures/tools/razer_tid_write_test.py /dev/hidrawN
"""
import argparse
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from razer_probe import STATUS, query  # noqa: E402

NOSTORE = 0x00
VARSTORE = 0x01
READ_TID = 0x1F
# openrazer's for the Basilisk V3, the DeathAdder's two, zero (openrazer
# swaps it for ff with a warning), and one nobody uses.
TIDS = [0x1F, 0xFF, 0x3F, 0x00, 0x42]


def read_dpi(fd, storage):
    resp, crc_ok = query(fd, READ_TID, 0x04, 0x85, 0x07, bytes([storage]))
    if resp[0] != 2 or not crc_ok:
        sys.exit(f"DPI read failed: status {resp[0]:#04x}, crc {'ok' if crc_ok else 'BAD'}")
    return int.from_bytes(resp[9:11], "big"), int.from_bytes(resp[11:13], "big")


def write_dpi(fd, tid, x, y):
    args = bytes([NOSTORE]) + x.to_bytes(2, "big") + y.to_bytes(2, "big") + b"\x00\x00"
    resp, crc_ok = query(fd, tid, 0x04, 0x05, 0x07, args)
    return resp, crc_ok


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("node", help="/dev/hidrawN, the config interface")
    opts = parser.parse_args()

    with open(opts.node, "rb+", buffering=0) as f:
        fd = f.fileno()
        live = read_dpi(fd, NOSTORE)
        stored = read_dpi(fd, VARSTORE)
        print(f"before: live {live[0]}x{live[1]}, stored {stored[0]}x{stored[1]}")

        try:
            for i, tid in enumerate(TIDS):
                target = 1000 + 100 * i  # a different value each time, so each write shows
                resp, crc_ok = write_dpi(fd, tid, target, target)
                status = STATUS.get(resp[0], hex(resp[0]))
                time.sleep(0.02)
                after = read_dpi(fd, NOSTORE)
                landed = "applied" if after == (target, target) else "NOT applied"
                print(
                    f"tid={tid:02x} write {target:5}: {status:14} echo tid={resp[1]:02x} "
                    f"crc={'ok' if crc_ok else 'BAD'} -> live {after[0]}x{after[1]} {landed}"
                )
        finally:
            write_dpi(fd, READ_TID, *live)
            time.sleep(0.02)
            back = read_dpi(fd, NOSTORE)
            back_stored = read_dpi(fd, VARSTORE)
            print(f"after:  live {back[0]}x{back[1]}, stored {back_stored[0]}x{back_stored[1]}")
            if back != live or back_stored != stored:
                sys.exit("NOT RESTORED: replug the mouse to reset the live DPI")


if __name__ == "__main__":
    main()
