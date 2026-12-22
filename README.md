# mouser_rs

A Rust reimplementation of [libratbag](https://github.com/libratbag/libratbag)
and `ratbagd`: configuration of gaming mice and other configurable input
devices.

- **`libmouser`** — device model, `.device` database, hidraw access, drivers.
- **`mouserd`** — exposes it over D-Bus.

## Status

**Alpha candidate (`0.1.0-alpha`).** The daemon is up: it probes devices,
serves the ratbagd object tree, takes the bus name, and follows hotplug.
Every interface is in place (`Manager`, `Device`, `Profile`, `Resolution`,
`Button`, `Led`); a failed commit emits `Resync` and re-reads the device.

| Driver     | Devices | State |
|------------|---------|-------|
| `c18`      | Zelotes C-18 | DPI stages, buttons, LEDs. Macros not yet. |
| `keychron` | Keychron M5 8K, wired or through the Ultra-Link 8K | DPI, report rate, buttons, profiles. The 1K (M6), 4K and 8K-Nordic dialects are recognised and refused. |
| `hidpp20`  | Logitech G502 Hero, MX Master family, MX Vertical; other HID++ 2.0 Logitech mice without a `.device` file | Onboard-profile mice: profiles, DPI, report rate, LEDs, buttons. Host-mode mice (the MX family): one profile, no button remapping yet. Wired, Bluetooth, Unifying and Bolt. |
| `aerox`    | SteelSeries Aerox 5 (wired) | DPI, report rate, LEDs, buttons. The mouse can't be read back, so it starts from rivalcfg's defaults, not its own settings. |
| `razer`    | DeathAdder Essential 2021, Basilisk V3, Pro Click V2 Vertical (wired and receiver) | Read-only for now: DPI stages, report rate (125-1000 Hz) and LEDs are read on probe and reload. Writes (`commit`) aren't done yet. Plan: [`docs/razer-alpha-plan.md`](docs/razer-alpha-plan.md). |

All are tested on real hardware; for `razer`, that means reads.

### Road to alpha

- [x] `types.rs` wire conversions
- [x] `.device` parsing (`db.rs`)
- [x] hidraw ioctls, report descriptor parsing
- [x] udev enumeration and hotplug
- [x] `c18` and `keychron` drivers, hardware-tested
- [x] `c18`, `keychron`, `hidpp20` and `aerox` drivers, hardware-tested
- [x] `Device` validation seam, reload, active profile switching
- [x] `hidpp20` probe and feature discovery
- [ ] `mouserd` startup: probe, serve the object tree, take the bus name
- [ ] D-Bus interfaces: `Manager`, `Device`, `Profile`, `Resolution`, `Button`, `Led`
- [x] `hidpp20` probe, feature discovery, onboard profiles
- [x] `mouserd` startup: probe, serve the object tree, take the bus name
- [x] D-Bus interfaces: `Manager`, `Device`, `Profile`, `Resolution`, `Button`, `Led`
- [ ] Piper drives a C-18 and a Keychron end to end
- [ ] `razer` writes (`commit`), or leave Razer read-only for the tag

Expect breaking changes until the alpha tag. Don't package it yet.

## Layout

```
enumerate.rs    udev discovery + hotplug
  driver/mod.rs   Driver + DeviceBackend traits, registry
  driver/c18.rs       Zelotes C-18
  driver/keychron.rs  Keychron (8K and 1K dialects)
  driver/keychron.rs  Keychron (8K dialect)
  driver/hidpp20.rs   Logitech HID++ 2.0
  driver/receiver.rs  Logitech Bolt receivers
  driver/aerox.rs     SteelSeries Aerox 5
  driver/razer.rs     Razer
crates/libmouser/examples/   c18, keychron - poke a real device
crates/libmouser/tests/      unit, integration, hardware (#[ignore]d)
crates/mouserd/src/
  main.rs         startup order, CLI
  names.rs        bus name, paths - one file to flip for ratbagd compat
  state.rs        shared state
  hotplug.rs      adding and removing devices at runtime
  dbus/           one module per interface
crates/mouserd/tests/        unit tests per interface
data/             dbus policy, systemd unit, dev udev rule
data/             dbus policy and service, systemd unit, dev udev rule
devices/          .device database entries
docs/             D-Bus API reference, driver notes
docs/             D-Bus API reference, driver notes, Razer plan, roadmap
```

## Building and testing

```bash
cargo build
cargo test --workspace
```

Hardware tests need a plugged-in device and the dev udev rule from `data/`:

```bash
cargo test -p libmouser --test hardware -- --ignored --nocapture
```

The examples read the database from `devices/` by default; point
`LIBMOUSER_DATA_DIR` elsewhere to override:

```bash
cargo run -p libmouser --example keychron
```

`docs/driver-notes.md` covers what kind of driver this is (userspace hidraw,
not a kernel module), how to observe what the hardware is actually doing, and
the protocol behaviours that are not obvious from the wire format.

`ratbagctl` is a working implementation of the same thing — use it as an
oracle. Don't run it and `mouserd` against one device at the same time.

## Running mouserd

On the session bus, no root or policy file needed. Piper won't see it there,
but `busctl --user` will:

```bash
cargo run -p mouserd -- --session --data-dir devices -v
```

`--device /dev/hidrawN` (repeatable) probes only those nodes instead of
enumerating. `-v` is debug, `-vv` trace; `RUST_LOG` overrides both.

For Piper, build with `--features devel` and run it as root on the system
bus, with the devel policy from `data/dbus/` installed (see Compatibility).

## Compatibility

`mouserd` is a drop-in `ratbagd`. It owns `org.freedesktop.ratbag1` and
exports the same interfaces under the same object paths, so **Piper and
`ratbagctl` drive it unchanged** — nothing is patched on their side. That is
the point: a device mouserd supports and libratbag does not becomes
configurable in a GUI the user already has installed.

The cost is that it **conflicts with `ratbagd`** — two processes cannot own
one well-known name, so a package needs `Conflicts=libratbag`.

For development, build with `--features devel` to own
`org.freedesktop.ratbag_devel1` instead, which Piper understands natively.
That lets mouserd run alongside the system `ratbagd`, keeping `ratbagctl`
available as an oracle. Install `data/dbus/org.freedesktop.ratbag_devel1.conf`
for it; like the udev rule, that file is development-only and must not ship.

`Manager.APIVersion` must equal libratbag's `ratbagd_api_version` (currently
`2`) exactly — Piper compares with `!=` and refuses to start on a mismatch
without naming the cause.

## Licence

MIT, as libratbag is. The D-Bus API and the `.device` file format follow
libratbag's; no libratbag code is included.
