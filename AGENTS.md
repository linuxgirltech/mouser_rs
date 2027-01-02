# pipsqueak — working notes for Agents

## Git

**NEVER WRITE WITH GIT, GIT IS READ ONLY**

## This project

A Rust reimplementation of libratbag (`libpipsqueak`) and ratbagd (`pipsqueakd`).

The user is writing this to learn how Linux input drivers work. **Explain the
reasoning and hand over declarative plumbing (constant tables, trait
signatures, test vectors); let them write the behaviour.** Do not fill in
`todo!()` bodies unless explicitly asked.

## Testing

- Integration tests in `crates/libpipsqueak/tests/*.rs` — public API only.
- Unit tests in `crates/libpipsqueak/tests/unit/*.rs`, pulled into the module
  they test with `#[cfg(test)] #[path = "../tests/unit/X.rs"] mod tests;` so
  they reach private items without widening the public API. `driver/hidpp20.rs`
  needs `../../` — it is one directory deeper.
- Hardware tests in `crates/libpipsqueak/tests/hardware.rs`, all `#[ignore]`d:
  `cargo test --test hardware -- --ignored --nocapture`
- pipsqueakd's unit tests are in `crates/pipsqueakd/tests/unit/*.rs`, pulled in the
  same way. Some serve objects on the session bus; without one, run them under
  `dbus-run-session`.

**Assert wire values against literals, never against the constant under
test.** A round-trip through our own encoder proves nothing. Opcodes were
verified with a C program compiled against the machine's real headers; HID++
vectors were captured from a live device.

Tests run concurrently, so a shared fixture directory that gets wiped and
recreated causes nondeterministic failures. Name fixture dirs per test.

## Hardware

Test devices are listed, one rule each, in `data/udev/70-pipsqueak-dev.rules`.

Logitech G502 HERO, wired USB, `046d:c08b`, HID++ 4.2: it presents **two**
hidraw nodes with identical bus/vid/pid; only the one
whose report descriptor declares a vendor collection carrying report `0x10`
speaks HID++. Node numbers are assigned in probe order and are **not stable**
— this mouse has been `hidraw0/1` and `hidraw3/4` on the same machine. Never
hardcode a node path; find it by vendor/product and report descriptor.

`data/udev/70-pipsqueak-dev.rules` grants the login session access to the test
devices, scoped to each one's config interface where it can be. It is development-only and must not ship.

## Environment

`cc` is aliased to `codium .` in the user's zsh — invoke `gcc` directly when
compiling a C oracle.
