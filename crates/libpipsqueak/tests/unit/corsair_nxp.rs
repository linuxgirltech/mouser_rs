//! Replies are from a Scimitar Pro RGB, fw 3.14
//! (`pipsqueak-captures/corsair-scimitar-pro/2026-12-27-probe.txt`), unless a
//! test says otherwise. The capture prints the start of each reply; the rest
//! is zero-filled here.

use std::fs::{self, File};
use std::io::{Seek, SeekFrom};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixDatagram;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Instant;

use super::*;
use crate::device::{Profile, Resolution};
use crate::hid::HidInfo;
use crate::types::{BusType, Dpi, ModelId};

/// The start of a reply, padded to a full report.
fn reply(start: &[u8]) -> Report {
    let mut report = [0; REPORT_LEN];
    report[..start.len()].copy_from_slice(start);
    report
}

const IDENT: [u8; 32] = [
    0x0e, 0x01, 0x00, 0x00, 0x01, 0x01, 0x00, 0x01, 0x14, 0x03, 0x02, 0x03, 0x1c, 0x1b, 0x3e, 0x1b,
    0x08, 0x01, 0x01, 0x30, 0xc1, 0xff, 0x40, 0x01, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00,
];

/// Live bank, stages 0 to 5, with what each should parse to.
const STAGES: [([u8; 12], u16, Color); 6] = [
    (
        [
            0x0e, 0x13, 0xd0, 0x00, 0x00, 0x90, 0x01, 0x90, 0x01, 0x00, 0x7f, 0x7f,
        ],
        400,
        Color::new(0x00, 0x7f, 0x7f),
    ),
    (
        [
            0x0e, 0x13, 0xd1, 0x00, 0x00, 0x20, 0x03, 0x20, 0x03, 0xff, 0x00, 0x00,
        ],
        800,
        Color::new(0xff, 0x00, 0x00),
    ),
    (
        [
            0x0e, 0x13, 0xd2, 0x00, 0x00, 0xdc, 0x05, 0xdc, 0x05, 0xff, 0xff, 0xff,
        ],
        1500,
        Color::new(0xff, 0xff, 0xff),
    ),
    (
        [
            0x0e, 0x13, 0xd3, 0x00, 0x00, 0xb8, 0x0b, 0xb8, 0x0b, 0x00, 0xff, 0x00,
        ],
        3000,
        Color::new(0x00, 0xff, 0x00),
    ),
    (
        [
            0x0e, 0x13, 0xd4, 0x00, 0x00, 0x70, 0x17, 0x70, 0x17, 0xff, 0xff, 0x00,
        ],
        6000,
        Color::new(0xff, 0xff, 0x00),
    ),
    (
        [
            0x0e, 0x13, 0xd5, 0x00, 0x00, 0x28, 0x23, 0x28, 0x23, 0x00, 0x00, 0xff,
        ],
        9000,
        Color::new(0x00, 0x00, 0xff),
    ),
];

// ------------------------------------------------------------- descriptors ---

/// Interface 0: mouse, consumer, buttons, replies, keyboard.
const INTERFACE_0: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01,
    0x29, 0x20, 0x15, 0x00, 0x25, 0x01, 0x95, 0x20, 0x75, 0x01, 0x81, 0x02, 0x05, 0x01, 0x09, 0x30,
    0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06, 0x09, 0x38,
    0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xc0, 0xc0, 0x05, 0x0c, 0x09, 0x01,
    0xa1, 0x01, 0x85, 0x02, 0x05, 0x0c, 0x19, 0x00, 0x2a, 0x3c, 0x02, 0x15, 0x00, 0x26, 0xff, 0x0f,
    0x75, 0x10, 0x95, 0x02, 0x81, 0x00, 0xc0, 0x06, 0xc1, 0xff, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x03,
    0x15, 0x00, 0x26, 0xff, 0x00, 0x09, 0x02, 0x95, 0x3f, 0x75, 0x08, 0x81, 0x02, 0xc0, 0x06, 0xc2,
    0xff, 0x09, 0x03, 0xa1, 0x01, 0x85, 0x0e, 0x15, 0x00, 0x26, 0xff, 0x00, 0x95, 0x3f, 0x75, 0x08,
    0x09, 0x03, 0x81, 0x02, 0xc0, 0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x10, 0x05, 0x07, 0x19,
    0xe0, 0x29, 0xe7, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x19, 0x00, 0x29,
    0x97, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x98, 0x81, 0x02, 0xc0,
];

/// Interface 1: commands.
const INTERFACE_1: &[u8] = &[
    0x06, 0xc2, 0xff, 0x09, 0x04, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x95, 0x40, 0x75, 0x08,
    0x09, 0x02, 0xb1, 0x02, 0x09, 0x02, 0x81, 0x02, 0x09, 0x04, 0x91, 0x02, 0xc0,
];

#[test]
fn interface_1_is_the_config_node() {
    let descriptor = ReportDescriptor::parse(INTERFACE_1).unwrap();
    assert!(CorsairNxp::is_config_node(&descriptor));
}

#[test]
fn interface_0_has_the_same_page_but_isnt_the_config_node() {
    let descriptor = ReportDescriptor::parse(INTERFACE_0).unwrap();
    assert!(descriptor.has_usage_page(CONFIG_USAGE_PAGE));
    assert!(descriptor.has_report(CMD_GET), "replies arrive here");
    assert!(!CorsairNxp::is_config_node(&descriptor));
}

// --------------------------------------------------------------------- get ---

#[test]
fn a_get_is_the_command_the_field_and_the_arguments() {
    let request = get(FIELD_MOUSE, [MOUSE_STAGE + 3, BANK_LIVE]);
    assert_eq!(request[..HEADER_LEN], [0x0e, 0x13, 0xd3, 0x00]);
}

#[test]
fn a_get_keeps_its_arguments_in_order() {
    let request = get(FIELD_MOUSE, [0x12, 0x34]);
    assert_eq!(request[..HEADER_LEN], [0x0e, 0x13, 0x12, 0x34]);
}

#[test]
fn a_get_is_zero_after_the_header() {
    let request = get(0xff, [0xff, 0xff]);
    assert_eq!(request[HEADER_LEN..], [0; REPORT_LEN - HEADER_LEN]);
}

// ------------------------------------------------------------- is_reply_to ---

#[test]
fn a_captured_reply_answers_its_request() {
    assert!(is_reply_to(&reply(&IDENT), &get(FIELD_IDENT, [0, 0])));
    for (stage, (bytes, ..)) in (0..).zip(&STAGES) {
        let request = get(FIELD_MOUSE, [MOUSE_STAGE + stage, BANK_LIVE]);
        assert!(is_reply_to(&reply(bytes), &request), "stage {stage}");
    }
}

/// One request per header byte, each differing only there.
#[test]
fn a_difference_anywhere_in_the_header_is_another_reply() {
    let request = get(FIELD_MOUSE, [MOUSE_STAGE + 3, BANK_LIVE]);
    for at in 0..HEADER_LEN {
        let mut other = request;
        other[at] ^= 0x01;
        assert!(!is_reply_to(&other, &request), "byte {at}");
    }
}

/// Report `01`, what a moving mouse sends on the same node. Made up.
#[test]
fn mouse_movement_is_not_a_reply() {
    let movement = [0x01, 0, 0, 0, 0, 0x05, 0x00, 0xfb, 0xff, 0];
    assert!(!is_reply_to(&movement, &get(FIELD_IDENT, [0, 0])));
}

#[test]
fn a_report_shorter_than_the_header_is_not_a_reply() {
    let request = get(FIELD_IDENT, [0, 0]);
    for len in 0..HEADER_LEN {
        assert!(!is_reply_to(&request[..len], &request), "{len} bytes");
    }
}

// ------------------------------------------------------------------- ident ---

#[test]
fn ident_parses_the_captured_reply() {
    assert_eq!(
        Ident::parse(&reply(&IDENT)).unwrap(),
        Ident {
            firmware: 0x0314,
            vendor: 0x1b1c,
            product: 0x1b3e,
            poll_ms: 8,
        }
    );
}

#[test]
fn a_truncated_ident_is_an_error_not_a_panic() {
    // poll_ms, at 16, is the last byte it needs.
    for len in 0..=16 {
        assert!(Ident::parse(&IDENT[..len]).is_err(), "{len} bytes");
    }
    assert!(Ident::parse(&IDENT[..17]).is_ok());
}

fn ident_polling_at(poll_ms: u8) -> Ident {
    Ident {
        firmware: 0x0314,
        vendor: 0x1b1c,
        product: 0x1b3e,
        poll_ms,
    }
}

#[test]
fn the_poll_interval_becomes_a_rate() {
    for (poll_ms, hz) in [(8, 125), (4, 250), (2, 500), (1, 1000)] {
        let rate = ident_polling_at(poll_ms).report_rate().unwrap();
        assert_eq!(rate, hz, "{poll_ms} ms");
        assert!(REPORT_RATES.contains(&rate));
    }
}

/// 0 would divide by zero; 3 would give 333.
#[test]
fn an_interval_the_mouse_doesnt_have_is_an_error() {
    for poll_ms in [0, 3, 5, 16, 255] {
        assert!(
            ident_polling_at(poll_ms).report_rate().is_err(),
            "{poll_ms} ms"
        );
    }
}

// ------------------------------------------------------------------- stage ---

#[test]
fn every_captured_stage_parses() {
    for (bytes, dpi, color) in STAGES {
        let want = Stage {
            x: dpi,
            y: dpi,
            color,
        };
        assert_eq!(Stage::parse(&reply(&bytes)).unwrap(), want);
    }
}

/// Every captured stage has X equal to Y, so this one is made up. The flag at
/// 4 is ckb-next's "X and Y differ".
#[test]
fn x_and_y_are_read_separately() {
    let bytes = [
        0x0e, 0x13, 0xd1, 0x00, 0x01, 0x20, 0x03, 0x40, 0x06, 0x11, 0x22, 0x33,
    ];
    assert_eq!(
        Stage::parse(&reply(&bytes)).unwrap(),
        Stage {
            x: 800,
            y: 1600,
            color: Color::new(0x11, 0x22, 0x33),
        }
    );
}

#[test]
fn a_truncated_stage_is_an_error_not_a_panic() {
    let (bytes, ..) = STAGES[0];
    for len in 0..bytes.len() {
        assert!(Stage::parse(&bytes[..len]).is_err(), "{len} bytes");
    }
    assert!(Stage::parse(&bytes).is_ok());
}

// -------------------------------------------------------------------- sets ---
//
// Layouts are ckb-next's. None has been sent to a mouse.

const PLAIN: Stage = Stage {
    x: 800,
    y: 800,
    color: Color::new(0xff, 0x00, 0x00),
};

/// A set is laid out like the reply to the matching get.
#[test]
fn set_stage_is_the_captured_reply_with_the_set_command() {
    for (n, (bytes, dpi, color)) in (0..).zip(STAGES) {
        let mut want = reply(&bytes);
        want[0] = 0x07;
        let stage = Stage {
            x: dpi,
            y: dpi,
            color,
        };
        assert_eq!(set_stage(n, &stage).unwrap(), want, "stage {n}");
    }
}

#[test]
fn set_stage_flags_two_dpis_and_keeps_them_apart() {
    let stage = Stage {
        x: 800,
        y: 1600,
        color: Color::new(0x11, 0x22, 0x33),
    };
    let want = [
        0x07, 0x13, 0xd1, 0x00, 0x01, 0x20, 0x03, 0x40, 0x06, 0x11, 0x22, 0x33,
    ];
    assert_eq!(set_stage(1, &stage).unwrap(), reply(&want));
}

#[test]
fn set_stage_takes_dpis_from_100_to_16000() {
    for dpi in [100, 101, 15999, 16000] {
        let stage = Stage {
            x: dpi,
            y: dpi,
            ..PLAIN
        };
        assert!(set_stage(1, &stage).is_ok(), "{dpi}");
    }
    for dpi in [0, 1, 99, 16001, u16::MAX] {
        for stage in [Stage { x: dpi, ..PLAIN }, Stage { y: dpi, ..PLAIN }] {
            assert!(set_stage(1, &stage).is_err(), "{stage:?}");
        }
    }
}

/// 256 is 0 after a cast to u8.
#[test]
fn set_stage_refuses_a_channel_over_255() {
    for color in [
        Color::new(256, 0, 0),
        Color::new(0, 256, 0),
        Color::new(0, 0, 256),
    ] {
        let stage = Stage { color, ..PLAIN };
        assert!(set_stage(1, &stage).is_err(), "{color:?}");
    }
}

#[test]
fn set_active_stage_is_the_number_in_byte_4() {
    for n in 0..NUM_STAGES {
        let want = reply(&[0x07, 0x13, 0x02, 0x00, n]);
        assert_eq!(set_active_stage(n).unwrap(), want, "stage {n}");
    }
}

/// 0x30 and up overflow `MOUSE_STAGE + stage`.
#[test]
fn a_set_for_a_stage_the_mouse_doesnt_have_is_an_error() {
    for n in [NUM_STAGES, 0x2f, 0x30, u8::MAX] {
        assert!(set_stage(n, &PLAIN).is_err(), "stage {n}");
        assert!(set_active_stage(n).is_err(), "active stage {n}");
    }
}

#[test]
fn set_stage_mask_is_the_mask_in_byte_4() {
    for mask in [0b00_0001, 0b01_0011, 0b10_0000, 0b11_1111] {
        let want = reply(&[0x07, 0x13, 0x05, 0x00, mask]);
        assert_eq!(set_stage_mask(mask).unwrap(), want, "{mask:06b}");
    }
}

#[test]
fn a_mask_with_no_stage_or_an_unknown_one_is_an_error() {
    for mask in [0, 0x40, 0x7f, 0x80, 0xff] {
        assert!(set_stage_mask(mask).is_err(), "{mask:08b}");
    }
}

/// `07 02` is a reset and `07 0c` starts a firmware update. The saved bank is 1.
#[test]
fn every_set_is_a_mouse_setting_in_the_live_bank() {
    let mut sets = Vec::new();
    for n in 0..=u8::MAX {
        sets.extend(set_stage(n, &PLAIN));
        sets.extend(set_active_stage(n));
        sets.extend(set_stage_mask(n));
    }
    assert_eq!(sets.len(), 6 + 6 + 63);
    for set in sets {
        assert_eq!(set[..2], [0x07, 0x13], "{set:02x?}");
        assert_eq!(set[3], 0, "{set:02x?}");
    }
}

// ----------------------------------------------------------- stage numbers ---

#[test]
fn resolutions_start_at_stage_1() {
    for (resolution, stage) in [(0, 1), (1, 2), (2, 3), (3, 4), (4, 5)] {
        assert_eq!(stage_for(resolution).unwrap(), stage);
        assert_eq!(resolution_for(stage), Some(resolution));
    }
}

/// 255 and 256 catch a cast to u8 before the range check.
#[test]
fn a_resolution_past_the_last_stage_is_an_error() {
    for resolution in [5, 6, 255, 256, u32::MAX] {
        assert!(stage_for(resolution).is_err(), "resolution {resolution}");
    }
}

#[test]
fn stage_0_is_not_a_resolution() {
    assert_eq!(resolution_for(0), None);
}

#[test]
fn a_stage_the_mouse_doesnt_have_is_not_a_resolution() {
    for stage in [NUM_STAGES, NUM_STAGES + 1, u8::MAX] {
        assert_eq!(resolution_for(stage), None, "stage {stage}");
    }
}

// ------------------------------------------------------------------- nodes ---

/// A USB device directory, as sysfs lays one out. Each interface is its
/// number and its hidraw node; `None` is one with no HID device yet.
fn usb_device(name: &str, interfaces: &[(&str, Option<&str>)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pipsqueak-corsair-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    // Neither has a bInterfaceNumber.
    fs::create_dir_all(dir.join("ep_00")).unwrap();
    fs::write(dir.join("idVendor"), "1b1c\n").unwrap();
    for (i, (number, node)) in interfaces.iter().enumerate() {
        let iface = dir.join(format!("1-10:1.{i}"));
        // ep_81 and power aren't HID devices. One goes in before and one after,
        // since tmpfs lists the newest first.
        fs::create_dir_all(iface.join("ep_81")).unwrap();
        fs::write(iface.join("bInterfaceNumber"), format!("{number}\n")).unwrap();
        if let Some(node) = node {
            let hid = iface.join(format!("0003:1B1C:1B3E.{:04X}", 0x18 + i));
            fs::create_dir_all(hid.join("hidraw").join(node)).unwrap();
        }
        fs::create_dir_all(iface.join("power")).unwrap();
    }
    dir
}

#[test]
fn replies_are_on_interface_0() {
    let dir = usb_device("both", &[("00", Some("hidraw8")), ("01", Some("hidraw9"))]);
    assert_eq!(reply_node_in(&dir), Some(PathBuf::from("/dev/hidraw8")));
    let _ = fs::remove_dir_all(&dir);
}

/// Numbers go to whichever node came up first.
#[test]
fn interface_0_can_have_the_higher_hidraw_number() {
    let dir = usb_device(
        "swapped",
        &[("00", Some("hidraw12")), ("01", Some("hidraw3"))],
    );
    assert_eq!(reply_node_in(&dir), Some(PathBuf::from("/dev/hidraw12")));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn without_interface_0_there_is_no_reply_node() {
    let dir = usb_device("no-interface-0", &[("01", Some("hidraw9"))]);
    assert_eq!(reply_node_in(&dir), None);
    let _ = fs::remove_dir_all(&dir);
}

/// Mid-plug: the interface is there before its node. Interface 1's is not a
/// substitute.
#[test]
fn interface_0_without_a_node_yet_is_none() {
    let dir = usb_device("no-hid", &[("00", None), ("01", Some("hidraw9"))]);
    assert_eq!(reply_node_in(&dir), None);

    let hid = dir.join("1-10:1.0/0003:1B1C:1B3E.0018");
    fs::create_dir_all(&hid).unwrap();
    assert_eq!(reply_node_in(&dir), None, "no hidraw directory");

    fs::create_dir(hid.join("hidraw")).unwrap();
    assert_eq!(reply_node_in(&dir), None, "an empty hidraw directory");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn an_unplugged_mouse_has_no_reply_node() {
    let dir = std::env::temp_dir().join("pipsqueak-corsair-does-not-exist");
    assert_eq!(reply_node_in(&dir), None);
}

#[test]
fn a_node_sysfs_doesnt_know_has_no_reply_node() {
    for devnode in ["/dev/hidraw-does-not-exist", "/"] {
        assert_eq!(reply_node(Path::new(devnode)), None, "{devnode}");
    }
}

// ----------------------------------------------------------------- request ---
//
// A datagram socketpair per node, one datagram a report. The fake mouse
// answers only once it has the command, since anything earlier gets drained.

const GET_IDENT: [u8; 4] = [0x0e, 0x01, 0x00, 0x00];
/// Made up: a movement report, as long as a real reply.
const MOVEMENT: [u8; REPORT_LEN] = [0x01; REPORT_LEN];

fn node_from(fd: OwnedFd, path: &str) -> HidrawDevice {
    HidrawDevice::from_parts(
        File::from(fd),
        path,
        HidInfo {
            bus: BusType::Usb,
            vendor: 0x1b1c,
            product: 0x1b3e,
            name: "not a real Scimitar".to_string(),
            phys: "test".to_string(),
        },
    )
}

/// The driver's end of a node, and the mouse's.
fn fake_node(path: &str) -> (HidrawDevice, UnixDatagram) {
    let (ours, mouse) = UnixDatagram::pair().expect("socketpair");
    let timeout = Some(Duration::from_secs(1));
    mouse.set_read_timeout(timeout).unwrap();
    mouse.set_write_timeout(timeout).unwrap();
    (node_from(ours.into(), path), mouse)
}

fn assert_nothing_sent(mouse: &UnixDatagram) {
    mouse.set_nonblocking(true).unwrap();
    let mut buf = [0; 128];
    let got = mouse.recv(&mut buf);
    assert!(got.is_err(), "got {got:?} bytes: {buf:02x?}");
}

/// Asks for the ident with `queued` already waiting on interface 0. `answer`
/// gets the mouse's end of it once the command is in.
fn ask_ident(
    queued: &[&[u8]],
    answer: impl FnOnce(&UnixDatagram) + Send + 'static,
) -> Result<Report> {
    let (mut commands, commands_mouse) = fake_node("/dev/hidraw-fake-1");
    let (mut replies, replies_mouse) = fake_node("/dev/hidraw-fake-0");
    for report in queued {
        replies_mouse.send(report).unwrap();
    }
    let mouse = thread::spawn(move || {
        let mut buf = [0; 128];
        commands_mouse.recv(&mut buf).expect("no command came");
        answer(&replies_mouse);
    });
    let got = CorsairNxp::new(&mut commands, &mut replies).request(&get(FIELD_IDENT, [0, 0]));
    mouse.join().expect("the fake mouse panicked");
    got
}

#[test]
fn a_request_is_one_write_to_interface_1_behind_a_zero() {
    let (mut commands, commands_mouse) = fake_node("/dev/hidraw-fake-1");
    let (mut replies, replies_mouse) = fake_node("/dev/hidraw-fake-0");
    let request = get(FIELD_MOUSE, [MOUSE_STAGE + 3, BANK_LIVE]);
    // Nothing answers; only the write matters here.
    let _ = CorsairNxp::new(&mut commands, &mut replies).request(&request);

    let mut buf = [0xff; 128];
    let n = commands_mouse.recv(&mut buf).expect("nothing was written");
    assert_eq!(n, REPORT_LEN + 1);
    assert_eq!(buf[0], 0x00, "the dummy report ID");
    assert_eq!(buf[1..n], request);
    assert_nothing_sent(&commands_mouse);
    assert_nothing_sent(&replies_mouse);
}

#[test]
fn a_request_returns_the_whole_reply() {
    let got = ask_ident(&[], |mouse| {
        mouse.send(&reply(&IDENT)).unwrap();
    });
    assert_eq!(got.unwrap(), reply(&IDENT));
}

/// Same header, old data: only draining first tells them apart.
#[test]
fn a_reply_from_before_the_request_is_dropped() {
    let mut old = reply(&IDENT);
    old[IDENT_POLL_MS] = 1;
    let got = ask_ident(&[&MOVEMENT, &old, &MOVEMENT, &old], |mouse| {
        mouse.send(&reply(&IDENT)).unwrap();
    });
    assert_eq!(got.unwrap(), reply(&IDENT));
}

#[test]
fn a_request_skips_movement_and_other_replies() {
    let got = ask_ident(&[], |mouse| {
        mouse.send(&MOVEMENT).unwrap();
        mouse.send(&reply(&STAGES[0].0)).unwrap();
        mouse.send(&reply(&IDENT)).unwrap();
    });
    assert_eq!(got.unwrap(), reply(&IDENT));
}

/// More than the other drivers' MAX_SKIPPED_REPORTS.
#[test]
fn a_moving_mouse_can_send_thousands_of_reports_before_the_reply() {
    let got = ask_ident(&[], |mouse| {
        for _ in 0..3000 {
            mouse.send(&MOVEMENT).unwrap();
        }
        mouse.send(&reply(&IDENT)).unwrap();
    });
    assert_eq!(got.unwrap(), reply(&IDENT));
}

/// Two bytes in a zeroed buffer look like GET_IDENT's header.
#[test]
fn only_the_bytes_that_arrived_are_compared() {
    let got = ask_ident(&[], |mouse| {
        mouse.send(&GET_IDENT[..2]).unwrap();
        mouse.send(&reply(&IDENT)).unwrap();
    });
    assert_eq!(got.unwrap(), reply(&IDENT));
}

/// Real replies are full length, so this one is made up.
#[test]
fn nothing_from_a_skipped_report_is_left_in_the_reply() {
    let got = ask_ident(&[], |mouse| {
        mouse.send(&MOVEMENT).unwrap();
        mouse.send(&IDENT).unwrap();
    });
    assert_eq!(got.unwrap(), reply(&IDENT));
}

#[test]
fn no_reply_is_a_timeout() {
    let started = Instant::now();
    let got = ask_ident(&[], |_| {});
    let elapsed = started.elapsed();
    let Err(Error::Timeout { path, waited }) = got else {
        panic!("{got:?}");
    };
    assert_eq!(path, Path::new("/dev/hidraw-fake-0"));
    assert_eq!(waited, REQUEST_TIMEOUT);
    assert!(elapsed >= REQUEST_TIMEOUT, "gave up after {elapsed:?}");
    assert!(elapsed < REQUEST_TIMEOUT * 3, "took {elapsed:?}");
}

/// There's always another report waiting, so the read never times out itself.
/// One sender can fall behind and leave a gap; four rarely do.
#[test]
fn a_moving_mouse_doesnt_hold_off_the_timeout() {
    let (mut commands, commands_mouse) = fake_node("/dev/hidraw-fake-1");
    let (mut replies, replies_mouse) = fake_node("/dev/hidraw-fake-0");
    let flood = REQUEST_TIMEOUT * 4;
    let mouse = thread::spawn(move || {
        let mut buf = [0; 128];
        commands_mouse.recv(&mut buf).expect("no command came");
        let started = Instant::now();
        thread::scope(|scope| {
            for _ in 0..4 {
                // Errors once the driver's end is gone.
                scope.spawn(|| {
                    while started.elapsed() < flood && replies_mouse.send(&MOVEMENT).is_ok() {}
                });
            }
        });
    });
    let started = Instant::now();
    let got = CorsairNxp::new(&mut commands, &mut replies).request(&get(FIELD_IDENT, [0, 0]));
    let elapsed = started.elapsed();
    drop(replies);
    mouse.join().unwrap();
    assert!(matches!(got, Err(Error::Timeout { .. })), "{got:?}");
    assert!(elapsed >= REQUEST_TIMEOUT, "gave up after {elapsed:?}");
    assert!(elapsed < flood / 2, "took {elapsed:?}");
}

/// A pipe with its writer gone reads like an unplugged node.
#[test]
fn an_unplug_while_draining_is_an_error_and_nothing_is_sent() {
    let (mut commands, commands_mouse) = fake_node("/dev/hidraw-fake-1");
    let (reader, writer) = std::io::pipe().unwrap();
    drop(writer);
    let mut replies = node_from(reader.into(), "/dev/hidraw-fake-0");
    let got = CorsairNxp::new(&mut commands, &mut replies).request(&get(FIELD_IDENT, [0, 0]));
    assert!(matches!(got, Err(Error::Io { .. })), "{got:?}");
    assert_nothing_sent(&commands_mouse);
}

#[test]
fn a_failed_write_is_an_error_not_a_timeout() {
    let (mut commands, commands_mouse) = fake_node("/dev/hidraw-fake-1");
    let (mut replies, _replies_mouse) = fake_node("/dev/hidraw-fake-0");
    drop(commands_mouse);
    let got = CorsairNxp::new(&mut commands, &mut replies).request(&get(FIELD_IDENT, [0, 0]));
    assert!(matches!(got, Err(Error::Io { .. })), "{got:?}");
}

// -------------------------------------------------------------------- send ---

/// Active stage 3.
const SET: [u8; 5] = [0x07, 0x13, 0x02, 0x00, 0x03];

#[test]
fn a_send_is_one_write_to_interface_1_behind_a_zero() {
    let (mut commands, commands_mouse) = fake_node("/dev/hidraw-fake-1");
    let (mut replies, replies_mouse) = fake_node("/dev/hidraw-fake-0");
    let got = CorsairNxp::new(&mut commands, &mut replies).send(&reply(&SET));
    assert!(got.is_ok(), "{got:?}");

    let mut buf = [0xff; 128];
    let n = commands_mouse.recv(&mut buf).expect("nothing was written");
    assert_eq!(n, REPORT_LEN + 1);
    assert_eq!(buf[0], 0x00, "the dummy report ID");
    assert_eq!(buf[1..n], reply(&SET));
    assert_nothing_sent(&commands_mouse);
    assert_nothing_sent(&replies_mouse);
}

/// Sets are never answered.
#[test]
fn a_send_doesnt_wait_for_a_reply() {
    let started = Instant::now();
    let (got, _) = with_mouse(vec![], |mouse| mouse.send(&reply(&SET)));
    let elapsed = started.elapsed();
    assert!(got.is_ok(), "{got:?}");
    assert!(elapsed < REQUEST_TIMEOUT, "took {elapsed:?}");
}

/// The gap has to come after the write, or a get right behind it has none.
/// Best of five and half the delay, since the fake mouse can wake up late.
#[test]
fn a_send_leaves_the_mouse_time_before_the_next_packet() {
    assert!(PACKET_DELAY >= Duration::from_millis(10));
    let gap = || {
        let (mut commands, commands_mouse) = fake_node("/dev/hidraw-fake-1");
        let (mut replies, _replies_mouse) = fake_node("/dev/hidraw-fake-0");
        let mouse = thread::spawn(move || {
            let mut buf = [0; 128];
            commands_mouse.recv(&mut buf).expect("nothing was written");
            Instant::now()
        });
        let started = Instant::now();
        let got = CorsairNxp::new(&mut commands, &mut replies).send(&reply(&SET));
        let done = Instant::now();
        got.unwrap();
        assert!(done - started >= PACKET_DELAY, "{:?}", done - started);
        done.saturating_duration_since(mouse.join().unwrap())
    };
    let longest = (0..5).map(|_| gap()).max().unwrap();
    assert!(longest >= PACKET_DELAY / 2, "{longest:?} after the write");
}

/// How every write gets checked.
#[test]
fn a_get_after_a_send_reads_as_usual() {
    let (got, requests) = with_mouse(captured(), |mouse| {
        mouse.send(&reply(&SET))?;
        mouse.active_stage()
    });
    assert_eq!(got.unwrap(), 3);
    assert_eq!(
        requests,
        [reply(&SET), get(FIELD_MOUSE, [MOUSE_ACTIVE_STAGE, 0x00])]
    );
}

#[test]
fn a_send_to_an_unplugged_mouse_is_an_error() {
    let (mut commands, commands_mouse) = fake_node("/dev/hidraw-fake-1");
    let (mut replies, _replies_mouse) = fake_node("/dev/hidraw-fake-0");
    drop(commands_mouse);
    let got = CorsairNxp::new(&mut commands, &mut replies).send(&reply(&SET));
    assert!(matches!(got, Err(Error::Io { .. })), "{got:?}");
}

/// A node that takes 10 bytes of a write: a sparse file 10 bytes short of the
/// file size limit. The limit is for the whole test process, and 1 TiB is out
/// of every other test's way.
fn nearly_full_node() -> HidrawDevice {
    const LIMIT: u64 = 1 << 40;
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` outlives both calls.
    unsafe {
        assert_eq!(libc::getrlimit(libc::RLIMIT_FSIZE, &mut limit), 0);
        limit.rlim_cur = limit.rlim_cur.min(LIMIT);
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
    }
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    let name = format!("pipsqueak-corsair-short-{}-{n}", std::process::id());
    let path = std::env::temp_dir().join(name);
    let mut file = File::create_new(&path).unwrap();
    fs::remove_file(&path).unwrap();
    file.seek(SeekFrom::Start(limit.rlim_cur - 10)).unwrap();
    node_from(file.into(), "/dev/hidraw-fake-1")
}

#[test]
fn a_short_write_is_an_error_for_gets_and_sets() {
    let (mut replies, _replies_mouse) = fake_node("/dev/hidraw-fake-0");
    let got = CorsairNxp::new(&mut nearly_full_node(), &mut replies).send(&reply(&SET));
    assert!(matches!(got, Err(Error::Commit(_))), "send: {got:?}");
    let got = CorsairNxp::new(&mut nearly_full_node(), &mut replies).request(&reply(&GET_IDENT));
    assert!(matches!(got, Err(Error::Commit(_))), "request: {got:?}");
}

// ------------------------------------------------------------------- ident ---

#[test]
fn ident_asks_for_the_ident_and_parses_the_answer() {
    let (mut commands, commands_mouse) = fake_node("/dev/hidraw-fake-1");
    let (mut replies, replies_mouse) = fake_node("/dev/hidraw-fake-0");
    let mouse = thread::spawn(move || {
        let mut buf = [0; 128];
        let n = commands_mouse.recv(&mut buf).expect("no command came");
        replies_mouse.send(&reply(&IDENT)).unwrap();
        buf[..n].to_vec()
    });
    let got = CorsairNxp::new(&mut commands, &mut replies).ident();
    let sent = mouse.join().expect("the fake mouse panicked");
    assert_eq!(sent[1..], get(FIELD_IDENT, [0, 0]));
    assert_eq!(got.unwrap(), Ident::parse(&reply(&IDENT)).unwrap());
}

// ----------------------------------------------------------------- getters ---

const ACTIVE_STAGE: [u8; 5] = [0x0e, 0x13, 0x02, 0x00, 0x03];
const STAGE_MASK: [u8; 5] = [0x0e, 0x13, 0x05, 0x00, 0x3f];

/// Every reply `read_into` could want, as captured.
fn captured() -> Vec<Report> {
    let mut replies = vec![reply(&IDENT), reply(&ACTIVE_STAGE), reply(&STAGE_MASK)];
    replies.extend(STAGES.iter().map(|(bytes, ..)| reply(bytes)));
    replies
}

/// [`captured`] with the reply that has the same header swapped for `start`.
fn captured_but(start: &[u8]) -> Vec<Report> {
    let mut replies = captured();
    let old = replies
        .iter_mut()
        .find(|old| old[..HEADER_LEN] == start[..HEADER_LEN])
        .expect("nothing to replace");
    *old = reply(start);
    replies
}

/// Ends a fake mouse's thread.
const STOP: [u8; 1] = [0xff];

/// A mouse holding `held` and silent about the rest. If it `obeys`, a set
/// changes what it holds. Joins to the requests it got.
fn spawn_mouse(
    mut held: Vec<Report>,
    obeys: bool,
    commands: UnixDatagram,
    replies: UnixDatagram,
) -> thread::JoinHandle<Vec<Report>> {
    thread::spawn(move || {
        let mut requests = Vec::new();
        let mut buf = [0; REPORT_LEN + 1];
        while let Ok(n) = commands.recv(&mut buf) {
            if buf[..n] == STOP {
                break;
            }
            let request: Report = buf[1..].try_into().unwrap();
            requests.push(request);
            let about = |r: &&mut Report| r[1..HEADER_LEN] == request[1..HEADER_LEN];
            match (request[0], held.iter_mut().find(about)) {
                (CMD_GET, Some(reply)) => {
                    replies.send(reply).unwrap();
                }
                (CMD_SET, Some(reply)) if obeys => {
                    reply[HEADER_LEN..].copy_from_slice(&request[HEADER_LEN..]);
                }
                _ => {}
            }
        }
        requests
    })
}

/// Runs `call` against a mouse that knows only `replies` and is silent about
/// the rest. Also returns the requests it got.
fn with_mouse<T>(
    replies: Vec<Report>,
    call: impl FnOnce(&mut CorsairNxp<'_>) -> T,
) -> (T, Vec<Report>) {
    let (mut commands, commands_mouse) = fake_node("/dev/hidraw-fake-1");
    let (mut replies_node, replies_mouse) = fake_node("/dev/hidraw-fake-0");
    let mouse = spawn_mouse(replies, false, commands_mouse, replies_mouse);
    let got = call(&mut CorsairNxp::new(&mut commands, &mut replies_node));
    commands.write_output_report(&STOP).unwrap();
    (got, mouse.join().expect("the fake mouse panicked"))
}

#[test]
fn active_stage_is_the_mouses_own_number() {
    let (got, requests) = with_mouse(captured(), |mouse| mouse.active_stage());
    assert_eq!(got.unwrap(), 3);
    assert_eq!(requests, [get(FIELD_MOUSE, [0x02, 0x00])]);
}

#[test]
fn stage_mask_is_the_raw_byte() {
    let (got, requests) = with_mouse(captured(), |mouse| mouse.stage_mask());
    assert_eq!(got.unwrap(), 0x3f);
    assert_eq!(requests, [get(FIELD_MOUSE, [0x05, 0x00])]);
}

#[test]
fn stage_asks_for_that_stage() {
    for (n, (_, dpi, color)) in (0..).zip(STAGES) {
        let (got, requests) = with_mouse(captured(), |mouse| mouse.stage(n));
        let want = Stage {
            x: dpi,
            y: dpi,
            color,
        };
        assert_eq!(got.unwrap(), want, "stage {n}");
        assert_eq!(requests, [get(FIELD_MOUSE, [0xd0 + n, 0x00])]);
    }
}

// --------------------------------------------------------------- read_into ---

/// As probe would build it, before anything is read.
fn blank_device() -> Device {
    let mut device = Device::new(
        ModelId::new(BusType::Usb, 0x1b1c, 0x1b3e),
        "Corsair Scimitar Pro RGB",
        "corsair_nxp",
    );
    device.devnode = Some(PathBuf::from("/dev/hidraw-fake-1"));
    device
}

/// The device after a `read_into` that has to work.
fn read_from(replies: Vec<Report>) -> Device {
    let mut device = blank_device();
    let (got, _) = with_mouse(replies, |mouse| mouse.read_into(&mut device));
    got.expect("read_into");
    device
}

fn resolutions_where(device: &Device, test: impl Fn(&Resolution) -> bool) -> Vec<u32> {
    let resolutions = device.profiles[0].resolutions.iter();
    resolutions.filter(|r| test(r)).map(|r| r.index).collect()
}

#[test]
fn read_into_fills_in_one_active_profile() {
    let device = read_from(captured());
    let [profile] = &device.profiles[..] else {
        panic!("want one profile, got {:?}", device.profiles);
    };
    assert_eq!(profile.index, 0);
    assert!(profile.is_active);
    assert!(!profile.disabled);
    assert_eq!(profile.report_rate, 125);
    assert!(!device.is_dirty(), "nothing is staged");
}

/// Stage 0's 400 isn't there.
#[test]
fn the_resolutions_are_stages_1_to_5() {
    let device = read_from(captured());
    let got: Vec<_> = device.profiles[0]
        .resolutions
        .iter()
        .map(|r| (r.index, r.dpi))
        .collect();
    let want = [(0, 800), (1, 1500), (2, 3000), (3, 6000), (4, 9000)];
    assert_eq!(got, want.map(|(i, dpi)| (i, Dpi::Single(dpi))));
}

/// The mouse says stage 3, which is resolution 2.
#[test]
fn the_active_resolution_is_one_below_the_active_stage() {
    let device = read_from(captured());
    assert_eq!(resolutions_where(&device, |r| r.is_active), [2]);
    assert_eq!(resolutions_where(&device, |r| r.is_default), [2]);
}

/// Made up. Stage 0 has no resolution, so none is active.
#[test]
fn on_stage_0_no_resolution_is_active() {
    let device = read_from(captured_but(&[0x0e, 0x13, 0x02, 0x00, 0x00]));
    assert_eq!(device.profiles[0].resolutions.len(), 5);
    assert_eq!(resolutions_where(&device, |r| r.is_active), []);
}

#[test]
fn every_captured_stage_is_enabled() {
    let device = read_from(captured());
    assert_eq!(resolutions_where(&device, |r| r.is_disabled), []);
}

/// Made up: stages 0, 1 and 4 on. Off by one, it gives a different answer.
#[test]
fn a_stage_missing_from_the_mask_is_a_disabled_resolution() {
    let device = read_from(captured_but(&[0x0e, 0x13, 0x05, 0x00, 0b01_0011]));
    assert_eq!(resolutions_where(&device, |r| r.is_disabled), [1, 2, 4]);
}

/// Made up, like the one in `x_and_y_are_read_separately`.
#[test]
fn a_stage_with_two_dpis_is_separate() {
    let device = read_from(captured_but(&[
        0x0e, 0x13, 0xd2, 0x00, 0x01, 0x20, 0x03, 0x40, 0x06, 0xff, 0xff, 0xff,
    ]));
    let resolutions = &device.profiles[0].resolutions;
    assert_eq!(resolutions[1].dpi, Dpi::Separate { x: 800, y: 1600 });
    assert_eq!(resolutions[0].dpi, Dpi::Single(800));
}

/// `commit` can't write a rate or the mask yet. Those stay off the menu.
#[test]
fn dpis_are_offered_but_not_rates_or_disabling() {
    let device = read_from(captured());
    let profile = &device.profiles[0];
    assert_eq!(profile.report_rates, [125]);
    let range: Vec<u32> = (100..=16000).step_by(100).collect();
    for r in &profile.resolutions {
        assert_eq!(r.dpis, range, "resolution {}", r.index);
        assert!(!r.caps.disable, "resolution {}", r.index);
    }
}

/// Made up: stage 2 at 850, as another tool could leave it. Still ascending.
#[test]
fn a_dpi_between_the_steps_is_offered_too() {
    let device = read_from(captured_but(&[
        0x0e, 0x13, 0xd2, 0x00, 0x00, 0x52, 0x03, 0x52, 0x03, 0xff, 0xff, 0xff,
    ]));
    let mut want: Vec<u32> = (100..=16000).step_by(100).collect();
    want.insert(8, 850);
    let resolutions = &device.profiles[0].resolutions;
    assert_eq!(resolutions[1].dpis, want);
    assert!(!resolutions[0].dpis.contains(&850));
}

#[test]
fn the_firmware_version_is_bcd() {
    assert_eq!(read_from(captured()).firmware_version, "3.14");
    // Made up: 3.05, which isn't 3.5.
    let mut ident = IDENT;
    ident[IDENT_FIRMWARE] = 0x05;
    let device = read_from(captured_but(&ident));
    assert_eq!(device.firmware_version, "3.05");
}

/// The saved bank's DPIs are mangled.
#[test]
fn read_into_only_gets_and_only_from_the_live_bank() {
    let mut device = blank_device();
    let (got, requests) = with_mouse(captured(), |mouse| mouse.read_into(&mut device));
    got.unwrap();
    assert!(!requests.is_empty());
    for request in requests {
        assert_eq!(request[0], CMD_GET, "{request:02x?}");
        assert_eq!(request[3], BANK_LIVE, "{request:02x?}");
    }
}

/// Reload: what was there is replaced, staged changes and all.
#[test]
fn a_second_read_replaces_the_first() {
    let mut device = read_from(captured());
    device.profiles[0].report_rate = 1000;
    device.profiles[0].is_dirty = true;
    device.profiles[0].resolutions[0].dpi = Dpi::Single(100);
    device.profiles[0].resolutions[0].is_dirty = true;

    let (got, _) = with_mouse(captured(), |mouse| mouse.read_into(&mut device));

    got.unwrap();
    assert_eq!(
        format!("{device:?}"),
        format!("{:?}", read_from(captured()))
    );
}

#[test]
fn read_into_keeps_the_device_identity() {
    let (got, want) = (read_from(captured()), blank_device());
    assert_eq!(got.name, want.name);
    assert_eq!(got.driver, want.driver);
    assert_eq!(got.devnode, want.devnode);
    assert_eq!((got.model.vendor, got.model.product), (0x1b1c, 0x1b3e));
}

/// One reply missing each time. `Device` has no `PartialEq`, hence `Debug`.
/// Threads, because each waits out a real timeout.
#[test]
fn a_failed_read_changes_nothing() {
    // Not stage 0: `read_into` has no need to ask for it.
    let needed = captured()
        .into_iter()
        .filter(|r| r[..HEADER_LEN] != STAGES[0].0[..HEADER_LEN]);
    thread::scope(|scope| {
        for silent in needed {
            scope.spawn(move || {
                let mut device = blank_device();
                device.firmware_version = "old".to_string();
                device.profiles.push(Profile::new(7));
                let before = format!("{device:?}");
                let mut replies = captured();
                replies.retain(|r| *r != silent);

                let (got, _) = with_mouse(replies, |mouse| mouse.read_into(&mut device));

                let header = &silent[..HEADER_LEN];
                assert!(
                    matches!(got, Err(Error::Timeout { .. })),
                    "{header:02x?}: {got:?}"
                );
                assert_eq!(format!("{device:?}"), before, "{header:02x?}");
            });
        }
    });
}

// ------------------------------------------------------------------ commit ---
//
// The fake mouse remembers sets, as the real one does.

/// Commits to a mouse holding `held`. It ignores sets unless `obeys`. Returns
/// the sets it got, in order.
fn commit_to(held: Vec<Report>, obeys: bool, device: &mut Device) -> (Result<()>, Vec<Report>) {
    let (mut commands, commands_mouse) = fake_node("/dev/hidraw-fake-1");
    let (replies, replies_mouse) = fake_node("/dev/hidraw-fake-0");
    let mouse = spawn_mouse(held, obeys, commands_mouse, replies_mouse);
    let mut backend = CorsairNxpBackend { replies };
    let got = backend.commit(device, &mut commands);
    commands.write_output_report(&STOP).unwrap();
    let mut sets = mouse.join().expect("the fake mouse panicked");
    sets.retain(|request| request[0] != CMD_GET);
    (got, sets)
}

fn set_dpi(device: &mut Device, resolution: usize, dpi: u32) {
    let resolution = &mut device.profiles[0].resolutions[resolution];
    resolution.set_dpi(Dpi::Single(dpi)).expect("set_dpi");
}

/// The set for `stage` with its captured colour.
fn stage_set(stage: u8, x: u16, y: u16) -> Report {
    let color = STAGES[usize::from(stage)].2;
    set_stage(stage, &Stage { x, y, color }).unwrap()
}

#[test]
fn a_commit_with_nothing_staged_sends_nothing() {
    for mut device in [read_from(captured()), blank_device()] {
        let (got, sets) = commit_to(captured(), true, &mut device);
        assert!(got.is_ok(), "{got:?}");
        assert!(sets.is_empty(), "{sets:02x?}");
    }
}

/// One set and no more: not the other stages, nor the active one.
#[test]
fn a_new_dpi_is_written_to_its_own_stage() {
    for (resolution, stage) in (0..5).zip(1..) {
        let mut device = read_from(captured());
        set_dpi(&mut device, resolution, 1200);
        let (got, sets) = commit_to(captured(), true, &mut device);
        assert!(got.is_ok(), "resolution {resolution}: {got:?}");
        assert_eq!(sets, [stage_set(stage, 1200, 1200)]);
        assert!(!device.is_dirty(), "resolution {resolution}");
    }
}

/// Made up: stage 2's light isn't what it was at probe.
#[test]
fn a_new_dpi_keeps_the_color_the_mouse_has_now() {
    let mut device = read_from(captured());
    set_dpi(&mut device, 1, 1200);
    let held = captured_but(&[
        0x0e, 0x13, 0xd2, 0x00, 0x00, 0xdc, 0x05, 0xdc, 0x05, 0x11, 0x22, 0x33,
    ]);
    let (got, sets) = commit_to(held, true, &mut device);
    assert!(got.is_ok(), "{got:?}");
    let want = Stage {
        x: 1200,
        y: 1200,
        color: Color::new(0x11, 0x22, 0x33),
    };
    assert_eq!(sets, [set_stage(2, &want).unwrap()]);
}

/// Someone pressed the DPI button since the last read.
#[test]
fn a_new_dpi_leaves_the_active_stage_where_the_mouse_has_it() {
    let mut device = read_from(captured());
    set_dpi(&mut device, 0, 1200);
    let held = captured_but(&[0x0e, 0x13, 0x02, 0x00, 0x05]);
    let (got, sets) = commit_to(held, true, &mut device);
    assert!(got.is_ok(), "{got:?}");
    assert_eq!(sets, [stage_set(1, 1200, 1200)]);
}

#[test]
fn every_new_dpi_is_written() {
    let mut device = read_from(captured());
    set_dpi(&mut device, 0, 1200);
    set_dpi(&mut device, 4, 16000);
    let (got, mut sets) = commit_to(captured(), true, &mut device);
    assert!(got.is_ok(), "{got:?}");
    sets.sort();
    assert_eq!(sets, [stage_set(1, 1200, 1200), stage_set(5, 16000, 16000)]);
}

/// Staged by hand, since `set_dpi` won't split an axis here.
#[test]
fn two_dpis_stay_two() {
    let mut device = read_from(captured());
    let resolution = &mut device.profiles[0].resolutions[2];
    resolution.dpi = Dpi::Separate { x: 800, y: 1600 };
    resolution.is_dirty = true;
    let (got, sets) = commit_to(captured(), true, &mut device);
    assert!(got.is_ok(), "{got:?}");
    assert_eq!(sets, [stage_set(3, 800, 1600)]);
}

#[test]
fn a_new_active_resolution_is_only_a_stage_switch() {
    for (resolution, stage) in [(0, 1), (4, 5)] {
        let mut device = read_from(captured());
        let profile = &mut device.profiles[0];
        profile.set_active_resolution(resolution).unwrap();
        let (got, sets) = commit_to(captured(), true, &mut device);
        assert!(got.is_ok(), "resolution {resolution}: {got:?}");
        assert_eq!(sets, [set_active_stage(stage).unwrap()]);
        assert!(!device.is_dirty(), "resolution {resolution}");
    }
}

/// The other way round, the pointer runs at the old DPI for a moment.
#[test]
fn a_stage_gets_its_dpi_before_the_switch_to_it() {
    let mut device = read_from(captured());
    set_dpi(&mut device, 4, 1200);
    device.profiles[0].set_active_resolution(4).unwrap();
    let (got, sets) = commit_to(captured(), true, &mut device);
    assert!(got.is_ok(), "{got:?}");
    assert_eq!(
        sets,
        [stage_set(5, 1200, 1200), set_active_stage(5).unwrap()]
    );
}

/// 66336 is 800 after a cast to u16.
#[test]
fn a_dpi_the_mouse_cant_take_stops_the_whole_commit() {
    for dpi in [0, 99, 16001, 66336] {
        let mut device = read_from(captured());
        set_dpi(&mut device, 0, 1200);
        let resolution = &mut device.profiles[0].resolutions[4];
        resolution.dpi = Dpi::Single(dpi);
        resolution.is_dirty = true;
        let (got, sets) = commit_to(captured(), true, &mut device);
        assert!(got.is_err(), "{dpi}");
        assert!(sets.is_empty(), "{dpi}: {sets:02x?}");
        assert!(device.is_dirty(), "{dpi}");
    }
}

/// Only a readback tells: the writes themselves succeed.
#[test]
fn a_write_the_mouse_ignores_is_an_error() {
    let mut new_dpi = read_from(captured());
    set_dpi(&mut new_dpi, 0, 1200);
    let mut new_active = read_from(captured());
    new_active.profiles[0].set_active_resolution(0).unwrap();
    for mut device in [new_dpi, new_active] {
        let (got, sets) = commit_to(captured(), false, &mut device);
        assert!(matches!(got, Err(Error::Commit(_))), "{sets:02x?}: {got:?}");
        assert_eq!(sets.len(), 1);
        assert!(device.is_dirty(), "{sets:02x?}");
    }
}

#[test]
fn a_commit_to_a_silent_mouse_is_a_timeout() {
    let mut device = read_from(captured());
    set_dpi(&mut device, 0, 1200);
    let (got, _) = commit_to(vec![], true, &mut device);
    assert!(matches!(got, Err(Error::Timeout { .. })), "{got:?}");
    assert!(device.is_dirty());
}
