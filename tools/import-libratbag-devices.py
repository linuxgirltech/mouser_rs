#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Copy libratbag's .device files for one driver into devices/.

Reads from a git ref of a libratbag checkout, not its working tree, so the
result names an exact upstream commit and local branches can't leak in:

    uv run tools/import-libratbag-devices.py ~/Projects/libratbag
    uv run tools/import-libratbag-devices.py ~/Projects/libratbag --ref v0.18 --dry-run

With no --ref it takes origin/master, else origin/main, else a local master
or main. That reads the local copy of the remote branch, so
`git -C <repo> fetch` first for the newest files.

Files are copied byte for byte. What was imported, and from which commit, goes in
devices/LIBRATBAG_IMPORT, per driver; a re-run for a driver replaces exactly
that driver's files, so mouser's own files are never touched. libratbag's licence goes in
devices/LICENSE-libratbag (MIT, keep it with the files).

Skipped, and listed:
- a file whose DeviceType isn't in --types (default mouse; devices.rs
  checks that everything shipped is a mouse);
- a file sharing a DeviceMatch token or a filename with one of mouser's own:
  ours wins, and DeviceDb::find has no precedence rule yet;
- a file using a driver key in BLOCKING for its driver: mouser's driver
  doesn't honour it yet, and getting it wrong talks to the wrong device.
Keys in IGNORED are imported but noted, once per key.
"""

from __future__ import annotations

import argparse
import configparser
import subprocess
import sys
from pathlib import Path

# Keys that change how the driver talks to the device. Move a key out once
# the driver reads it.
BLOCKING: dict[str, set[str]] = {
    "hidpp20": {"DeviceIndex", "Quirk", "Quirks"},
}
# Count overrides; the driver discovers these from the device instead.
IGNORED: dict[str, set[str]] = {
    "hidpp20": {"Buttons", "Leds"},
}

MANIFEST = "LIBRATBAG_IMPORT"
LICENSE = "LICENSE-libratbag"
DEVICES_PATH = "data/devices"
# Upstream's default branch, never whatever happens to be checked out.
# Remote first: a local master can carry unpushed work. Fetch before running.
DEFAULT_REFS = ("origin/master", "origin/main", "master", "main")


def git(repo: Path, *args: str) -> bytes:
    return subprocess.run(
        ["git", "-C", str(repo), *args], check=True, capture_output=True
    ).stdout


def resolve(repo: Path, ref: str | None) -> tuple[str, str]:
    """(ref, commit). An explicit ref must exist; else the first default."""
    for candidate in [ref] if ref else DEFAULT_REFS:
        done = subprocess.run(
            ["git", "-C", str(repo), "rev-parse", "-q", "--verify", f"{candidate}^{{commit}}"],
            capture_output=True,
            text=True,
        )
        if done.returncode == 0:
            return candidate, done.stdout.strip()
    tried = ref or ", ".join(DEFAULT_REFS)
    sys.exit(f"{repo}: no commit at {tried}")


def parse(text: str, name: str) -> configparser.ConfigParser:
    cp = configparser.ConfigParser(
        interpolation=None, strict=False, comment_prefixes=("#", ";")
    )
    cp.optionxform = str  # keys are case-sensitive
    cp.read_string(text, source=name)
    return cp


def matches(cp: configparser.ConfigParser) -> set[str]:
    raw = cp.get("Device", "DeviceMatch", fallback="")
    return {t.strip().lower() for t in raw.split(";") if t.strip()}


def read_manifest(devices: Path) -> dict[str, dict]:
    """Driver -> {"commit", "date", "files"}. One block per driver, so
    importing a second driver leaves the first one's files alone."""
    out: dict[str, dict] = {}
    path = devices / MANIFEST
    if not path.exists():
        return out
    for line in path.read_text().splitlines():
        if line.startswith("#") or not line.strip():
            continue
        kind, driver, rest = line.split(" ", 2)
        block = out.setdefault(driver, {"commit": "", "date": "", "files": set()})
        if kind == "commit":
            block["commit"], block["date"] = rest.split(" ", 1)
        elif kind == "file":
            block["files"].add(rest.strip())
    return out


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("repo", type=Path, help="a libratbag git checkout")
    ap.add_argument(
        "--ref",
        help="default: the first of " + ", ".join(DEFAULT_REFS) + " that exists",
    )
    ap.add_argument("--driver", default="hidpp20", help="default: hidpp20")
    ap.add_argument(
        "--devices",
        type=Path,
        default=Path(__file__).resolve().parent.parent / "devices",
        help="default: this repo's devices/",
    )
    ap.add_argument(
        "--types",
        default="mouse",
        help="DeviceType values to take, comma-separated; default: mouse",
    )
    ap.add_argument("--dry-run", action="store_true", help="report, write nothing")
    args = ap.parse_args()

    ref, commit = resolve(args.repo, args.ref)
    date = git(args.repo, "show", "-s", "--format=%cs", commit).decode().strip()
    listing = git(args.repo, "ls-tree", "-z", "--name-only", commit, f"{DEVICES_PATH}/")
    names = [
        Path(p).name
        for p in listing.decode().split("\0")
        if p.endswith(".device")
    ]

    devices: Path = args.devices
    manifest = read_manifest(devices)
    any_imported = set().union(*(b["files"] for b in manifest.values()))
    previous = manifest.get(args.driver, {}).get("files", set())

    # Ours: every .device no import wrote, whatever its driver.
    own_tokens: dict[str, str] = {}
    own_names: set[str] = set()
    for path in sorted(devices.glob("*.device")):
        if path.name in any_imported:
            continue
        own_names.add(path.name.lower())
        for token in matches(parse(path.read_text(), path.name)):
            own_tokens[token] = path.name

    blocking = BLOCKING.get(args.driver, set())
    ignored = IGNORED.get(args.driver, set())

    types = {t.strip().lower() for t in args.types.split(",")}

    imported: dict[str, bytes] = {}
    other_type: list[str] = []
    overlapping: list[str] = []
    blocked: list[str] = []
    noted: dict[str, list[str]] = {}
    for name in sorted(names, key=str.lower):
        data = git(args.repo, "show", f"{commit}:{DEVICES_PATH}/{name}")
        cp = parse(data.decode(), name)
        if cp.get("Device", "Driver", fallback="") != args.driver:
            continue

        kind = cp.get("Device", "DeviceType", fallback="").lower()
        if kind not in types:
            other_type.append(f"{name}: {kind or 'no DeviceType'}")
            continue

        tokens = matches(cp)
        mine = sorted({own_tokens[t] for t in tokens if t in own_tokens})
        if mine or name.lower() in own_names:
            extra = sorted(t for t in tokens if t not in own_tokens)
            note = f" (not in ours: {', '.join(extra)})" if extra and mine else ""
            overlapping.append(f"{name}: covered by {', '.join(mine) or name}{note}")
            continue

        section = f"Driver/{args.driver}"
        keys = set(cp[section]) if cp.has_section(section) else set()
        if hit := sorted(keys & blocking):
            blocked.append(f"{name}: {', '.join(hit)}")
            continue
        for key in sorted(keys & ignored):
            noted.setdefault(key, []).append(name)
        imported[name] = data

    stale = sorted(previous - imported.keys())

    print(f"libratbag {ref} = {commit[:12]} ({date}), driver {args.driver}")
    print(f"import: {len(imported)}")
    if stale:
        print(f"remove (imported before, not now): {len(stale)}")
        for name in stale:
            print(f"  {name}")
    if other_type:
        print(f"skipped, not {args.types}: {len(other_type)}")
        for line in other_type:
            print(f"  {line}")
    if overlapping:
        print(f"skipped, ours covers it: {len(overlapping)}")
        for line in overlapping:
            print(f"  {line}")
    if blocked:
        print(f"skipped, key the driver doesn't honour: {len(blocked)}")
        for line in blocked:
            print(f"  {line}")
    for key, files in noted.items():
        print(f"imported, {key}= ignored by the driver: {len(files)} files")

    if args.dry_run:
        return 0

    for name in stale:
        (devices / name).unlink(missing_ok=True)
    for name, data in imported.items():
        (devices / name).write_bytes(data)
    (devices / LICENSE).write_bytes(git(args.repo, "show", f"{commit}:COPYING"))

    manifest[args.driver] = {"commit": commit, "date": date, "files": set(imported)}
    lines = [
        "# Written by tools/import-libratbag-devices.py from",
        "# https://github.com/libratbag/libratbag. Don't edit by hand: a re-run",
        f"# for a driver replaces that driver's files. Licence: {LICENSE}.",
    ]
    for driver in sorted(manifest):
        block = manifest[driver]
        lines.append(f"commit {driver} {block['commit']} {block['date']}")
        lines += [f"file {driver} {n}" for n in sorted(block["files"], key=str.lower)]
    (devices / MANIFEST).write_text("\n".join(lines) + "\n")
    print(f"wrote {devices}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
