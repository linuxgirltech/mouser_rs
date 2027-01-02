# pipsqueak

A Rust reimplementation of [libratbag](https://github.com/libratbag/libratbag)
and `ratbagd`: configuration of gaming mice and other configurable input
devices.

- **`libpipsqueak`** — device model, `.device` database, hidraw access, drivers.
- **`pipsqueakd`** — exposes it over D-Bus.

## Status

**Alpha candidate (`0.1.0-alpha.1`).** The daemon probes devices, serves the
ratbagd object tree, takes the bus name and follows hotplug. Every interface
is in place (`Manager`, `Device`, `Profile`, `Resolution`, `Button`, `Led`);
a failed commit re-reads the device and emits `Resync`. Stock Piper has
programmed a C-18, a Keychron M5 8K and a Razer Pro Click V2 Vertical
through it.

| Driver     | Devices | State |
|------------|---------|-------|
| `c18`      | Zelotes C-18 | DPI stages, report rate, buttons (clicks and specials), LEDs, two profiles. Can't be read back, so it starts from the factory tables. Key bindings and macros not yet. |
| `keychron` | Keychron M5 8K, wired or through the Ultra-Link 8K | DPI, report rate, buttons. Only the active profile can be read; the other four show disabled until switched to. The M6's 1K dialect is recognised and refused. |
| `hidpp20`  | Logitech G502 Hero, MX Master family, MX Vertical, and 36 more imported from libratbag's database; other HID++ 2.0 Logitech mice without a `.device` file | Onboard-profile mice: profiles, DPI, report rate, LEDs, buttons. Host-mode mice (the MX family): one profile, no button remapping yet. Wired, Bluetooth, Unifying and Bolt. |
| `aerox`    | SteelSeries Aerox 5 (wired) | DPI, report rate, LEDs, buttons. The mouse can't be read back, so it starts from rivalcfg's defaults, not its own settings. |
| `razer`    | DeathAdder Essential 2021, Basilisk V3, Pro Click V2 Vertical (wired and receiver); other Razer mice read-only | One profile: DPI stages, report rate (125-1000 Hz), LEDs. Writes checked on the Pro Click, wired and through the receiver. A Razer mouse with no `.device` file is claimed read-only: it shows what it's set to, and commits are refused. |

All are tested on real hardware. Notes on each protocol are in
[`docs/driver-notes.md`](docs/driver-notes.md).

### Road to alpha

- [x] `.device` parsing, hidraw ioctls, report descriptor parsing
- [x] udev enumeration and hotplug
- [x] `c18`, `keychron`, `hidpp20`, `aerox` and `razer` drivers, hardware-tested
- [x] `Device` validation seam, reload, active profile switching
- [x] `pipsqueakd` startup: probe, serve the object tree, take the bus name
- [x] D-Bus interfaces: `Manager`, `Device`, `Profile`, `Resolution`, `Button`, `Led`
- [x] Piper drives a C-18, a Keychron and a Razer end to end
- [x] Arch packages ([`packaging/arch/`](packaging/arch/README.md))
- [ ] Tag `v0.1.0-alpha.1`

Expect breaking changes until the alpha tag. What comes after it:
[`docs/roadmap.md`](docs/roadmap.md).

## Layout

```
crates/libpipsqueak/src/
  lib.rs          Context: database, drivers, probing
  db.rs           .device files
  device.rs       the device model and its validation
  types.rs        D-Bus wire values
  hid.rs          hidraw ioctls
  descriptor.rs   report descriptor walking
  hid_usage.rs    HID usage to evdev keycode tables
  enumerate.rs    udev discovery + hotplug
  driver/mod.rs   Driver + DeviceBackend traits, registry
  driver/c18.rs       Zelotes C-18
  driver/keychron.rs  Keychron (8K dialect; 1K recognised)
  driver/hidpp20.rs   Logitech HID++ 2.0
  driver/receiver.rs  Logitech Bolt receivers
  driver/aerox.rs     SteelSeries Aerox 5
  driver/razer.rs     Razer
crates/libpipsqueak/examples/   c18, keychron - poke a real device
crates/libpipsqueak/tests/      unit, integration, hardware (#[ignore]d)
crates/pipsqueakd/src/
  main.rs         startup order, CLI
  names.rs        bus name, paths - one file to flip for ratbagd compat
  state.rs        shared state
  hotplug.rs      adding and removing devices at runtime
  dbus/           one module per interface
crates/pipsqueakd/tests/        unit tests per interface, wire names
data/             dbus policy and service, systemd unit, dev udev rule
devices/          .device database, including libratbag's (LIBRATBAG_IMPORT)
docs/             D-Bus API reference, driver notes, roadmap
packaging/arch/   PKGBUILDs: pipsqueak, pipsqueak-git, piper-pipsqueak
```

## Building and testing

```bash
cargo build
cargo test --workspace
```

The daemon's tests serve objects on the session bus; without one, run them
under `dbus-run-session -- cargo test --workspace`.

Hardware tests need a plugged-in device and the dev udev rule from `data/`:

```bash
cargo test -p libpipsqueak --test hardware -- --ignored --nocapture
```

The examples read the database from `devices/` by default; point
`LIBPIPSQUEAK_DATA_DIR` elsewhere to override:

```bash
cargo run -p libpipsqueak --example keychron
```

`docs/driver-notes.md` covers what kind of driver this is (userspace hidraw,
not a kernel module), how to observe what the hardware is actually doing, and
the protocol behaviours that are not obvious from the wire format.

`ratbagctl` is a working implementation of the same thing — use it as an
oracle. Don't run it and `pipsqueakd` against one device at the same time.

pipsqueak builds on Rust 1.95 or newer. With rustup, run `rustup toolchain install`
in the repo to get the pinned toolchain from `rust-toolchain.toml`.
Distro Rust packages ignore that file and work as long as they're 1.95+.

## Running pipsqueakd

On the session bus, no root or policy file needed. Piper won't see it there,
but `busctl --user` will:

```bash
cargo run -p pipsqueakd -- --session --data-dir devices -v
```

`--device /dev/hidrawN` (repeatable) probes only those nodes instead of
enumerating. `-v` is debug, `-vv` trace; `RUST_LOG` overrides both.

For Piper, either install the package (below), or build with
`--features devel` and run it as root on the system bus with the devel policy
from `data/dbus/` installed (see Compatibility).

## Installing

Arch packages are in [`packaging/arch/`](packaging/arch/README.md): `pipsqueak`
for a tagged release, `pipsqueak-git` for `main`, and `piper-pipsqueak`, Piper with
extra device drawings. The daemon is D-Bus activated, so it starts when Piper
first asks for it.

## Compatibility

`pipsqueakd` is a drop-in `ratbagd`. It owns `org.freedesktop.ratbag1` and
exports the same interfaces under the same object paths, so **Piper and
`ratbagctl` drive it unchanged** — nothing is patched on their side. That is
the point: a device pipsqueakd supports and libratbag does not becomes
configurable in a GUI the user already has installed.

The cost is that it **conflicts with `ratbagd`** — two processes cannot own
one well-known name, so the packages conflict with `libratbag`. Arch's
`piper` depends on `libratbag`, so with pipsqueak installed use `piper-pipsqueak`.

For development, build with `--features devel` to own
`org.freedesktop.ratbag_devel1` instead, which Piper understands natively.
That lets pipsqueakd run alongside the system `ratbagd`, keeping `ratbagctl`
available as an oracle. Install `data/dbus/org.freedesktop.ratbag_devel1.conf`
for it; like the udev rule, that file is development-only and must not ship.

`Manager.APIVersion` must equal libratbag's `ratbagd_api_version` (currently
`2`) exactly — Piper compares with `!=` and refuses to start on a mismatch
without naming the cause.

## Licence

MIT, as libratbag is. The D-Bus API and the `.device` file format follow
libratbag's. The C-18 driver and the HID usage tables are ported from
libratbag (MIT, noted in each file), and `devices/` carries libratbag's
database files under its licence (`devices/LICENSE-libratbag`). The Aerox
protocol comes from rivalcfg (WTFPL); openrazer was read as reference only.
