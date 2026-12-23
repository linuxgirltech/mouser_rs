# Razer Pro Click V2 Vertical captures

Wired (`1532:00c7`) and through its 2.4 GHz receiver (`1532:00c8`). Config is
interface 0 on both, as on the DeathAdder. Tools are in `../tools/`.

| file | notes |
|---|---|
| `2026-12-21-probe-wired.txt` | `razer_probe.py` on the cable. Serial masked. |
| `2026-12-21-probe-receiver.txt` | the same through the receiver, cable out. Every tid with bit 7 set times out. |
| `2026-12-21-poll-measure.txt` | input report gaps while moving: poll byte `04` is 250 Hz. |
| `2026-12-21-poll-write.txt` | **writes** `00/05` with each byte, reads it back, measures the rate. |
| `2026-12-22-busy-crc.txt` | receiver, reads only: about 1 read in 20 gets a torn busy answer carrying the final answer's CRC. Check busy before the CRC. |
| `2026-12-22-stage-commit.txt` | **writes** stages to flash only, as `commit` does. RAM and live DPI follow. Restored. |
| `2026-12-22-led-commit.txt` | **writes** LED `0a` effects and brightness to flash, checked by eye. Restored verbatim. |

Not covered yet: stage or LED writes through the receiver, whether `00/05`
survives a replug, Bluetooth.

## Interfaces

| node | iface | contents |
|---|---|---|
| wired | 0 | boot mouse, then page `0xFF00`: one 90-byte Feature, no report ID. Config. |
| wired | 1, 2 | keyboard collections |
| wired | 3 | HID LampArray |
| receiver | 0 | boot mouse plus the 90-byte config Feature, as wired |
| receiver | 1 | keyboard plus a numbered vendor mouse report; also page `0xFF00`, but numbered, so not config |
| receiver | 2 | boot keyboard |
| receiver | 3, 4 | identical HID LampArrays |
