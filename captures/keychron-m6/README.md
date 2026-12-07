# Keychron M6 captures

WebHID traffic between Keychron's web configurator and a wired M6
(`3434:d03f`, firmware 1.0.7, full-speed USB, 1000 Hz), logged with
`../tools/webhid_hook.js`. Line format is in `../tools/README.md`. Only bytes
were recorded, never Keychron's code.

| file | notes |
|---|---|
| `2026-12-07-session1-labelled.txt` | connect, button remaps, active DPI, 125 Hz, lift-off, each sensor toggle, factory reset |
| `2026-12-07-session1-tap.log` | `hidraw_tap.py` on the config node for the whole session. Empty: no input report reached it. |

Not covered yet: DPI values and stage count, polling 500 Hz, profiles, macros,
the mouse's own DPI button.

## Transport: feature reports, not the 8K's output/input pairs

Config node: usage page `0x8C`, one per mouse. The page writes a command with
SET_FEATURE, then reads the answer with GET_FEATURE on the same report.

| report | size | carries |
|---|---|---|
| `0x51` | 20 | `04 06 07 36 40 41 42 43 0b` |
| `0x52` | 64 | `52 61 62` (buttons) |
| `0x53` | 1000 | unused this session |
| `0xB1` in / `0xB2` out, `0x54` in | 32 / 32 / 20 | unused; the tap saw nothing |

GET_FEATURE answers within ~1 ms with `[opcode, ..]`. A setter's answer is the
report ID alone, zero payload, so there's no status to check: the configurator
re-reads after every write (base info after `40 41 42 43`, the button after
`52`). That's the only confirmation this dialect offers. Seen through WebHID;
confirm the length with HIDIOCGFEATURE.

## Next to the 8K

Same: opcodes `40 41 42 52 61 62`, the base info layout (bytes 0–16), the
descriptor layout, `62 <index> 00 <kind> <data>`.

| | M5 8K | M6 |
|---|---|---|
| descriptor | `02` | `06` |
| base info | `06`, long | `07`, `0x51` |
| `.. 09 03` | `0b 02` -> `0b 00 09 03` | `36` -> `36 09 03` |
| `04` | `06 "1.0.4" .. 0c "Keychron M5.."` | `06 "0.1.7"`, no name |
| descriptor protocol | 4 | 1 |
| set ack | `e4 <status> <op>` on B6 | empty GET_FEATURE |
| polling tail | `00 01 02 03 04 05 06` | `00 01 02` |
| `0x42` after toggles | `00 01 00 <x>` | `00 02` |

The descriptor says 1.0.7 (as `bcdDevice` does); `04` says "0.1.7". Unknown which
component that string names.

## Decoded

Descriptor `06 01 00 34 34 3f d0 07 01 00 64 01`: protocol 1, `3434:d03f`,
fw 1.0.7 by the 8K's rule. `00 64 01` after it not decoded (`0x64` = 100).

Base info `07 00 22 22 02 78 05 08 07 60 09 80 0c 88 13 75 05 08 00 00`:

- `[2] [3]` polling: high nibble rate index (`2` = 1000, `0` = 125), low
  nibble the active DPI index in every read (`22 02`, `20 00`, `21 01`,
  `00 00`). The 8K hypothesis holds here too.
- `[15]` same bits as the 8K: lift-off, ripple, angle snap, motion sync, each
  confirmed by a toggle (`75` -> `76` `71` `7d` `65`). Bits 5–6 (`0x60`) were
  always set; factory reset cleared bit 6 (`75` -> `35`). Not decoded.
- `[16]` 5 stages. `[17]` `08`, not decoded.

Setters, all on `0x51`:

```text
40 <a> <a> <a> <5 x u16 LE> <count>   active DPI a; the three bytes were always equal
41 <wired> <wireless> 00 01 02        125 Hz = 41 00 00 00 01 02
42 <lift-off> <ripple> <angle> <sync> 00 02
43 08                                 factory reset; then `0b aa`, ~460 ms answer, page waits 3 s
```

Toggles take `01` on, `02` off. Before any toggle was touched the page sent
ripple `04` and motion sync `10`, and both stayed on. Those are their bit
values in `[15]`, so the page seems to send `[15] & bit` as its "on". Send
`01`/`02`.

After reset: DPI 400 800 1600 3200 5000, active 2, 1000 Hz, `[15]` `35`.

## Buttons

| index | M6 button (from labels) |
|---|---|
| `01` | middle |
| `03` | front side (on the M5 8K, `03` is the back one) |
| `04` | back side |
| `0a` `0b` | side scroll up / down (factory: volume up / down) |
| `0d` `0e` | wheel down / up |

Kinds:

| kind | data | example |
|---|---|---|
| 2 | `<modifier> <keycode>` | `00 3a` F1, `00 48` Pause |
| 3 | consumer usage | `e9` volume up, `ea` volume down |
| 5 | DPI action | `02` next, `03` previous |
| 8 | `<page> <usage>` | `0c 6f` brightness up, `0c 70` down |

Kinds 3 and 5 also explain the 8K's unlabelled `ea` and `01`/`02`.

`0x61` reads as a kind per button: `[1 + i]` for `00`–`04`, `[37 + (i - 0x0a)]`
for `0a`–`0e`. After the remaps: `[2]=02 [4]=02 [5]=03`, `[37..41] = 05 05 00 08
08`; at connect, `[37] [38] = 03 03` (the factory volume keys). The gap isn't
explained.
