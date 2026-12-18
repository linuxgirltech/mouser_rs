# Razer DeathAdder Essential captures

Wired DeathAdder Essential, the 2021 one (`1532:0098`, bcdDevice 2.00).
openrazer calls it `DEATHADDER_ESSENTIAL_2021`; the original Essential is
`0x006E`, a different mouse. Probed with `../tools/razer_probe.py` on
interface 0. Reads only: every command had bit 7 set, nothing was stored.

| file | notes |
|---|---|
| `2026-12-17-probe.txt` | one pass of every query in the tool. Serial masked. |

Not covered yet: any write, button mapping, what the logo does with a colour
other than green.

## Interfaces

| iface | contents |
|---|---|
| 0 | boot mouse, then page `0xFF00` usage 2: one 90-byte Feature, no report ID. Config. |
| 1 | keyboard (1), consumer (2), system (3), vendor (4, 5) |
| 2 | keyboard, no report IDs |

Config node: `has_usage_page(0xFF00) && is_unnumbered()` on the descriptor.
Descriptor tail: `06 00 ff 09 02 15 00 25 00 75 08 95 5a b1 01`.

## Transport

Razer's standard protocol, as openrazer has it (GPL-2.0: reference only,
don't port the C). One 90-byte report each way:

```text
0      status         00 sent; 01 busy, 02 ok, 03 failed, 04 timeout, 05 not supported
1      transaction id
2..3   remaining packets, BE
4      protocol type  00
5      data size
6      command class
7      command id     bit 7 set = read
8..87  arguments
88     crc            XOR of bytes 2..87
89     reserved
```

SET_FEATURE the request with a leading `00` report ID (91 bytes through
hidraw), then GET_FEATURE the answer on the same node. It was never busy
here: every answer was ready on the first GET. Every answer echoed the class
and command it was asked, with a good CRC.

## What answered

| query | class/cmd | tid | answer | reads as |
|---|---|---|---|---|
| firmware | `00/81` | `ff` | `01 00` | 1.0 |
| serial | `00/82` | `ff` | 15 ASCII chars | works; masked |
| device mode | `00/84` | `ff` | `00 00` | normal, not driver mode |
| poll rate | `00/85` | `ff` | `01` | 1000 Hz |
| DPI, live | `04/85` arg `00` | `ff` | `00 06a4 06a4` | 1700 x 1700 |
| DPI, stored | `04/85` arg `01` | `ff` | `01 06a4 06a4` | same |
| DPI stages | `04/86` arg `01` | `ff` | `01 01 01 01 06a4 06a4` | stored, active 1, count 1, stage 1 = 1700 x 1700 |
| logo brightness | `0F/84` `01 04` | `3f` | `01 04 ff` | LED `04`, full |
| logo effect | `0F/82` `01 04` | `3f` | `00 04 01 00 28 01 00 ff 00` | static, green |
| logo brightness, standard | `03/83` `01 04` | `ff` | not supported | LEDs are the extended family only |
| profile count | `05/8a` | `ff` | ok, empty | no onboard profiles to expose |

Poll rate byte, per openrazer: `01` 1000, `02` 500, `08` 125.

openrazer has no DPI stages for this PID, but `04/86` answers. Stage writes
(`04/06`) untested. Bytes `00 28` in the effect answer not decoded.

## Per-model settings

What a `[Driver/razer]` section would carry:

- LED family extended (`0F`), one LED, id `04`

The ids openrazer uses here are `ff` for classes `00` and `04`, `3f` for
`0F`. Whether this one checks them is untested; the Basilisk V3 doesn't, on
reads (`../razer-basilisk-v3/`). Report index 0 is just interface 0, the node
we open, so it's no setting either.

Access needs data/udev/70-mouser-dev.rules (interface 0 only).
