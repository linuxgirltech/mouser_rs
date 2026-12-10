# Keychron Ultra-Link 8K captures

The M5 8K's 2.4G dongle, `3434:d028`, firmware 1.0.6, with the M5 8K (fw
1.0.4) paired and switched to 2.4G. Line format is in `../tools/README.md`.

| file | notes |
|---|---|
| `2026-12-09-session0-script-queries.txt` | not the configurator: a script on the config node sent the read-only queries probe sends (`02 04 06 61 0b 62`). Nothing was written. |

## Nodes

Five hidraw nodes share bus/vid/pid, like the wired mouse, but not the same
five:

| iface | page | reports | |
|---|---|---|---|
| 0 | `0x01` | 1 | mouse |
| 1 | `0x01` `0x07` `0x08` `0x0c` | 7, `0x0c`, `0x11` | keyboard + consumer, plus an NKRO bitmap at `0x11` |
| 2 | `0xff60` usage `0x61` | none, 32 bytes each way | VIA/QMK raw HID layout. Not touched. |
| 3 | `0x8c` | `0xb1` in / `0xb2` out, 32 bytes | same as the wired mouse's "2.4G bridge" node |
| 4 | `0xffc1` | `0xb3..0xb6` | config channel, byte-identical descriptor to the wired one |

The wired mouse's `0xff0b`/`0xff02` node isn't here; the `0xff60` one is.

## Same protocol, relayed

The config node takes the same 8K commands. Some are answered by the dongle,
some by the mouse:

| query | reply | from | time |
|---|---|---|---|
| `02` descriptor | `02 04 00 34 34 28 d0 06 01 11 03` | dongle: pid `d028`, fw 1.0.6 | 0.2 ms |
| `04` version | `06 "0.1.6"` .. `13 "Keychron Ultra-Link"` `05 "1.0.4"` | dongle, plus a trailing string | 0.2 ms |
| `06` base info | same layout and values as wired, except `[19]` | mouse | 2-3 ms, 100-200 ms on the first query after idle |
| `61`, `0b 02`, `62 xx` | same as wired | mouse | ~2 ms |

So the descriptor names the dongle, not the mouse. Nothing seen so far names
the mouse except the trailing `05 "1.0.4"` in `04`, which matches the M5's
firmware. Unconfirmed.

The first relayed query after a pause took 207 ms and 110 ms, then 2 ms. The
mouse's radio sleeping, probably. `REQUEST_TIMEOUT` is 500 ms; that's enough
for these, but no setter has been timed over the air yet.

## Base info `[19]`

| when | link | `[19]` |
|---|---|---|
| 2026-11-29 | wired | `e3` |
| 2026-12-05 | wired | `e4` |
| 2026-12-09 | 2.4G | `64` |

`0x64` is 100. Reads as bit 7 = on external power, bits 0..6 = battery percent
(wired: charging at 99, then 100). The `64` in the DPI button's `e2`
notification fits too. Hypothesis until the cable goes in while on 2.4G.

## Firmware strings

The configurator shows the dongle as 1.0.6, so the descriptor's firmware bytes
are what it displays, and the 8K rule holds here too. The first string in `04`
says "0.1.6" instead. The M6 does the same: descriptor 1.0.7, `04` "0.1.7".
The wired M5 says "1.0.4" in both. Whatever the first string names, it isn't
reliably the firmware version: read that from the descriptor.

## Descriptor tail

Bytes 9-10 after the firmware: wired `10 04`, dongle `11 03`. Not decoded.

## Open

- Which polling byte, `[2]` or `[3]`, the configurator writes over the dongle.
- What `06` and `62` do with the mouse switched off: timeout, error ACK, or a
  cached answer from the dongle.
- Whether `e4` ACKs for setters come from the dongle or the mouse.
- Whether unsolicited reports (`e2`, link up/down) show up on node 3 or 4.
