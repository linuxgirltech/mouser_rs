# Razer: initial support

A plan, not code. Everything here comes from the two captures
(`captures/razer-deathadder-essential/`, `captures/razer-basilisk-v3/`) and
openrazer, read as reference only (GPL-2.0; write from the facts, don't port
the C).

## Where it fits the alpha

The alpha's own bar is the daemon plus Piper driving a C-18 and a Keychron.
Razer isn't on that list, so it shouldn't hold the tag. The scope below is
sized to land beside it: one driver, two mice, the parts both mice already
answered on reads.

| in | out, and why |
|---|---|
| DeathAdder Essential 2021 (`1532:0098`), Basilisk V3 (`1532:0099`) | other Razer mice: no hardware to check them on |
| DPI stages, live DPI kept in step | |
| report rate | |
| LEDs: brightness, off / static / spectrum / breathing | per-LED matrix frames: no D-Bus surface for them |
| one profile | onboard profiles: `05/8a` answers empty on both |
| readback on probe and reload | |
| | buttons: neither capture has a remap command, openrazer has none for these two |
| | scroll mode, acceleration, Smart Reel, tilt: no D-Bus surface |
| unlisted Razer mice, read-only: a second tier, below | writes to them, until more models confirm the layout |
| | wireless, battery (class `07`) |

## What the captures settled

- One transport for both: 90-byte Feature report, no report ID, XOR CRC over
  bytes 2..87, SET then GET on the same node.
- Config node: `has_usage_page(0xFF00) && is_unnumbered()`. Interface 0 on
  the DeathAdder, 3 on the Basilisk. Not the first page: the Basilisk's is
  `0x0C`.
- Transaction id: the Basilisk ignores it on reads and on a live-DPI write
  (`1f ff 3f 00 42` all applied). Send a constant. The DeathAdder is
  untested; check it before relying on that.
- Report index: openrazer's is the USB interface, i.e. which node is open.
  Not a setting.
- DPI stages: `storage, active, count`, then 7 bytes a stage
  (`id, X BE, Y BE, 00 00`). Decodes both mice.
- Stage writes (`04/06`) work on the Basilisk, to RAM (`NOSTORE`) and flash
  (`VARSTORE`), which are separate copies. A stage write sets the live DPI
  to the active stage's; a live-DPI write (`04/05`) leaves the table alone.
  Stage ids on the wire are ignored and read back 1-based.
- LEDs: extended family only (class `0F`); standard `03` is "not supported"
  on both. Logo `04` on both, wheel `01` on the Basilisk. `00`, the whole
  matrix, can't be read.
- Effect ids: `00` none, `01` static, `02` breathing, `03` spectrum.

## Files

| file | what |
|---|---|
| `crates/libmouser/src/driver/razer.rs` | new: the driver |
| `crates/libmouser/src/driver/mod.rs` | `pub mod razer;`, register `RazerDriver` in `with_builtin` |
| `crates/libmouser/tests/unit/razer.rs` | new: unit tests, wired in with `#[path]` like the others |
| `crates/libmouser/tests/hardware.rs` | a Razer section, `#[ignore]`d |
| `devices/razer-deathadder-essential.device` | new |
| `devices/razer-basilisk-v3.device` | new |
| `data/udev/70-mouser-dev.rules` | done: both rules are in |
| `README.md` | a row in the driver table |
| `docs/driver-notes.md` | a short Razer section, or point at the captures |

## The per-model data

Both mice share every byte of the transport, so what differs is what they
have. That's data, so it goes in `[Driver/razer]`, read with
`DeviceEntry::get` / `get_u32`:

```ini
# devices/razer-basilisk-v3.device
[Device]
Name=Razer Basilisk V3
DeviceMatch=usb:1532:0099
DeviceType=mouse
Driver=razer

[Driver/razer]
# id:name, in the order they're exposed
Leds=04:logo;01:wheel
ColorDepth=rgb
DpiMax=26000
Stages=5
```

```ini
# devices/razer-deathadder-essential.device
[Driver/razer]
Leds=04:logo
# The logo is a green LED, but Monochrome's only valid colour is black
# (max_channel 0), which would write it off. rgb until a colour write
# shows what it does.
ColorDepth=rgb
DpiMax=6400
Stages=5
```

`DpiMax` from the spec sheets (6400, 26000); `DpiMin` 100 and the step are
the driver's. `Stages=5` is Synapse's ceiling; the DeathAdder has only ever
shown one, so confirm it takes five.

If a mouse turns up that does check the transaction id, add `TransactionId=`
then. Not before.

## Mapping onto `Device`

| Razer | `Device` |
|---|---|
| one profile | `profiles[0]`, active |
| stage table, padded to `Stages` | `Resolution` each; stages past `count` are `is_disabled`; `caps.disable` true |
| `active` byte | `is_active` on that resolution; `is_default` on the same |
| `00/85` byte | `report_rate`; `report_rates` `[125, 500, 1000]` |
| `0F/84` per LED | `Led.brightness` (0-255 both sides, no scaling) |
| `0F/82` per LED | `Led.mode` and `Led.color` |
| no buttons | `profile.buttons` empty (check Piper copes, see below) |

| `LedMode` | effect | args after `storage, led, effect` |
|---|---|---|
| `Off` | `00` none | |
| `On` | `01` static | `00 00 01 r g b` |
| `Breathing` | `02` breathing, one colour | `01 00 01 r g b` |
| `Cycle` | `03` spectrum | |

`effect_duration` has nowhere to go: no speed byte in these effects. Leave it
0 and don't advertise it.

## Commit order

1. Report rate, if the profile is dirty.
2. Stage table (`04/06`), if any resolution is dirty or the active one
   moved. That also sets the live DPI to the active stage's, so there's no
   separate `04/05`.
3. Per dirty LED: effect, then brightness.

All `VARSTORE`: commit means it survives a replug, as on the other drivers.
On any error, return it; the daemon resyncs and calls `reload`, which
re-reads everything, so a half-applied commit shows as it is.

## Tests

**Unit** (`tests/unit/razer.rs`), golden bytes from the captures:

- `crc` and `Report::to_bytes` against every request the probe sent
- `Report::parse`: good CRC, bad CRC, `data_size` over 80
- `decode_stages` on both captures: one stage at 1700; five, fifth active
- `decode_effect`: the DeathAdder's static green, the Basilisk's spectrum
- `poll_byte` / `poll_hz` both ways, 250 refused (see open questions)
- `set_effect` per `LedMode`, `set_stages` round-tripping `decode_stages`
- `Model::from_entry`: both `.device` files, each key missing, bad LED list
- `read_device` against a fake `Exchange` scripted from each capture:
  resolutions, active stage, LEDs, rate
- `commit_requests`: nothing dirty gives nothing; each kind of change gives
  exactly its requests, in order; a DPI change is one `04/06`, never `04/05`
- status mapping: busy then ok retries, failure / not supported become errors,
  a mismatched echo is an error

**Hardware** (`#[ignore]`d), split by what they touch:

- reads: config node found by descriptor on each mouse; probe gives the
  device the `.device` file describes
- RAM writes, restored: stage table (`NOSTORE`), like
  `razer_stage_write_test.py`; flash is a separate copy, so these leave it be
- flash writes, restored: stage table, report rate, LED effect and brightness;
  read back, then put back, with a guard armed before the write like the
  G903 sector tests

## Second tier: unlisted Razer mice, read-only

The transport is the same across the line, so a Razer mouse with no
`.device` file can still say what it's set to. Claiming it gets it into
Piper showing DPI stages and report rate; without this it isn't there at
all. LEDs stay out: which ids exist is the one thing the mouse can't say.

### The claim

`claims_unlisted` may only read, and a wrong guess must not write anything.
A Razer read is still a SET_FEATURE carrying a get, so gate hard before
sending one:

1. vendor `1532`, from `hidraw.info()`. Nothing else ever gets a Razer
   request.
2. `has_usage_page(0xFF00) && is_unnumbered()`, and the Feature is 90
   bytes. The same check probe uses.
3. It's a mouse. Razer keyboards, headsets and docks use this protocol too.
   Two signals, both:
   - one of the USB device's interfaces is a boot mouse
     (`bInterfaceProtocol` 2), from sysfs next to the node: iface 0 on both
     mice we have;
   - `04/86` answers ok. A keyboard should answer "not supported", but no
     Razer keyboard has been tried; that's a guess.
4. Name from the HID name, with the doubled vendor dropped: "Razer Razer
   DeathAdder Essential" to "Razer DeathAdder Essential".

The driver id sorts after `hidpp20`, and `hidpp20` only claims nodes with
report `0x10`, which neither Razer node has, so they don't compete.

### What it exposes

| | unlisted | with a `.device` file |
|---|---|---|
| resolutions | the stages the mouse reports, no padding | padded to `Stages` |
| `dpis` | each stage's own value only | `DpiMin..=DpiMax` |
| report rate | the current one, if the byte is known | `[125, 500, 1000]` |
| LEDs | none | from `Leds` |
| commit | refused | writes |

`dpis` holding only the current value is deliberate: without `DpiMax` any
wider list is invented, and nothing should be choosable that can't be
written anyway.

### Why read-only, and the catch

Two mice share the stage layout. That's not enough to write to a third
nobody has seen. So the unlisted backend's `commit` returns
`Error::Unsupported`, and the daemon resyncs.

The catch: the D-Bus API has no way to say a device is read-only, and
ratbagd's doesn't either. Piper will let someone change a value and then
watch it snap back. Acceptable for a first tier; better needs API thought.

Once a few more models have been plugged in and agree, lift it for stages
and report rate first: they're the same command on every mouse so far.
LEDs never, without a `.device` file.

### Tests

- unit: `unlisted_name`; `has_boot_mouse_interface` against a small sysfs
  tree built in a temp dir (std only); `answers_like_a_mouse` with a fake
  that says ok and one that says not supported; `claim`'s gates 1 and 2
  refusing before any request (a fake that fails on first use proves it)
- unit: an unlisted `Device` has no LEDs, unpadded stages, and `commit`
  refuses without sending anything
- hardware: each Razer node through `empty_db_context`, like
  `an_unlisted_g502_is_probed_under_its_own_name`: named from the HID name,
  driver `razer`, stages as read, commit refused
- hardware, negative: a non-Razer node with a vendor page (the C-18's
  interface 2) is never sent a Razer request

### Open for this tier

| question | how |
|---|---|
| Does a Razer keyboard answer `04/86` "not supported"? | needs one; until then the boot-mouse check carries it |
| Is the doubled "Razer Razer" universal? | it is on both; the function leaves other names alone |
| A read-only flag in the API? | design question for mouserd, not this driver |

## Open questions, settled on hardware

| question | how | blocks |
|---|---|---|
| ~~Does `04/06` take a new table, and does the active stage move the live DPI?~~ | Yes to both, on the Basilisk: `captures/razer-basilisk-v3/2026-12-18-stage-write.txt` | — |
| Does the DeathAdder take stage writes the same way? | `razer_stage_write_test.py` on it | DPI writes on it |
| Does the DeathAdder take five stages? | write two, read back | `Stages=5` on it |
| Does the DeathAdder check the transaction id? | `razer_tid_write_test.py` on it | the constant |
| 250 Hz: byte `04`? | openrazer maps only 1000/500/125; write `04`, read back | `report_rates` |
| Does `00/05` persist? It has no storage byte | set, replug, read | commit semantics |
| Does the DeathAdder's logo show other colours? | static red, look | `ColorDepth` |
| `00 28` in the DeathAdder's effect read | breathing write, read back | `decode_effect` |
| Does Piper handle a device with no buttons? | run it against a fake device | `buttons` empty vs. placeholders |

## Order of work

1. Wire: `Report`, `crc`, `Status`, the command builders, decoders. Unit
   tests from the captures. No hardware.
2. `Model` and the two `.device` files.
3. `Exchange`, `Razer`, `read_device`, `RazerDriver::probe`, `reload`.
   Registered: probe-only is useful on its own, since Piper can show what
   the mouse is set to.
4. Hardware: settle the remaining write questions (report rate, LEDs, the
   DeathAdder's stages) with throwaway scripts first, like the stage test.
5. `commit_requests` and `RazerBackend::commit`, then the restoring hardware
   tests.
6. README row, driver notes.
7. Second tier: `claim`, `Model::unlisted`, the read-only backend. Needs
   only steps 1-3; it can go in before 5 if writes take longer.

Steps 1-3 are about the size of the Aerox driver and need nothing new from
the mice. Step 4 was mostly the stage write, and the Basilisk takes it; what's
left there is smaller.
