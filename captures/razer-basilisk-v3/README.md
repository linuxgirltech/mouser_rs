# Razer Basilisk V3 captures

Wired Basilisk V3 (`1532:0099`). Probed with `../tools/razer_probe.py` on
interface 3. Reads only. Same transport as the DeathAdder Essential; see
`../razer-deathadder-essential/README.md` for the report layout.

| file | notes |
|---|---|
| `2026-12-18-probe.txt` | two passes: each row's own transaction id, then `--tid 1f`. Serial masked. |
| `2026-12-18-tid-write.txt` | `../tools/razer_tid_write_test.py`: live DPI written under five transaction ids, then restored. |
| `2026-12-18-stage-write.txt` | `../tools/razer_stage_write_test.py`: stage table written to RAM four ways and to flash once, then restored. |

Not covered yet: LED, report-rate and wheel writes, tilt settings, the
matrix's per-LED layout.

## Interfaces

| iface | contents |
|---|---|
| 0 | boot mouse. No config report, unlike the DeathAdder |
| 1 | keyboard (1), consumer (2), system (3), vendor (4, 5) |
| 2 | keyboard, no report IDs |
| 3 | consumer collection holding only page `0xFF00` usage 2: the 90-byte Feature. Config. |

`has_usage_page(0xFF00) && is_unnumbered()` picks iface 3 here and iface 0 on
the DeathAdder. Don't test the first page: here it's `0x0C`.

openrazer's `index = 0x03` for this mouse is the USB interface its control
transfers go to. Through hidraw that's just which node is open, so it's no
setting for us.

## Transaction id: not checked

Reads: both passes answered byte for byte the same, `ff`/`3f` and `1f`
alike, and every reply echoed the id it was sent.

Writes: live DPI (`04/05`, NOSTORE) under `1f`, `ff`, `3f`, `00` and `42`.
Every one answered ok, echoed its id, and read back as written. `00` too,
which openrazer won't send. One command only; others could still differ.
openrazer uses `1f` for this mouse, `ff` for DPI stages.

The live DPI is separate from the stage table: at 1000 live, `04/86` still
said stage 5, 6400. Writing the stage table does move the live DPI, so
that's the one to write; see below.

## What answered

| query | class/cmd | answer | reads as |
|---|---|---|---|
| firmware | `00/81` | `01 02` | 1.2 |
| serial | `00/82` | 15 ASCII chars | masked |
| device mode | `00/84` | `00 00` | normal |
| poll rate | `00/85` | `01` | 1000 Hz |
| DPI, live and stored | `04/85` | `1900 1900` | 6400 x 6400 |
| DPI stages | `04/86` `01` | see below | 5 stages, 5th active |
| logo brightness | `0F/84` `01 04` | `01 04 b2` | 178 of 255 |
| logo effect | `0F/82` `01 04` | `00 04 03 ..` | spectrum |
| wheel brightness | `0F/84` `01 01` | `01 01 b2` | 178 |
| wheel effect | `0F/82` `01 01` | `00 01 03 ..` | spectrum |
| matrix brightness | `0F/84` `01 00` | failure (`03`) | LED 00 can't be read |
| matrix effect | `0F/82` `01 00` | `00 04 03 ..` | answers for LED **04** |
| logo brightness, standard | `03/83` | not supported | extended family only |
| profile count | `05/8a` | ok, empty | nothing to expose |
| scroll mode | `02/94` `01` | `01 01` | free spin (`00` tactile) |
| scroll acceleration | `02/96` `01` | `01 00` | off |
| Smart Reel | `02/97` `01` | `01 00` | off |

LED 00 is openrazer's whole-matrix id, and it only ever writes to it. Reading
it fails for brightness, and the effect read answers as the logo. Treat 00 as
write-only; read logo and wheel one by one.

Effect ids (openrazer's extended family): `00` none, `01` static, `02`
breathing, `03` spectrum, `04` wave, `05` reactive, `08` custom frame, `0a`
wheel.

## DPI stages

```text
01 05 05  01 0190 0190 0000  02 0320 0320 0000  03 0640 0640 0000  04 0c80 0c80 0000  05 1900 1900 0000
```

Storage, active stage, count, then 7 bytes a stage: id, X BE, Y BE, two zero
bytes. 400, 800, 1600, 3200, 6400; stage 5 active, matching the live DPI.
The DeathAdder's `01 01 01 01 06a4 06a4 0000` is the same layout with one
stage, so this decodes both.

## Stage table writes (`04/06`)

Same layout as the read, storage byte first. All five writes answered ok.

- RAM and flash are separate copies. A `NOSTORE` write changed `04/86 00`
  and left `04/86 01` alone; a `VARSTORE` write changed both.
- A stage write sets the live DPI to the active stage's. Active 5 to 4 took
  the sensor from 6400 to 3200; the next write, active 5 again, put it back.
  The other way round doesn't hold (see the transaction-id write above), so
  writing the table is enough and `04/05` isn't needed after it.
- Stage ids are ignored: written 0-4 as openrazer does, read back 1-5.
  Write 1-5 so a read-back compares equal.
- Changing an inactive stage left the live DPI alone.

Access needs data/udev/70-mouser-dev.rules (interface 3 only).
