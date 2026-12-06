# Keychron M5 8K captures

WebHID traffic between Keychron's web configurator and a wired M5 8K
(`3434:d048`, firmware 1.0.4), logged by wrapping `HIDDevice.sendReport` and
listening for `inputreport` in the page. Only bytes were recorded, never
Keychron's code.

```text
<unix time> TX <report id> <payload>     configurator -> mouse
<unix time> RX <report id> <payload>     mouse -> configurator
<unix time> MARK <label>                 what was clicked next
```

Trailing zeros are folded into `…(+N zero)`. The report ID is not part of the
payload, so `TX b3 06` is opcode `06` on the long channel.

| file | notes |
|---|---|
| `2026-12-05-session1-unlabelled.txt` | profile switch, 3-stage DPI, polling 0/1/3/5, lift-off, toggles, button remaps, DPI-button `e2` notifications, reset. No marks; steps inferred from traffic. |
| `2026-12-05-session2-labelled.txt` | the same ground with `kcMark` labels: lift-off, each sensor toggle, polling 1000/4000, keyboard and shortcut remaps, Reset button. |

A passive reader on the hidraw node logged session 1 too and saw the same 246
replies, so nothing reached the node that the page didn't see.

The unit test vectors in `crates/libmouser/tests/unit/keychron.rs` dated
2026-12-05 come from these files.
