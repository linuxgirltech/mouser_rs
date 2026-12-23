# Capture tools

None of them keep a configurator's code, only bytes.

| file | where it runs | sees |
|---|---|---|
| `webhid_hook.js` | DevTools console on the configurator page | everything the page sends and gets: output, input and feature reports |
| `hidraw_tap.py` | a terminal | input reports on the config node, from any sender; nothing else |
| `razer_probe.py` | a terminal | a Razer mouse's answers to read-only feature-report queries; serial masked |
| `razer_tid_write_test.py` | a terminal | **writes** live DPI (RAM) under several transaction ids, then restores it |
| `razer_stage_write_test.py` | a terminal | **writes** the DPI stage table, to RAM and once to flash, then restores both |
| `razer_wire.py` | imported by the Razer scripts below | nothing on its own: 90-byte framing, CRC, busy wait, tid `1f` |
| `razer_stage_commit_test.py` | a terminal | **writes** the stage table to flash only, as `commit` does; checks flash, RAM and live DPI, then restores |
| `razer_led_commit_test.py` | a terminal | **writes** LED effects and brightness to flash, Enter between steps to check by eye, then restores the original bytes |
| `razer_set_dpi.py` | a terminal | **writes** one stage's DPI to flash and leaves it there; prints the command to undo |
| `razer_snapshot.py` | a terminal | `save` reads stages, poll rate and LED into JSON; `restore` **writes** back only what differs |
| `busy_crc.py`, `busy_crc_bad.py` | a terminal | stage reads in a loop, reads only; checks every busy answer's echo and CRC (`_bad` prints the torn ones) |

They overlap on input reports on purpose: if the tap sees a report the page
didn't, something other than the page is talking to the mouse. Feature reports
are control transfers answered to whoever asked, so only the hook sees them.

## Lines

```text
<unix time> <pid> TX   <report id> <bytes>     sendReport
<unix time> <pid> RX   <report id> <bytes>     inputreport / hidraw read
<unix time> <pid> FSET <report id> <bytes>     sendFeatureReport
<unix time> <pid> FREQ <report id>             receiveFeatureReport asked
<unix time> <pid> FGET <report id> <bytes>     ...and its answer, raw
<unix time> <pid> ERR  <kind> <report id> <message>
<unix time> <pid> OPEN "<product name>" pages <usage pages>
<unix time> ----  MARK <label>
```

`<pid>` is there because the configurator can open more than one Keychron
device. `FGET` bytes are the DataView as returned; Chrome puts the report ID
first for numbered reports, so expect it repeated. Trailing zeros fold into
`…(+N zero)`.

The M5 8K logs in `../keychron-m5-8k/` predate `<pid>` and the feature kinds.

## Running

1. Chromium-based browser (WebHID), configurator page open, device **not**
   connected yet. DevTools console: paste `webhid_hook.js`. It answers
   `hooked: ...`.
2. Optional, second terminal:
   `uv run --no-project captures/tools/hidraw_tap.py m6 tap.log`
3. Connect, then `kcMark('what you are about to click')` before each step.
   `kcMark` answers `marked N: ...`.
4. `kcDump()` downloads `keychron-capture-<time>.txt`.
