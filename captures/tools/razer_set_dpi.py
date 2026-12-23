#!/usr/bin/env python3
"""Set one DPI stage of a Razer mouse and leave it there (04/06, VARSTORE).

WRITES TO FLASH and does not restore: that's the point. The active stage
unless --stage; the rest of the table is written back as read. RAM and the
live DPI follow a flash write (seen on the Pro Click and the Basilisk), so
the new DPI is in use straight away and survives a replug. Prints the old
value so you can put it back with the same script.

Usage: uv run --no-project razer_set_dpi.py /dev/hidrawN DPI [--stage N]
"""
import argparse
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from razer_stage_commit_test import read_live, read_table, show, write_table  # noqa: E402
from razer_wire import NOSTORE, VARSTORE, razer_node  # noqa: E402

DPI_MIN = 100
DPI_STEP = 100
DPI_MAX = 30000  # the Pro Click's; no current Razer mouse goes higher


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("node", help="/dev/hidrawN, the config interface")
    parser.add_argument("dpi", type=int, help=f"{DPI_MIN}..={DPI_MAX}, in steps of {DPI_STEP}")
    parser.add_argument("--stage", type=int, help="1-based stage to change; default the active one")
    opts = parser.parse_args()

    if not DPI_MIN <= opts.dpi <= DPI_MAX or opts.dpi % DPI_STEP:
        sys.exit(f"{opts.dpi}: needs {DPI_MIN}..={DPI_MAX} in steps of {DPI_STEP}")

    product, name = razer_node(opts.node)
    print(f"# {opts.node}  1532:{product:04x}  {name}")
    with open(opts.node, "rb+", buffering=0) as f:
        fd = f.fileno()
        table = read_table(fd, VARSTORE)
        live = read_live(fd)
        active, dpis = table
        print(f"before\n  flash: {show(table)}\n  live:  {live[0]}x{live[1]}")

        stage = opts.stage or active
        if not 1 <= stage <= len(dpis):
            sys.exit(f"stage {stage}: the mouse has 1..={len(dpis)}")
        old = dpis[stage - 1]
        if old == (opts.dpi, opts.dpi):
            print(f"stage {stage} is already {opts.dpi}; nothing written")
            return

        new_dpis = list(dpis)
        new_dpis[stage - 1] = (opts.dpi, opts.dpi)
        wanted = (active, new_dpis)
        status = write_table(fd, VARSTORE, wanted)
        if status != "ok":
            sys.exit(f"write answered {status}; the mouse should be unchanged")

        flash, ram, live = read_table(fd, VARSTORE), read_table(fd, NOSTORE), read_live(fd)
        print(f"after\n  flash: {show(flash)}\n  RAM:   {show(ram)}\n  live:  {live[0]}x{live[1]}")
        if flash != wanted or ram != wanted:
            sys.exit("NOT as written")
        if stage == active and live != (opts.dpi, opts.dpi):
            sys.exit("the table took it but the live DPI didn't move")
        back = old[0] if old[0] == old[1] else f"{old[0]} (it was {old[0]}x{old[1]})"
        print(f"stage {stage} is {opts.dpi}; was {back}. To go back:")
        print(f"  uv run --no-project {Path(__file__).resolve()} {opts.node} {old[0]} --stage {stage}")


if __name__ == "__main__":
    main()
