# mouser_rs

A Rust reimplementation of [libratbag](https://github.com/libratbag/libratbag)
and `ratbagd`: configuration of gaming mice and other configurable input
devices.

- **`libmouser`** — device model, `.device` database, hidraw access, drivers.
- **`mouserd`** — exposes it over D-Bus.

## Status

**Pre-alpha, closing in on the first alpha (`0.1.0-alpha`).** The library
side works on real hardware; the D-Bus daemon is the main piece left.

| Driver     | Devices                                   | State                                   |
|------------|-------------------------------------------|-----------------------------------------|
| `c18`      | Zelotes C-18                              | Working: DPI stages, buttons, LEDs      |
| `keychron` | Keychron M5 8K, Ultra-Link 8K receiver    | Working: DPI, report rate, buttons, profiles; 8K and 1K dialects |
| `hidpp20`  | Logitech G502 Hero, MX Master family, MX Vertical | Protocol framing done; `probe` not yet, so not registered |

### Road to alpha

- [x] `types.rs` wire conversions
- [x] `.device` parsing (`db.rs`)
- [x] hidraw ioctls, report descriptor parsing
- [x] udev enumeration and hotplug
- [x] `c18` and `keychron` drivers, hardware-tested
- [x] `Device` validation seam, reload, active profile switching
- [ ] `mouserd` startup: probe, serve the object tree, take the bus name
- [ ] D-Bus interfaces: `Manager`, `Device`, `Profile`, `Resolution`, `Button`, `Led`
- [ ] Piper drives a C-18 and a Keychron end to end
- [ ] `hidpp20` probe and feature discovery

Expect breaking changes until the alpha tag. Don't package it yet.

## Layout

```
crates/libmouser/src/
  types.rs        wire values - D-Bus discriminants
  device.rs       Device/Profile/Resolution/Button/Led; set_* are the
                  validation seam
  db.rs           .device file parsing
  hid.rs          hidraw ioctls
  descriptor.rs   HID report descriptor parsing
  hid_usage.rs    HID usage tables, keycode mapping
  enumerate.rs    udev discovery + hotplug
  driver/mod.rs   Driver + DeviceBackend traits, registry
  driver/c18.rs       Zelotes C-18
  driver/keychron.rs  Keychron (8K and 1K dialects)
  driver/hidpp20.rs   Logitech HID++ 2.0
crates/libmouser/examples/   c18, keychron - poke a real device
crates/libmouser/tests/      unit, integration, hardware (#[ignore]d)
crates/mouserd/src/
  names.rs        bus name, paths - one file to flip for ratbagd compat
  state.rs        shared state
  dbus/           one module per interface
data/             dbus policy, systemd unit, dev udev rule
devices/          .device database entries
docs/             D-Bus API reference, driver notes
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
