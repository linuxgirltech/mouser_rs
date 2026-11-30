//! Unit tests for `driver::c18`.
//!
//! Compiled as a child module of `crate::driver::c18` via `#[path]`, so the
//! private helpers (`checksum`, `dpi_to_byte`, `dpi_from_byte`,
//! `polling_interval`, `wire_profile`) are in scope without being `pub`.
//! Cargo only auto-discovers `tests/*.rs` and `tests/*/main.rs`, so this file
//! is never built as a standalone integration test.
//!
//! Most of this is pure byte and table work. The I/O paths —
//! `C18::write_payload`, `C18::write_table` and `C18Backend`'s
//! `DeviceBackend` methods — run against a fake node built from a pipe (see
//! [`FakeNode`]). That fake can show every output report that went out, but
//! fails every feature report, so it covers validation, ordering and what is
//! *not* sent after a failure. It cannot cover the happy-path packet
//! sequence: each of those paths opens with a feature report. That needs
//! either a transport trait or a C18 on the bus (`tests/hardware.rs`).
//!
//! ## Where the vectors come from
//!
//! `PROTOCOL.md` in <https://github.com/PadreAdamo/c18_reverseengineer>,
//! captured from the vendor software with USBPcap, and the calibration table
//! in libratbag PR #1877. The `begin` command below (`01 88 00 00 00 00 00
//! 76`) is quoted verbatim in both, which makes it a genuine external oracle:
//! if `Command::to_bytes` disagrees, the encoder is wrong.
//!
//! The interpolated DPI values were computed by running the upstream
//! algorithm over the upstream table, so they check *this* implementation
//! against *that* one rather than against itself.

use std::fs::File;
use std::io::Read;
use std::os::fd::FromRawFd;

use super::*;
use crate::device::{Button, Device, Led, Profile, Resolution};
use crate::hid::HidInfo;
use crate::types::{BusType, Color, ColorDepth, Dpi, ModelId};

// -------------------------------------------------------------- constants ---

#[test]
fn the_capabilities_are_the_ones_upstream_found() {
    // Literals on purpose: these describe hardware, and a change to one is a
    // claim about the device, not a refactor.
    assert_eq!(NUM_PROFILES, 2);
    assert_eq!(NUM_BUTTONS, 11);
    assert_eq!(NUM_RESOLUTIONS, 5);
    assert_eq!(NUM_LEDS, 1);
    assert_eq!(MAX_MACRO_KEYS, 96);
    assert_eq!(REPORT_RATES, [125, 250, 500, 1000]);
}

#[test]
fn the_wire_sizes_match_the_report_descriptor() {
    // Interface 2 declares a 64-byte In/Out pair and an 8-byte Feature
    // report. The command length is that feature report; the payload length
    // is the output report.
    assert_eq!(COMMAND_LEN, 8);
    assert_eq!(PAYLOAD_LEN, 64);
}

#[test]
fn the_opcodes_are_the_documented_ones() {
    assert_eq!(OP_BEGIN, 0x01);
    assert_eq!(OP_SELECT_COMMIT, 0x02);
    assert_eq!(OP_SET_POLLING, 0x03);
    assert_eq!(OP_SET_DPI_STAGE, 0x04);
    assert_eq!(OP_PREPARE_TABLE, 0x0c);
    assert_eq!(OP_PREPARE_BUTTON_TABLE, 0x0d);
    assert_eq!(OP_PREPARE_EXT_DATA, 0x0f);
    assert_eq!(BEGIN_ARG, 0x88);
    assert_eq!(PREPARE_ARG, 0x80);
    assert_eq!(MACRO_ID_BASE, 0x10);
}

#[test]
fn the_dpi_calibration_table_is_ascending_in_both_columns() {
    // Interpolation needs the table sorted by dpi, and a non-monotonic byte
    // column would mean a dpi increase could lower the sensor setting.
    for pair in DPI_CALIBRATION.windows(2) {
        let ((d0, b0), (d1, b1)) = (pair[0], pair[1]);
        assert!(d0 < d1, "dpi {d0} is not below {d1}");
        assert!(b0 < b1, "byte {b0:#04x} is not below {b1:#04x}");
    }
}

#[test]
fn the_dpi_bounds_are_the_ends_of_the_calibration_table() {
    assert_eq!(DPI_CALIBRATION[0].0, DPI_MIN);
    assert_eq!(DPI_CALIBRATION[DPI_CALIBRATION.len() - 1].0, DPI_MAX);
    assert_eq!(DPI_MIN, 200);
    assert_eq!(DPI_MAX, 10_000);
    assert_eq!(DPI_STEP, 100);
}

#[test]
fn every_dpi_stage_has_its_own_pair_of_table_offsets() {
    // A duplicated offset would make two stages overwrite each other.
    let mut seen = Vec::new();
    for (x, y) in DPI_STAGE_OFFSETS {
        assert!(x < PAYLOAD_LEN, "x offset {x} is past the payload");
        assert!(y < PAYLOAD_LEN, "y offset {y} is past the payload");
        assert_ne!(x, y, "x and y share offset {x}");
        seen.push(x);
        seen.push(y);
    }
    let unique = {
        let mut v = seen.clone();
        v.sort_unstable();
        v.dedup();
        v
    };
    assert_eq!(seen.len(), unique.len(), "offsets collide: {seen:?}");
}

// --------------------------------------------------------------- checksum ---

#[test]
fn the_checksum_makes_the_whole_command_sum_to_ff() {
    // The defining property, and the one you can check by eye in a hex dump.
    for command in [
        Command::begin(),
        Command::new(OP_SELECT_COMMIT, 0x01, 0x00),
        Command::new(OP_SET_POLLING, 0x02, 0x08),
        Command::new(OP_PREPARE_EXT_DATA, MACRO_ID_BASE, PREPARE_ARG),
    ] {
        let bytes = command.to_bytes();
        let sum: u32 = bytes.iter().map(|&b| u32::from(b)).sum();

        assert_eq!(
            sum % 0x100,
            0xff,
            "{bytes:02x?} sums to {sum:#x}, not 0xff mod 256"
        );
    }
}

#[test]
fn the_begin_command_is_the_documented_byte_string() {
    // Quoted verbatim in PROTOCOL.md and in upstream's driver. The load
    // bearing test in this file.
    assert_eq!(
        Command::begin().to_bytes(),
        [0x01, 0x88, 0x00, 0x00, 0x00, 0x00, 0x00, 0x76]
    );
}

#[test]
fn commands_encode_the_opcode_and_both_arguments_then_pad() {
    let bytes = Command::new(OP_SET_DPI_STAGE, 0x01, 0x05).to_bytes();

    assert_eq!(bytes[0], OP_SET_DPI_STAGE, "byte 0: opcode");
    assert_eq!(bytes[1], 0x01, "byte 1: profile");
    assert_eq!(bytes[2], 0x05, "byte 2: stage");
    assert_eq!(&bytes[3..7], &[0, 0, 0, 0], "bytes 3..7 are reserved zero");
    assert_eq!(bytes[7], 0xf5, "byte 7: checksum");
}

#[test]
fn every_documented_command_checksums_to_its_captured_value() {
    // Computed by running `0xFF - sum(bytes[0..7])` over each documented
    // command form, which is the formula PROTOCOL.md states and upstream
    // implements.
    for (opcode, b1, b2, want) in [
        (OP_BEGIN, 0x88, 0x00, 0x76),
        (OP_SELECT_COMMIT, 0x01, 0x00, 0xfc),
        (OP_SELECT_COMMIT, 0x02, 0x00, 0xfb),
        (OP_SET_POLLING, 0x01, 0x01, 0xfa),
        (OP_SET_DPI_STAGE, 0x01, 0x05, 0xf5),
        (OP_PREPARE_TABLE, 0x01, PREPARE_ARG, 0x72),
        (OP_PREPARE_BUTTON_TABLE, 0x02, PREPARE_ARG, 0x70),
        (OP_PREPARE_EXT_DATA, MACRO_ID_BASE, PREPARE_ARG, 0x60),
    ] {
        let bytes = Command::new(opcode, b1, b2).to_bytes();
        assert_eq!(
            bytes[7], want,
            "{opcode:#04x} {b1:#04x} {b2:#04x} checksummed to {:#04x}, want {want:#04x}",
            bytes[7]
        );
    }
}

#[test]
fn a_command_that_wraps_the_byte_sum_still_checksums() {
    // `0xFF - (sum & 0xFF)`, not `0xFF - sum` — a command whose first seven
    // bytes exceed 255 must still produce a byte, and the total must still
    // land on 0xff mod 256.
    let bytes = Command::new(0xff, 0xff, 0xff).to_bytes();
    let sum: u32 = bytes.iter().map(|&b| u32::from(b)).sum();

    assert_eq!(sum % 0x100, 0xff, "{bytes:02x?}");
}

// -------------------------------------------------------------------- dpi ---

#[test]
fn every_calibration_point_maps_to_its_own_byte() {
    // Interpolation must be exact at the table's own entries.
    for (dpi, byte) in DPI_CALIBRATION {
        assert_eq!(
            dpi_to_byte(dpi),
            byte,
            "{dpi} dpi should be {byte:#04x}"
        );
    }
}

#[test]
fn dpi_between_calibration_points_is_interpolated() {
    // Computed with upstream's algorithm over upstream's table: integer
    // truncation, `b0 + (dpi - d0) * (b1 - b0) / (d1 - d0)`.
    for (dpi, want) in [
        (500u32, 0x0a),
        (1000, 0x16),
        (1500, 0x21),
        (2500, 0x39),
        (5000, 0x7a),
        (7000, 0xd0),
        (9000, 0xe7),
    ] {
        assert_eq!(dpi_to_byte(dpi), want, "{dpi} dpi");
    }
}

#[test]
fn dpi_outside_the_table_is_clamped_not_wrapped() {
    for dpi in [0u32, 1, 100, 199] {
        assert_eq!(dpi_to_byte(dpi), 0x04, "{dpi} dpi should clamp to DPI_MIN");
    }
    for dpi in [10_001u32, 12_000, 65_535, u32::MAX] {
        assert_eq!(dpi_to_byte(dpi), 0xf3, "{dpi} dpi should clamp to DPI_MAX");
    }
}

#[test]
fn dpi_is_monotonic_across_the_whole_range() {
    // A dip anywhere would mean asking for more dpi quietly gave less.
    let mut previous = dpi_to_byte(0);

    for dpi in (0..=11_000).step_by(25) {
        let byte = dpi_to_byte(dpi);
        assert!(
            byte >= previous,
            "{dpi} dpi gave {byte:#04x} after {previous:#04x}"
        );
        previous = byte;
    }
}

#[test]
fn table_bytes_read_back_as_a_plausible_dpi() {
    // `dpi_from_byte` only has to be presentable — there is no readback on
    // this device, so it exists to describe the defaults we wrote. Exactness
    // is not required and is not asserted.
    for (dpi, byte) in DPI_CALIBRATION {
        assert_eq!(dpi_from_byte(byte), dpi, "{byte:#04x} is a table point");
    }

    for byte in [0x00u8, 0x05, 0x50, 0xff] {
        let dpi = dpi_from_byte(byte);
        assert!(
            (DPI_MIN..=DPI_MAX).contains(&dpi),
            "{byte:#04x} read back as {dpi} dpi, outside {DPI_MIN}..={DPI_MAX}"
        );
    }
}

// --------------------------------------------------------- polling / index ---

#[test]
fn the_polling_byte_is_the_interval_in_milliseconds() {
    // 1000 / hz. The byte looks like a bitmask (1, 2, 4, 8) but is not one.
    for (hz, want) in [(1000u32, 1u8), (500, 2), (250, 4), (125, 8)] {
        assert_eq!(polling_interval(hz).unwrap(), want, "{hz} Hz");
    }
}

#[test]
fn every_advertised_report_rate_has_an_interval() {
    for hz in REPORT_RATES {
        let interval = polling_interval(hz)
            .unwrap_or_else(|err| panic!("{hz} Hz is advertised but rejected: {err}"));
        assert_eq!(
            1000 / u32::from(interval),
            hz,
            "{hz} Hz round-trips through interval {interval}"
        );
    }
}

#[test]
fn an_unsupported_report_rate_is_rejected() {
    // The device ignores a bad interval silently, so a rate it cannot do has
    // to fail here rather than look like it worked.
    for hz in [0u32, 1, 100, 200, 333, 750, 2000, 8000, u32::MAX] {
        assert!(
            polling_interval(hz).is_err(),
            "{hz} Hz is not in REPORT_RATES and must be rejected"
        );
    }
}

#[test]
fn profile_indices_are_one_based_on_the_wire() {
    assert_eq!(wire_profile(0).unwrap(), 1);
    assert_eq!(wire_profile(1).unwrap(), 2);
}

#[test]
fn a_profile_index_the_device_does_not_have_is_rejected() {
    // There is no bounds checking in the firmware; writing past profile 2
    // corrupts something upstream could not identify.
    for index in [NUM_PROFILES as u32, 3, 255, u32::MAX] {
        assert!(
            wire_profile(index).is_err(),
            "profile {index} is out of range and must be rejected"
        );
    }
}

// ----------------------------------------------------------------- driver ---

#[test]
fn the_driver_answers_to_the_name_in_the_device_file() {
    // `devices/zelotes-c18.device` says `Driver=c18`, matching upstream's
    // `data/devices/soai-c18.device`. A mismatch here is an
    // `Error::UnknownDriver` the moment the mouse is plugged in.
    assert_eq!(C18Driver.id(), "c18");
}

#[test]
fn the_backend_starts_with_a_table_per_profile() {
    let backend = C18Backend {
        config_table: [[0; PAYLOAD_LEN]; NUM_PROFILES],
        button_table: [[0; PAYLOAD_LEN]; NUM_PROFILES],
        next_macro_id: [MACRO_ID_BASE; NUM_PROFILES],
    };

    assert_eq!(backend.config_table.len(), NUM_PROFILES);
    assert_eq!(backend.button_table.len(), NUM_PROFILES);
    assert_eq!(backend.next_macro_id, [MACRO_ID_BASE; NUM_PROFILES]);
}

// -------------------------------------------------------------- fake node ---
//
// `send_command` is a `HIDIOCSFEATURE` ioctl; `write_payload` is a plain
// `write(2)`. A pipe splits those cleanly: writes land in the pipe for the
// test to read back, and the ioctl fails with `ENOTTY` because a pipe is not
// a hidraw node. So a test sees exactly which output reports went out, and
// every feature report fails in one known, recognisable way.

/// The write end of a pipe posing as the C18's config node, plus the read end
/// for the test to inspect afterwards.
struct FakeNode {
    hidraw: HidrawDevice,
    wire: File,
}

impl FakeNode {
    fn new() -> Self {
        let mut fds = [-1 as libc::c_int; 2];
        // SAFETY: `fds` is two writable c_ints, which is all pipe(2) needs.
        let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
        assert_eq!(rc, 0, "pipe(2): {}", std::io::Error::last_os_error());

        // SAFETY: `pipe` succeeded, so both are fresh fds nothing else owns.
        let (read_end, write_end) =
            unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) };

        let hidraw = HidrawDevice::from_parts(
            write_end,
            "/dev/hidraw-c18-fake",
            HidInfo {
                bus: BusType::Usb,
                vendor: 0x12c9,
                product: 0x2003,
                name: "not a real C18".to_string(),
                phys: "test".to_string(),
            },
        );
        Self { hidraw, wire: read_end }
    }

    /// Every byte written as an output report, in order.
    ///
    /// Consumes the node: dropping the device closes the pipe's only write
    /// end, so `read_to_end` hits EOF instead of blocking on an empty pipe.
    fn sent(self) -> Vec<u8> {
        let Self { hidraw, mut wire } = self;
        drop(hidraw);
        let mut bytes = Vec::new();
        wire.read_to_end(&mut bytes).expect("read back the fake node");
        bytes
    }
}

/// The error a pipe gives a hidraw feature ioctl. Seeing it proves the code
/// got as far as sending a control command.
fn is_feature_report_failure(err: &Error) -> bool {
    matches!(err, Error::PlainIo(io) if io.raw_os_error() == Some(libc::ENOTTY))
}

/// Panic unless `result` is `NoSuchIndex` for profile `index`.
///
/// On the fake node this also proves nothing was sent: had the code reached
/// the hardware first, the error would be the feature report's `ENOTTY`.
fn expect_no_such_profile(result: &Result<()>, index: u32) {
    match result {
        Err(Error::NoSuchIndex { kind, index: got }) => {
            assert_eq!(*kind, "profile");
            assert_eq!(*got, index);
        }
        other => panic!("profile {index}: want NoSuchIndex, got {other:?}"),
    }
}

/// Panic unless `result` failed at the first feature report.
fn expect_feature_report_failure(result: &Result<()>, context: &str) {
    match result {
        Err(err) if is_feature_report_failure(err) => {}
        other => panic!("{context}: want the feature report's ENOTTY, got {other:?}"),
    }
}

/// A payload where every byte names its own position (1..=64), so a shift by
/// one anywhere is visible. Starts non-zero; tests that need a leading zero
/// set it themselves.
fn numbered_payload() -> [u8; PAYLOAD_LEN] {
    std::array::from_fn(|position| position as u8 + 1)
}

// ---------------------------------------------------------- write_payload ---
//
// The second half of `write_table`, and the half the fake node can see.

#[test]
fn a_payload_goes_out_as_65_bytes_behind_a_dummy_report_number() {
    let mut node = FakeNode::new();
    let payload = numbered_payload();

    C18::new(&mut node.hidraw).write_payload(&payload).unwrap();

    let sent = node.sent();
    assert_eq!(sent.len(), 65, "one dummy byte plus 64 of payload");
    assert_eq!(sent[0], 0x00, "byte 0 is the placeholder the kernel strips");
    assert_eq!(&sent[1..], &payload[..], "the payload follows, unshifted");
}

#[test]
fn a_payload_that_starts_with_zero_still_gets_the_dummy_byte() {
    // The case the dummy exists for. hidraw strips byte 0 only when it is
    // 0x00, so without the dummy this payload would lose its own leading zero
    // and arrive shifted left by one.
    let mut node = FakeNode::new();
    let mut payload = numbered_payload();
    payload[0] = 0x00;

    C18::new(&mut node.hidraw).write_payload(&payload).unwrap();

    let sent = node.sent();
    assert_eq!(sent.len(), 65);
    assert_eq!(
        &sent[..3],
        &[0x00u8, 0x00, 0x02],
        "dummy, then the payload's own zero, then its byte 1"
    );
}

// ------------------------------------------------------------ write_table ---

#[test]
fn write_table_refuses_a_profile_the_device_lacks_before_sending_anything() {
    // No bounds checking in the firmware: a table for "profile 3" corrupts
    // something unidentified. The check must come before the prepare command.
    for prepare in [OP_PREPARE_TABLE, OP_PREPARE_BUTTON_TABLE] {
        for index in [2u32, 3, u32::MAX] {
            let mut node = FakeNode::new();

            let result =
                C18::new(&mut node.hidraw).write_table(prepare, index, &numbered_payload());

            expect_no_such_profile(&result, index);
            assert!(node.sent().is_empty(), "{prepare:#04x} profile {index}: output went out");
        }
    }
}

#[test]
fn write_table_sends_neither_primer_nor_table_when_the_prepare_fails() {
    // The prepare command tells the device which table the next two payloads
    // belong to. If it did not land, sending them anyway hands the device 128
    // bytes with no context, so a failed prepare must end the sequence. On
    // the fake node the prepare always fails, and the primer and table would
    // be the only output reports.
    for prepare in [OP_PREPARE_TABLE, OP_PREPARE_BUTTON_TABLE] {
        for index in [0u32, 1] {
            let mut node = FakeNode::new();

            let result =
                C18::new(&mut node.hidraw).write_table(prepare, index, &numbered_payload());

            expect_feature_report_failure(&result, &format!("{prepare:#04x} profile {index}"));
            let sent = node.sent();
            assert!(
                sent.is_empty(),
                "{prepare:#04x} profile {index}: {} bytes went out after a failed prepare: {sent:02x?}",
                sent.len()
            );
        }
    }
}

// -------------------------------------------------------- backend fixture ---

/// A C18 the way `probe` should describe one: two profiles, the first active,
/// each at 1000 Hz with five resolutions (the first active), eleven buttons
/// and one LED. Nothing dirty.
///
/// `probe` is still `todo!()`, so this is a stand-in. The dpi values are
/// arbitrary calibration points, not the factory defaults.
fn clean_device() -> Device {
    let mut device = Device::new(ModelId::new(BusType::Usb, 0x12c9, 0x2003), "SOAI C18", "c18");
    for profile_index in 0..2u32 {
        let mut profile = Profile::new(profile_index);
        profile.is_active = profile_index == 0;
        profile.report_rate = 1000;
        profile.report_rates = REPORT_RATES.to_vec();
        profile.resolutions = [800u32, 1600, 2400, 3200, 4800]
            .into_iter()
            .enumerate()
            .map(|(stage, dpi)| {
                let mut resolution = Resolution::new(stage as u32, Dpi::Single(dpi), Vec::new());
                resolution.is_active = stage == 0;
                resolution
            })
            .collect();
        profile.buttons = (0..11u32).map(|button| Button::new(button, Vec::new())).collect();
        profile.leds = vec![Led::new(0, Vec::new(), ColorDepth::Rgb888)];
        device.profiles.push(profile);
    }
    device
}

fn fresh_backend() -> C18Backend {
    C18Backend {
        config_table: [[0; PAYLOAD_LEN]; NUM_PROFILES],
        button_table: [[0; PAYLOAD_LEN]; NUM_PROFILES],
        next_macro_id: [MACRO_ID_BASE; NUM_PROFILES],
    }
}

fn active_index(device: &Device) -> Option<u32> {
    device.active_profile().map(|profile| profile.index)
}

#[test]
fn the_backend_fixture_starts_clean_on_profile_0() {
    // Several tests below lean on "nothing staged" meaning exactly that.
    let device = clean_device();

    assert!(!device.is_dirty());
    assert_eq!(active_index(&device), Some(0));
}

// -------------------------------------- DeviceBackend::set_active_profile ---

#[test]
fn switching_to_a_profile_the_device_lacks_touches_neither_hardware_nor_model() {
    for index in [2u32, u32::MAX] {
        let mut node = FakeNode::new();
        let mut device = clean_device();

        let result = fresh_backend().set_active_profile(&mut device, &mut node.hidraw, index);

        expect_no_such_profile(&result, index);
        assert_eq!(active_index(&device), Some(0), "profile {index}: active profile moved");
    }
}

#[test]
fn a_profile_switch_goes_to_the_hardware_immediately() {
    // The trait's default only stages the switch and cannot fail for a valid
    // index. The C18 overrides it to send begin + select at once, so here a
    // valid index has to fail at the first feature report.
    let mut node = FakeNode::new();
    let mut device = clean_device();

    let result = fresh_backend().set_active_profile(&mut device, &mut node.hidraw, 1);

    expect_feature_report_failure(&result, "switch to profile 1");
}

#[test]
fn a_failed_profile_switch_leaves_the_model_on_the_old_profile() {
    // The mouse never heard about the switch, so the model must not say it
    // happened: profile 0 is still the one the hardware is using.
    let mut node = FakeNode::new();
    let mut device = clean_device();

    let _ = fresh_backend().set_active_profile(&mut device, &mut node.hidraw, 1);

    assert_eq!(active_index(&device), Some(0));
    assert!(!device.profiles[1].is_active, "profile 1 claims to be active");
}

// ------------------------------------------------- DeviceBackend::commit ---

#[test]
fn a_commit_with_nothing_staged_sends_nothing_at_all() {
    // Any packet would fail on the fake node, so `Ok` alone proves no feature
    // report was attempted.
    let mut node = FakeNode::new();
    let mut device = clean_device();
    let mut backend = fresh_backend();

    backend
        .commit(&mut device, &mut node.hidraw)
        .expect("nothing staged, so nothing to fail");

    assert!(node.sent().is_empty());
    assert_eq!(backend.config_table, fresh_backend().config_table, "dpi tables were rewritten");
}

#[test]
fn a_staged_button_change_is_refused_before_anything_is_sent() {
    // Button remapping is not ported yet. The change sits in profile 1, the
    // inactive one, so a check that only looks at the active profile misses
    // it. The dirty resolution in profile 0 means a commit that wrote the
    // supported parts first would reach the hardware, and come back with
    // ENOTTY rather than Unsupported.
    let mut node = FakeNode::new();
    let mut device = clean_device();
    device.profiles[1].buttons[3].is_dirty = true;
    device.profiles[0].resolutions[0].is_dirty = true;

    let result = fresh_backend().commit(&mut device, &mut node.hidraw);

    assert!(matches!(&result, Err(Error::Unsupported(_))), "want Unsupported, got {result:?}");
}

#[test]
fn a_dirty_profile_goes_to_the_hardware() {
    // Both kinds of change a C18 commit supports: a profile-level change
    // (report rate, active stage) and a resolution change. Either one has to
    // send something.
    let staged_changes: [fn(&mut Profile); 3] = [
        |profile| profile.is_dirty = true,
        |profile| profile.resolutions[2].is_dirty = true,
        |profile| profile.leds[0].is_dirty = true,
    ];
    for stage_the_change in staged_changes {
        let mut node = FakeNode::new();
        let mut device = clean_device();
        stage_the_change(&mut device.profiles[1]);

        let result = fresh_backend().commit(&mut device, &mut node.hidraw);

        expect_feature_report_failure(&result, "commit a dirty profile");
    }
}

#[test]
fn an_unsupported_report_rate_is_refused_before_the_transaction_opens() {
    // `polling_interval` rejects anything outside REPORT_RATES. If that check
    // runs only after `begin` has gone out, the device is left inside a
    // transaction with no select/commit to close it. On the fake node the
    // order shows up as which error comes back: InvalidValue if the check
    // ran first, ENOTTY if `begin` did.
    //
    // 0 Hz is `Profile::new`'s default, so this is what a probe that forgets
    // to set the rate would hit.
    for report_rate in [0u32, 333] {
        let mut node = FakeNode::new();
        let mut device = clean_device();
        device.profiles[0].report_rate = report_rate;
        device.profiles[0].is_dirty = true;

        let result = fresh_backend().commit(&mut device, &mut node.hidraw);

        match &result {
            Err(Error::InvalidValue { field, .. }) => assert_eq!(*field, "ReportRate"),
            other => panic!("{report_rate} Hz: want InvalidValue for ReportRate, got {other:?}"),
        }
    }
}

#[test]
fn an_led_change_leaves_the_dpi_stages_alone() {
    let mut config = DPI_DEFAULT[0];
    let before = config;
    let mut led = Led::new(0, vec![1], ColorDepth::Rgb888);
    led.mode = LedMode::On;
    led.color = Color::new(255, 0, 0);
    led.brightness = 255;

    patched_led(&mut config, &led);

    for (i, (a, b)) in before.iter().zip(&config).enumerate() {
        if !(LED_MODE_AT..LED_MODE_AT + 3).contains(&i) && i < LED_TAIL_AT {
            assert_eq!(a, b, "byte {i} changed but is not an LED byte");
        }
    }
    assert_eq!(&config[LED_MODE_AT..LED_MODE_AT + 3], &[0x01, 0x01, 0x03]);
    assert_eq!(&config[LED_TAIL_AT..LED_TAIL_AT + 3], &[0x31, 0x00, 0x00]);
}
