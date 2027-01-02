# After the alpha

What comes after `0.1.0-alpha`, in rough order. Not a promise of dates.

pipsqueak is aimed at current hardware. Parity with libratbag means the same
features on the drivers it has, and reading libratbag's device database. It
doesn't mean porting every libratbag driver: the ones for older mice are
listed under [Not planned](#not-planned) with the reason.

The D-Bus surface is already at parity (API version 2, every interface,
`Resync`). Everything below is driver depth, device coverage, or daemon
behaviour that the API doesn't spell out.

## 1. libratbag database compatibility

The biggest coverage win per line of code. libratbag's database has 58
`hidpp20` entries; `devices/` has 42 Logitech files, 36 of them imported
(below). Every model in there that uses a driver pipsqueak has becomes supported
without a new driver.

### What already works

`db.rs` parses all 113 files in libratbag's installed database (checked
2026-12-22 against `/usr/share/libratbag`), nested sections included
(`[Driver/sinowealth/devices/V103]`). `quirks()` accepts both `Quirk=` and
`Quirks=`.

### What's missing

**Where the files come from.** pipsqueakd `Conflicts=libratbag`, so on a real
install `/usr/share/libratbag` is gone. The files ship with pipsqueak instead.

Done for `hidpp20`: `tools/import-libratbag-devices.py` copies them byte for
byte from upstream's default branch (`origin/master`, else `origin/main`) of
a libratbag checkout, never its working tree. `devices/LIBRATBAG_IMPORT`
records the commit and the files, per driver; `devices/LICENSE-libratbag`
carries the MIT notice. A re-run replaces only that driver's imported files.

```bash
git -C ~/Projects/libratbag fetch
uv run tools/import-libratbag-devices.py ~/Projects/libratbag
```

First run (libratbag `b8d4d3c`, 2026-08-18): 36 imported out of 61. What it
skips, and why:

- **Ours covers it (6).** A shared `DeviceMatch` token or filename. The
  script settles precedence at import time, since `find` still takes
  whichever entry sorts first. libratbag's MX Vertical file also lists
  `usb:046d:c077`, which ours doesn't; add it to ours if it's right.
- **Not a mouse (9).** Keyboards, the G935 headset, the Powerplay mat.
  `devices.rs` checks that everything shipped is a mouse. `--types` widens
  it once that changes.
- **A key the driver doesn't honour (10).** `DeviceIndex` (G Pro Wireless,
  G602) and `Quirk=` (G305, the G502 variants, G604, G705). These change how
  the driver talks to the device, so a file is held back until `hidpp20`
  reads the key; then drop it from `BLOCKING` in the script and re-run.
  `Buttons=` is imported and ignored (2 files): the driver finds the count
  from `0x1b04`.

**Drivers pipsqueak doesn't have.** An imported `Driver=hidpp10` entry has to
be skipped quietly at probe, not treated as an error, and not left to an
`unlisted` claim from another driver. A test that walks `devices/` and
checks every `Driver=` is either registered or on an explicit unsupported
list catches this when the sync script brings in something new.

**Driver names that differ.** libratbag calls it `steelseries`; pipsqueak has
`aerox`. Either rename when the SteelSeries driver grows (see 4) or map the
name.

**Per-driver keys.** Parsing keeps them, but no driver reads libratbag's yet:

| Driver | Keys in libratbag's files |
|---|---|
| `hidpp20` | `DeviceIndex` (6 files), `Buttons`, `Leds`, `Quirk=G305`, `Quirk=G602` |
| `steelseries` | `DeviceVersion` (1-4, picks the protocol), `Buttons`, `Leds`, `MacroLength`, `DpiRange` / `DpiList`, `Quirk=Rival100`, `Quirk=SenseiRAW` |
| `asus` | `Profiles`, `Buttons`, `Leds`, `Dpis`, `DpiRange`, `Wireless`, `ButtonMapping`, `Quirks=DOUBLE_DPI;STRIX_PROFILE` |
| `sinowealth` | per-firmware subsections: `DeviceName`, `Buttons`, `LedType`, `SensorType` |

`hidpp20` first, since the driver exists and the keys are few. Read
libratbag's driver for what each quirk changes before handling it; the key
name alone doesn't say.

## 2. Button remapping, driver by driver

The `Button` interface works; what a write does depends on the driver.

| Driver | Today | Next |
|---|---|---|
| `hidpp20`, onboard profiles (G502) | buttons, keys, specials, modifier+key | macros (3) |
| `hidpp20`, no onboard profiles (MX Master, MX Vertical) | refused: `commit` returns `Unsupported("remapping buttons")` | `0x1b04` remapping |
| `keychron` | 8K dialect | 1K, 4K, 8K-Nordic dialects |
| `c18` | buttons, specials. Keys encode, but `ActionTypes` doesn't offer them | keys, macros |
| `aerox` | buttons, keys | specials, macros |
| `razer` | none | find the remap command (capture Synapse) |

### `0x1b04` for host-mode HID++ mice

Mice without `0x8100` have no profile sector to patch. libratbag remaps them
through `0x1b04` (Special Keys & Mouse Buttons): `getCidInfo` lists each
control and the controls it may be remapped to, `setCidReporting` points one
at another. Limits worth knowing before starting:

- Only remap to a control in the source's own remap list. Anything else
  (a key, a special) is still `Unsupported`, and `ActionTypes` should say so.
- It's volatile. A power cycle or reconnect loses it. libratbag doesn't put
  it back; see 6.

Two of the test mice are this kind, so it can be checked on real hardware.

## 3. Macros and profile management

### HID++ macros

Bindings that aren't a single key with modifiers are refused now, because real
macros live in their own flash sectors: the binding points at a sector, and
the sector holds the event list (key down/up, waits, end). Writing one means
allocating a sector and freeing it again when the binding changes, which is a
directory write. The work overlaps with the next item.

### HID++ profile gaps

- **Enable/disable a profile.** Refused now (`Enabling or disabling a
  profile`) because it's a directory write. Piper has a toggle for it.
- **Edit a profile that isn't active.** Refused now ("switch to it first")
  because only the active profile's sector is read. libratbag reads every
  sector at probe. Costs probe time; saves a confusing error.
- **Profile names.** Check that `Profile.Name` writes reach the sector on
  mice that store them, and don't just live in memory until the next
  resync.

### Macros elsewhere

`c18` and `aerox` refuse macros. Do them after HID++, once there's one
macro path to compare against.

## 4. Drivers

Current hardware only. In order of how much each one covers.

### SteelSeries: grow `aerox` into `steelseries`

libratbag's `steelseries` driver covers older Rivals and Senseis, with a
`DeviceVersion` key choosing between four protocol variants. The newer
models (Aerox, Rival 3, Prime) aren't in its database at all. A
`steelseries` driver that reads `DeviceVersion` for the imported entries and
has its own newer variant for the Aerox covers both, without one driver per
model.

### `sinowealth`

Glorious Model O and Model D, and several unbranded mice built on the same
chip. libratbag matches them by firmware version, which is why its files
have `[Driver/sinowealth/devices/V102]`-style subsections; `db.rs` already
parses those.

Hardware: none yet. The Model O/O- is in libratbag's database (subsection
`V103`). The Glorious Model O2 Pro and Model I2 here are for reverse
engineering after the alpha, but neither is known to be sinowealth: the
original Model I is Laview (`22d4:1503`), and the "2" models may differ too.
Check each one's PID and chip before counting on it.

### `asus`

16 entries in libratbag's database, all ROG: Chakram, Keris, Harpe, Gladius
II, Strix Impact II and others, many still sold. Medium priority; needs
hardware.

### `openinput`

Open firmware for mice, one entry. Small and current. Worth doing if
someone with the hardware turns up.

### Razer

Already ahead of libratbag, which has no Razer driver. Reads, writes and
the unlisted read-only claim are in. Next: write checks on the DeathAdder,
more models, button remapping (2), and battery (class `07`).

### Not planned

| Driver | Why |
|---|---|
| `hidpp10` | HID++ 1.0 Logitech mice (G500, G700, G9x era). A whole second protocol for old hardware. |
| `logitech_g300`, `logitech_g600` | Old, one model each. |
| `roccat`, `roccat-kone-pure`, `roccat-kone-emp` | Old, one model each. |
| `gskill`, `marsgaming`, `etekcity` | One old model each. |
| `sinowealth_nubwo` | One model; revisit after `sinowealth`. |

Their database entries still come in with the sync (1); they're skipped at
probe. If someone wants to contribute one of these, fine; it's just not on
this list.

## 5. Daemon behaviour

Things ratbagd does that aren't properties, so they're easy to miss.

- **Sleeping wireless mice.** A receiver-attached mouse that's asleep or
  out of range fails HID++ requests. A commit then has to fail cleanly and
  resync, and not leave the daemon believing the write landed. Hardware
  test: switch the mouse off mid-session.
- **Receivers.** Several devices on one Unifying, Lightspeed or Bolt
  receiver; pairing and unpairing while the daemon runs. Pairing itself
  (libratbag ships `lur-command`) is a separate question.
- **Refused commits send nothing.** `hidpp20` checks before any write; hold
  every driver to that.
- **A test device.** The ratbagd devel build can load a fake device for Piper
  and CI work. Check `ratbagd.c` for the method before copying it. An
  equivalent would let the D-Bus layer be tested end to end without
  hardware.

## 6. Past parity

Things libratbag doesn't do, worth having once the above is in.

- **Put volatile settings back on reconnect.** Host-mode HID++ mice lose DPI
  and `0x1b04` remaps on a power cycle. The daemon already sees hotplug;
  replaying the last committed state is the missing half.
- **Battery level.** Not in API version 2, so it's an extension Piper won't
  show. Needs its own interface, kept out of the ratbagd-compatible ones.

## Order

1. libratbag database: `hidpp20` `DeviceIndex` and quirks (unblocks 10
   files), a real precedence rule in `find`, skip unknown drivers. The
   import script is done.
2. `0x1b04` remapping for MX-class mice.
3. HID++ profile enable/disable and non-active profile writes.
4. HID++ macros.
5. `steelseries` driver from `aerox`.
6. `sinowealth`, once there's hardware for it.
7. Daemon items (5) alongside, as hardware testing turns them up.
