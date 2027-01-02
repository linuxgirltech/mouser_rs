# Driver notes

How these drivers work, how to see what a device is actually doing, and the
protocol behaviour that isn't obvious from the wire format. The code's module
docs have the byte layouts; this is the map around them.

## What kind of driver this is

This is a **userspace driver** over `hidraw`. The kernel's `hid-generic`
already owns your mouse and turns it into an evdev input device; you are not
replacing that. You open the raw HID character device alongside it and speak
the vendor's configuration protocol over feature/output reports.

That distinction matters if your goal is kernel work:

| | this exercise | kernel HID driver |
|---|---|---|
| Lives in | userspace, `/dev/hidraw*` | `drivers/hid/`, a module |
| Language | Rust | C (Rust-for-Linux does not cover HID yet) |
| Debug loop | run the binary | rebuild, reload module, maybe reboot |
| Gets wrong | an error value | an oops |

The protocol knowledge transfers completely; the kernel API does not. If you
want the kernel side afterwards, `drivers/hid/hid-logitech-hidpp.c` is the
same protocol as a real in-tree driver and the natural next read — the kernel
already implements HID++ for input-side features (battery, high-res scroll),
which is a useful cross-check when your userspace version disagrees with it.

## Logitech hardware

| Device | IDs | Why it is interesting |
|---|---|---|
| G502 HERO | `usb:046d:c08b` | **Start here.** Wired USB, `device_index` `0xff`, always present, no pairing. Onboard profiles and RGB. |
| MX Vertical | `usb:046d:c08a` wired, `usb:046d:407b` Unifying, `bluetooth:046d:b020` | Same device, three identities. Best illustration of why `Model` exists. |
| MX Master 2S / 3 | `usb:046d:4069` / `4082`, plus BT | Unifying wireless PIDs — exercises receiver device indices. |
| MX Master (orig) | six IDs across USB and BT | Several hardware revisions behind one name. |
| MX Master 3S | `bluetooth:046d:b034` | Over Bolt it shares the receiver's node and reports `usb:046d:b034`; `find` matches it through the any-bus fallback. |

The G502 is the only one that is always wired, so it is the only one where a
failed write cannot be blamed on the radio. Get it working first.

### Two hidraw nodes per device

Your G502 shows up as both `hidraw0` and `hidraw1` with identical
`HID_ID`. One node is the mouse/consumer collection, the other the vendor
collection that carries HID++. **Picking the right one is part of the job.**

The report descriptor tells you which: the HID++ node declares vendor-defined
usage page `0xFF00`–`0xFFFF` and reports `0x10` and `0x11` at the right
sizes. Read it from
`/sys/class/hidraw/hidrawN/device/report_descriptor` (binary) and parse, or
be pragmatic and probe both — write a root-feature query to each and keep the
one that answers. libratbag does roughly the latter.

### Unifying receivers and wireless PIDs

`usb:046d:4069` is not a USB device ID any `lsusb` will show you. When a
device is paired to a Unifying receiver, `hid-logitech-dj` enumerates the
receiver and creates a **child HID device per paired device**, with the
product ID set to the device's *wireless PID*. So the hidraw node you open is
the DJ child, not the receiver, and matching on `046d:4069` works.

Consequences for your driver:

- `device_index` is `0xff` only for wired. Through a receiver it is `0x01`–
  `0x06`, and a write to the wrong index silently configures a different mouse.
- A sleeping wireless device does not answer. Your `request()` needs a
  timeout, and "no reply" must be a distinguishable error from "error reply",
  because the correct response is to retry later rather than to give up.
- Bolt is different: `hid-logitech-dj` doesn't claim it on 7.3, so there's
  no child node. HID++ goes to the receiver's own interface with the device
  index set to the slot, and the receiver lists its pairings in a register
  (`receiver.rs`). Its wireless PID is the Bluetooth PID, so a
  `bluetooth:046d:<pid>` entry matches.

## Seeing what the device does

Driver work is mostly observation. Four tools, cheapest first.

**1. What the kernel already knows.**

```bash
grep -r . /sys/class/hidraw/hidraw0/device/uevent
```

**2. The report descriptor** — the authoritative statement of what reports a
device accepts. `usbhid-dump` is installed:

```bash
sudo usbhid-dump -d 046d:c08b
```

Add `-e stream` to watch live reports instead of dumping descriptors.

**3. `hid-recorder`** (from `hid-tools`) is the better tool:
`sudo hid-recorder /dev/hidraw0` decodes the descriptor into readable
field names and timestamps every report, which beats reading hex.

**4. The reference implementation, as an oracle.** You have `ratbagctl` at
`/usr/local/bin/ratbagctl`. This is the single most valuable debugging asset
you have — a working implementation of the exact thing you are building:

```bash
sudo ratbagctl list
sudo ratbagctl "<device>" info
```

When your driver reports 6 buttons and ratbagd reports 11, ratbagd is right
and you have the wrong feature or the wrong offset. Compare against it
constantly. Do not run both daemons at once against the same device, though —
two writers on one hidraw node will interleave reports and confuse both.

Reading libratbag's `src/hidpp20.c` and `src/driver-hidpp20.c` is fair game
and much faster than rediscovering the protocol. The point of the exercise is
that you understand what you write, not that you never look at prior art.

## HID++ 2.0, the parts that bite

The framing is in the module docs. The things that are not obvious from the
wire format:

**Features are addressed by index, not ID, and indices differ per device.**
You cannot hardcode them. Query the root feature (always index `0x00`,
function `0x00`) with the feature ID in the params; it returns the index, or
`0` meaning unsupported. Cache the mapping at probe.

**Software ID must be non-zero.** The low nibble of byte 3 identifies your
traffic. Zero marks device-originated notifications — which arrive
unsolicited, interleaved with your replies, whenever the user moves the mouse.
Your read loop must skip anything that is not the reply you are waiting for,
with a bound so a device generating notifications faster than you drain them
cannot hang you.

**Error replies are HTTP-200-shaped.** A reply with `feature_index` `0x8f`
(HID++ 1.0) or `0xff` (2.0) is an error, not a result, and the read succeeds
normally. Check before you parse.

**Short vs long is not interchangeable.** Some functions demand a specific
report size and reject the other with an error. When in doubt, long.

**`0x8100 OnboardProfiles` is the keystone feature.** It decides whether the
device has real stored profiles or whether you synthesize a single one. Get
it before `AdjustableDpi` — the dpi you read means something different in
onboard mode versus host mode, and the G502 can be in either.

Suggested order: root → `0x0001 IFeatureSet` (enumerate what exists, log it
all) → `0x0003` firmware → `0x8100` profiles → `0x2201` dpi → `0x8060` rate →
`0x8070` LEDs. Log the whole feature table on your first run; it tells you
what the device can do before you commit to a model.

## Things worth getting right early

**Write access.** hidraw nodes are `crw------- root`. For development use
`data/udev/70-pipsqueak-dev.rules`, which opens each test device's config
interface where it can (receivers whole) and is marked dev-only — read the warning in it, because write
access to a hidraw node is the ability to send arbitrary HID reports to that
device. The installed daemon runs as root and needs no rule.

**Commit is asynchronous and slow.** The API promises `Commit()` always
succeeds and that failures arrive later as `Resync`. Writing profiles to a
G502 is many round trips. Do not hold a lock across it. Piper doesn't seem to
act on `Resync`, so a failed commit can look like it worked there.

**A bricked profile is recoverable, a bricked device is not.** Writing
garbage to a profile sector is fine — Logitech G HUB or `ratbagctl` will
rewrite it. Writing to firmware-update or flash features is not. Stay out of
anything whose name mentions DFU.

**Test the parser without hardware.** `db.rs` and the HID++ `Message`
framing are pure functions over bytes and deserve unit tests; the ioctl layer
and the driver need a device. That split is why they are separate modules.

## Razer

No libratbag driver to compare against. Written from the captures in
`captures/razer-*/` and openrazer, read as reference only (GPL-2.0: facts,
not code). The byte layout is in `driver/razer.rs`.

### Transport

- One 90-byte Feature report each way, no report ID, XOR CRC over bytes
  2..87. SET_FEATURE the request, GET_FEATURE the answer on the same node.
- Config node: page `0xFF00`, unnumbered, a 90-byte Feature. Interface 0 on
  the DeathAdder and the Pro Click (wired and receiver), 3 on the Basilisk,
  whose first page is `0x0C`, so don't test the first page.
- Transaction id: wired mice ignore it; the Pro Click receiver refuses one
  with bit 7 set. The driver sends `0x1f`.
- openrazer's "report index" is the USB interface, i.e. which node is open.
  Not a setting.
- Through the receiver, every read is busy 3-5 times first (about 8 ms), and
  about one busy answer in 22 already carries the final answer's CRC. Check
  the status before the CRC.

### What the mice do

- DPI stages: `storage, active, count`, then 7 bytes a stage
  (`id, X BE, Y BE, 00 00`). Stage ids on the wire are ignored and read back
  1-based.
- A stage write (`04/06`) also moves the live DPI to the active stage's; a
  live-DPI write (`04/05`) leaves the table alone. So the driver writes stages
  only. RAM (`NOSTORE`) and flash (`VARSTORE`) are separate copies; a flash
  write updates RAM and the live DPI too, and a shorter table is stored as
  written.
- Report rate (`00/05`): `01` 1000 Hz, `02` 500, `04` 250, `08` 125. No
  storage byte; whether it survives a replug is untested.
- LEDs: the extended family only (class `0F`); standard `03` answers "not
  supported". Logo `04` on the DeathAdder and Basilisk, wheel `01` on the
  Basilisk, underglow `0a` on the Pro Click. LED `00`, the whole matrix:
  brightness can't be read, and its effect read only answers for the one LED
  on one-LED mice.
- Effects: `00` none, `01` static, `02` breathing, `03` spectrum. Static and
  breathing take `00 00 01 r g b` and `01 00 01 r g b`. A spectrum write
  zeroes the factory's trailing bytes and still cycles. Checked by eye on the
  Pro Click, wired and receiver: every colour, mode and brightness as written.
- Onboard profiles: `05/8a` answers empty on the DeathAdder and Basilisk, so
  one profile.
- Buttons: no remap command in any capture, and openrazer has none for these
  mice. Not exposed.

### Per-model data

What differs between models goes in `[Driver/razer]`:

```ini
[Driver/razer]
# id:name, in the order they're exposed
Leds=04:logo;01:wheel
ColorDepth=rgb
DpiMax=26000
Stages=5
```

`DpiMax` comes from the spec sheet; `DpiMin` 100 and the step of 100 are the
driver's. `Stages=5` is Synapse's ceiling. The DeathAdder's logo is green, but
`monochrome` allows only black, which would turn it off, so it's `rgb` until a
colour write shows what it does.

### Unlisted Razer mice

The transport is the same across the line, so a Razer mouse with no `.device`
file can still say what it's set to. `claim` gates hard before sending
anything, since a Razer read is still a SET_FEATURE:

1. vendor `1532`;
2. the config node check above;
3. a boot-mouse interface on the USB device (from sysfs), and `04/86`
   answering ok. Razer keyboards and docks speak this protocol too; a keyboard
   should answer "not supported", but none has been tried.

The name comes from the HID name with a doubled vendor dropped: the Pro Click
receiver says "Razer Razer ..."; the wired Pro Click has no USB manufacturer
string, so its name isn't doubled.

| | unlisted | with a `.device` file |
|---|---|---|
| resolutions | the stages the mouse reports, no padding | padded to `Stages` |
| `dpis` | each stage's own value only | `100..=DpiMax` |
| report rate | the current one | 125, 250, 500, 1000 |
| LEDs | none: which ids exist is the one thing the mouse can't say | from `Leds` |
| commit | refused | writes |

Two mice sharing a stage layout isn't enough to write to a third nobody has
seen, so commits are refused. The D-Bus API can't say a device is read-only,
so Piper lets the value change and then it snaps back.

### Open

| question | how |
|---|---|
| Does the DeathAdder take stage and LED writes, and five stages? | the write-and-restore scripts in `captures/tools/` |
| Does `00/05` survive a replug? | set, replug, read |
| Does a Razer keyboard answer `04/86` "not supported"? | needs one |
| A read-only flag in the API? | design question for pipsqueakd |

## Reading list

- `/usr/share/doc/libratbag/html/_sources/dbus.rst.txt` — the API you are implementing, installed locally
- <https://lekensteyn.nl/files/logitech/> — the HID++ reverse-engineering notes everyone works from
- `Documentation/hid/hidraw.rst` in the kernel tree — the ioctl contract
- `drivers/hid/hid-logitech-hidpp.c` — the same protocol, in-tree, in C
- libratbag's `src/driver-hidpp20.c` — the reference answer
