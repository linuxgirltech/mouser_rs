//! Unit tests for `driver::keychron`, compiled into it via `#[path]`.
//!
//! Every expected byte string was captured from a real M5 8K (2026-11-29,
//! firmware 1.0.4, wired) by tapping the configurator's WebHID traffic. Where
//! a field was found by diffing two captures, both are here.

use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixDatagram;
use std::time::Duration;

use super::*;
use crate::hid::HidInfo;
use crate::types::{ActionType, BusType, Dpi};

/// Base info on profile 1, 2000 Hz, stage 3 of 5 at 2400, lift-off 2.0 mm.
/// Only the decoded prefix; the rest of the report was zero.
const BASE_INFO_2000HZ: [u8; 20] = [
    0x06, 0x00, 0x32, 0x32, 0x02, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x1e,
    0x05, 0x03, 0x78, 0xe3,
];

/// One click later at 1000 Hz. Only bytes 2 and 3 move.
const BASE_INFO_1000HZ: [u8; 20] = [
    0x06, 0x00, 0x22, 0x22, 0x02, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x1e,
    0x05, 0x03, 0x78, 0xe3,
];

/// Lift-off 2.0 to 1.0 mm. Only byte 15 moves, `1e` to `1d`.
const BASE_INFO_LOD_1MM: [u8; 20] = [
    0x06, 0x00, 0x32, 0x32, 0x02, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x1d,
    0x05, 0x03, 0x78, 0xe3,
];

/// Profile 2. Byte 1 goes `00` to `01`; each profile has its own rate and lift-off.
const BASE_INFO_PROFILE_2: [u8; 20] = [
    0x06, 0x01, 0x22, 0x22, 0x02, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x15,
    0x05, 0x03, 0x78, 0xe3,
];

// 2026-12-05, labelled with kcMark. Active stage 4 (index 3) throughout.

/// All three sensor toggles on, lift-off 2.0 mm. Byte 19 is `e4` now.
const BASE_INFO_DEC05: [u8; 20] = [
    0x06, 0x00, 0x33, 0x33, 0x03, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x1e,
    0x05, 0x03, 0x78, 0xe4,
];

/// "lod -> 0.7 mm": byte 15 `1e` to `1f`.
const BASE_INFO_LOD_07MM: [u8; 20] = [
    0x06, 0x00, 0x33, 0x33, 0x03, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x1f,
    0x05, 0x03, 0x78, 0xe4,
];

/// "ripple -> off": byte 15 `1e` to `1a`.
const BASE_INFO_RIPPLE_OFF: [u8; 20] = [
    0x06, 0x00, 0x33, 0x33, 0x03, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x1a,
    0x05, 0x03, 0x78, 0xe4,
];

/// "angle snap -> off": byte 15 `1e` to `16`.
const BASE_INFO_ANGLE_SNAP_OFF: [u8; 20] = [
    0x06, 0x00, 0x33, 0x33, 0x03, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x16,
    0x05, 0x03, 0x78, 0xe4,
];

/// "motion sync -> off": byte 15 `1e` to `0e`.
const BASE_INFO_MOTION_SYNC_OFF: [u8; 20] = [
    0x06, 0x00, 0x33, 0x33, 0x03, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x0e,
    0x05, 0x03, 0x78, 0xe4,
];

/// After `40 02 02 02 78 05 08 07 60 09 80 0c 88 13 03` (first session that
/// day, unlabelled but unambiguous: the only `40` with count 3).
const BASE_INFO_3_STAGES: [u8; 20] = [
    0x06, 0x00, 0x32, 0x32, 0x02, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x60, 0x09, 0x60, 0x09, 0x1e,
    0x03, 0x03, 0x78, 0xe4,
];

/// `OP_GET_DESCRIPTOR` reply, on `REPORT_SHORT_IN`.
const DESCRIPTOR_REPLY: [u8; 11] = [
    0x02, 0x04, 0x00, 0x34, 0x34, 0x48, 0xd0, 0x04, 0x01, 0x10, 0x04,
];

/// The configurator's `OP_SET_DPI` for stage 3, 2400 to 2450. All 20 bytes.
const SET_DPI_2450: [u8; SHORT_LEN] = [
    0x40, 0x02, 0x02, 0x02, 0x78, 0x05, 0x08, 0x07, 0x92, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x05, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// `OP_SET_POLLING_RATE` for index 2 (1000 Hz).
const SET_POLLING_1000: [u8; SHORT_LEN] = [
    0x41, 0x02, 0x02, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// `OP_SET_PROFILE`, index 1 of 5.
const SET_PROFILE_2: [u8; SHORT_LEN] = [
    0x0e, 0x01, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00,
];

/// Acknowledgement of the DPI write, on `REPORT_SHORT_IN`.
const ACK_SET_DPI: [u8; 8] = [0xe4, 0x00, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00];

/// `OP_GET_BUTTON` reply for button 8: kind 1, code 0x10 (Forward).
const BUTTON_8_REPLY: [u8; 5] = [0x62, 0x08, 0x00, 0x01, 0x10];

// ------------------------------------------------------------- identifying ---

/// Why `CONFIG_USAGE_PAGE` isn't shared with the other drivers.
#[test]
fn the_vendor_page_is_not_the_one_the_other_drivers_use() {
    assert_eq!(CONFIG_USAGE_PAGE, 0xffc1);
    assert_ne!(
        CONFIG_USAGE_PAGE, 0xff00,
        "0xFF00 is the G502's and the C-18's page; this device uses neither"
    );
}

/// A 0xFF00..=0xFFFF range would match two of these and miss the bridge.
#[test]
fn a_vendor_page_range_check_would_be_wrong_here_too() {
    const OBSERVED: [u16; 4] = [0xffc1, 0xff0b, 0xff02, 0x008c];

    let matched: Vec<u16> = OBSERVED
        .iter()
        .copied()
        .filter(|page| (0xff00..=0xffff).contains(page))
        .collect();

    assert_eq!(
        matched,
        vec![0xffc1, 0xff0b, 0xff02],
        "a range test matches three collections, only one of which is the \
         configuration channel"
    );
    assert!(
        !(0xff00..=0xffff).contains(&0x008cu16),
        "and it misses 0x8C, the receiver bridge, altogether"
    );
}

// The five hidraw nodes of one M5 8K, from sysfs `report_descriptor` on the live
// mouse (2026-12-08, fw 1.0.4, wired). Same vid/pid on all five.

/// Pages 0x01 0x09 0x0C, report 1: the boot mouse.
const M5_8K_BOOT_MOUSE: [u8; 81] = [
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01,
    0x29, 0x05, 0x15, 0x00, 0x25, 0x01, 0x95, 0x05, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x03,
    0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10,
    0x95, 0x02, 0x81, 0x06, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06,
    0x05, 0x0c, 0x0a, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xc0,
    0xc0,
];

/// Pages 0x01 0x07 0x08 0x0C, reports 7 and 0x0C: keyboard and consumer keys.
const M5_8K_KEYBOARD: [u8; 85] = [
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x07, 0x75, 0x01, 0x95, 0x08, 0x15, 0x00, 0x25, 0x01,
    0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x81, 0x02, 0x75, 0x01, 0x95, 0x05, 0x05, 0x08, 0x19, 0x01,
    0x29, 0x05, 0x91, 0x02, 0x75, 0x03, 0x95, 0x01, 0x91, 0x03, 0x75, 0x08, 0x95, 0x06, 0x15, 0x00,
    0x26, 0xff, 0x00, 0x05, 0x07, 0x19, 0x00, 0x29, 0xff, 0x81, 0x00, 0xc0, 0x05, 0x0c, 0x09, 0x01,
    0xa1, 0x01, 0x85, 0x0c, 0x75, 0x10, 0x95, 0x01, 0x15, 0x00, 0x26, 0x80, 0x03, 0x19, 0x00, 0x2a,
    0x80, 0x03, 0x81, 0x00, 0xc0,
];

/// Page 0x8C, reports 0xB1/0xB2: the 2.4G receiver bridge.
const M5_8K_BRIDGE: [u8; 37] = [
    0x05, 0x8c, 0x09, 0x01, 0xa1, 0x01, 0x85, 0xb1, 0x09, 0x02, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75,
    0x08, 0x95, 0x20, 0x81, 0x02, 0x85, 0xb2, 0x09, 0x03, 0x95, 0x20, 0x75, 0x08, 0x15, 0x00, 0x26,
    0xff, 0x00, 0x91, 0x02, 0xc0,
];

/// Page 0xFFC1, reports 0xB3..=0xB6: the config channel.
const M5_8K_CONFIG: [u8; 47] = [
    0x06, 0xc1, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x85, 0xb4,
    0x09, 0x02, 0x95, 0x3f, 0x81, 0x02, 0x85, 0xb3, 0x09, 0x03, 0x95, 0x3f, 0x91, 0x02, 0x85, 0xb5,
    0x09, 0x04, 0x95, 0x14, 0x91, 0x02, 0x85, 0xb6, 0x09, 0x07, 0x95, 0x14, 0x81, 0x02, 0xc0,
];

/// Pages 0xFF0B and 0xFF02, reports 0x14 and 0x2A..=0x2D. Unused; note the
/// 4-byte logical min/max (`17 ..`, `27 ..`).
const M5_8K_VENDOR: [u8; 103] = [
    0x06, 0x0b, 0xff, 0x0a, 0x04, 0x01, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95,
    0x3c, 0x85, 0x2a, 0x09, 0x60, 0x82, 0x02, 0x01, 0x09, 0x61, 0x92, 0x02, 0x01, 0x09, 0x62, 0xb2,
    0x02, 0x01, 0x85, 0x2b, 0x09, 0x65, 0xb2, 0x02, 0x01, 0x17, 0x00, 0x00, 0x00, 0x80, 0x27, 0xff,
    0xff, 0xff, 0x7f, 0x75, 0x20, 0x95, 0x04, 0x85, 0x2c, 0x19, 0x66, 0x29, 0x69, 0x81, 0x02, 0x85,
    0x2d, 0x19, 0x8a, 0x29, 0x8d, 0x81, 0x02, 0x19, 0x8e, 0x29, 0x91, 0x91, 0x02, 0xc0, 0x06, 0x02,
    0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x14, 0x19, 0x00, 0x29, 0xff, 0x15, 0x00, 0x26, 0xff, 0x00,
    0x75, 0x08, 0x95, 0x14, 0xb1, 0x02, 0xc0,
];

fn parsed(name: &str, bytes: &[u8]) -> ReportDescriptor {
    ReportDescriptor::parse(bytes).unwrap_or_else(|err| panic!("{name} must parse: {err}"))
}

/// Exactly one of the five. Also proves all five parse, so `?` on the parse
/// can't make a wrong node fail loudly.
#[test]
fn only_the_config_node_of_the_five_is_claimed() {
    let nodes: [(&str, &[u8]); 5] = [
        ("boot mouse", &M5_8K_BOOT_MOUSE),
        ("keyboard", &M5_8K_KEYBOARD),
        ("bridge", &M5_8K_BRIDGE),
        ("config", &M5_8K_CONFIG),
        ("vendor", &M5_8K_VENDOR),
    ];
    for (name, bytes) in nodes {
        let claimed = Keychron::is_config_descriptor(&parsed(name, bytes));
        assert_eq!(claimed, name == "config", "{name}");
    }
}

/// Synthetic: page 0xFFC1 with only report 0xB5. The page alone isn't proof.
#[test]
fn the_config_page_without_report_b3_is_not_claimed() {
    const PAGE_ONLY: [u8; 18] = [
        0x06, 0xc1, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0xb5, 0x09, 0x04, 0x95, 0x14, 0x75, 0x08,
        0x91, 0x02, 0xc0,
    ];
    assert!(!Keychron::is_config_descriptor(&parsed(
        "page only",
        &PAGE_ONLY
    )));
}

/// Synthetic: report 0xB3 on the bridge's page 0x8C. The report alone isn't
/// proof either.
#[test]
fn report_b3_on_another_page_is_not_claimed() {
    const REPORT_ONLY: [u8; 17] = [
        0x05, 0x8c, 0x09, 0x01, 0xa1, 0x01, 0x85, 0xb3, 0x09, 0x03, 0x95, 0x20, 0x75, 0x08, 0x91,
        0x02, 0xc0,
    ];
    assert!(!Keychron::is_config_descriptor(&parsed(
        "report only",
        &REPORT_ONLY
    )));
}

// The M6's three nodes (2026-12-10, fw 1.0.7, wired) and, as a Keychron that
// is never a config node, the Q13 Max keyboard's three (3434:08d0). From sysfs.

/// Pages 0x01 0x09 0x0C, report 1: the boot mouse.
const M6_MOUSE: [u8; 81] = [
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01,
    0x29, 0x05, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x03, 0x95, 0x01,
    0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10,
    0x95, 0x02, 0x81, 0x06, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06,
    0x05, 0x0c, 0x0a, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xc0,
    0xc0,
];

/// Pages 0x01 0x07 0x08 0x0C, reports 2 and 3: keyboard and consumer keys.
const M6_KEYBOARD: [u8; 92] = [
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x02, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00,
    0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01, 0x95, 0x05,
    0x75, 0x01, 0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x91, 0x02, 0x95, 0x01, 0x75, 0x03, 0x91, 0x01,
    0x95, 0x06, 0x75, 0x08, 0x15, 0x00, 0x26, 0xf1, 0x00, 0x05, 0x07, 0x19, 0x00, 0x2a, 0xf1, 0x00,
    0x81, 0x00, 0xc0, 0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x03, 0x75, 0x10, 0x95, 0x01, 0x15,
    0x01, 0x26, 0x8c, 0x03, 0x19, 0x01, 0x2a, 0x8c, 0x03, 0x81, 0x00, 0xc0,
];

/// Page 0x8C: B1 in, B2 out, feature 0x51 (20), 0x52 (64), 0x53 (1000),
/// input 0x54. The config channel; B1/B2 are the same IDs as the M5 8K's bridge.
const M6_CONFIG: [u8; 115] = [
    0x05, 0x8c, 0x09, 0x01, 0xa1, 0x01, 0x85, 0xb1, 0x09, 0x02, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75,
    0x08, 0x95, 0x20, 0x81, 0x02, 0x85, 0xb2, 0x09, 0x03, 0x95, 0x20, 0x75, 0x08, 0x15, 0x00, 0x26,
    0xff, 0x00, 0x91, 0x02, 0x85, 0x51, 0x09, 0x04, 0x15, 0x00, 0x26, 0xff, 0x00, 0x19, 0x01, 0x2a,
    0xff, 0x00, 0x75, 0x08, 0x96, 0x14, 0x00, 0xb1, 0x02, 0x85, 0x52, 0x09, 0x05, 0x15, 0x00, 0x26,
    0xff, 0x00, 0x19, 0x01, 0x2a, 0xff, 0x00, 0x75, 0x08, 0x96, 0x40, 0x00, 0xb1, 0x02, 0x85, 0x53,
    0x09, 0x06, 0x15, 0x00, 0x26, 0xff, 0x00, 0x19, 0x01, 0x2a, 0x40, 0x00, 0x75, 0x08, 0x96, 0xe8,
    0x03, 0xb1, 0x02, 0x85, 0x54, 0x15, 0x00, 0x26, 0xff, 0x00, 0x09, 0x07, 0x75, 0x08, 0x95, 0x14,
    0x81, 0x02, 0xc0,
];

/// Pages 0x01 0x07 0x08, unnumbered: boot keyboard.
const Q13_MAX_KEYBOARD: [u8; 68] = [
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00, 0x25, 0x01,
    0x95, 0x08, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01, 0x05, 0x07, 0x19, 0x00,
    0x29, 0xff, 0x15, 0x00, 0x26, 0xff, 0x00, 0x95, 0x06, 0x75, 0x08, 0x81, 0x00, 0x05, 0x08, 0x19,
    0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01, 0x95, 0x05, 0x75, 0x01, 0x91, 0x02, 0x95, 0x01, 0x75,
    0x03, 0x91, 0x01, 0xc0,
];

/// Page 0xFF60, unnumbered: VIA raw HID.
const Q13_MAX_VIA: [u8; 34] = [
    0x06, 0x60, 0xff, 0x09, 0x61, 0xa1, 0x01, 0x09, 0x62, 0x15, 0x00, 0x26, 0xff, 0x00, 0x95, 0x20,
    0x75, 0x08, 0x81, 0x02, 0x09, 0x63, 0x15, 0x00, 0x26, 0xff, 0x00, 0x95, 0x20, 0x75, 0x08, 0x91,
    0x02, 0xc0,
];

/// Pages 0x01 0x09 0x0C 0x07 0x08, reports 2 3 4 6: mouse, consumer, NKRO.
const Q13_MAX_COMBO: [u8; 182] = [
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x02, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01,
    0x29, 0x08, 0x15, 0x00, 0x25, 0x01, 0x95, 0x08, 0x75, 0x01, 0x81, 0x02, 0x05, 0x01, 0x09, 0x30,
    0x09, 0x31, 0x15, 0x81, 0x25, 0x7f, 0x95, 0x02, 0x75, 0x08, 0x81, 0x06, 0x09, 0x38, 0x15, 0x81,
    0x25, 0x7f, 0x95, 0x01, 0x75, 0x08, 0x81, 0x06, 0x05, 0x0c, 0x0a, 0x38, 0x02, 0x15, 0x81, 0x25,
    0x7f, 0x95, 0x01, 0x75, 0x08, 0x81, 0x06, 0xc0, 0xc0, 0x05, 0x01, 0x09, 0x80, 0xa1, 0x01, 0x85,
    0x03, 0x19, 0x01, 0x2a, 0xb7, 0x00, 0x15, 0x01, 0x26, 0xb7, 0x00, 0x95, 0x01, 0x75, 0x10, 0x81,
    0x00, 0xc0, 0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x04, 0x19, 0x01, 0x2a, 0xa0, 0x02, 0x15,
    0x01, 0x26, 0xa0, 0x02, 0x95, 0x01, 0x75, 0x10, 0x81, 0x00, 0xc0, 0x05, 0x01, 0x09, 0x06, 0xa1,
    0x01, 0x85, 0x06, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00, 0x25, 0x01, 0x95, 0x08, 0x75,
    0x01, 0x81, 0x02, 0x05, 0x07, 0x19, 0x00, 0x29, 0xef, 0x15, 0x00, 0x25, 0x01, 0x95, 0xf0, 0x75,
    0x01, 0x81, 0x02, 0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x95, 0x05, 0x75, 0x01, 0x91, 0x02, 0x95,
    0x01, 0x75, 0x03, 0x91, 0x01, 0xc0,
];

/// The M5 8K's five: only the config node, and it's the 8K dialect.
#[test]
fn config_dialect_finds_the_8k_node_among_the_m5s_five() {
    let nodes: [(&str, &[u8], Option<Dialect>); 5] = [
        ("boot mouse", &M5_8K_BOOT_MOUSE, None),
        ("keyboard", &M5_8K_KEYBOARD, None),
        ("bridge", &M5_8K_BRIDGE, None),
        ("config", &M5_8K_CONFIG, Some(Dialect::EightK)),
        ("vendor", &M5_8K_VENDOR, None),
    ];
    for (name, bytes, expected) in nodes {
        assert_eq!(
            Keychron::config_dialect(&parsed(name, bytes)),
            expected,
            "M5 8K {name}"
        );
    }
}

/// The M6's three: only the config node, and it's the 1K dialect.
#[test]
fn config_dialect_finds_the_1k_node_among_the_m6s_three() {
    let nodes: [(&str, &[u8], Option<Dialect>); 3] = [
        ("boot mouse", &M6_MOUSE, None),
        ("keyboard", &M6_KEYBOARD, None),
        ("config", &M6_CONFIG, Some(Dialect::OneK)),
    ];
    for (name, bytes, expected) in nodes {
        assert_eq!(
            Keychron::config_dialect(&parsed(name, bytes)),
            expected,
            "M6 {name}"
        );
    }
}

/// The near miss: page 0x8C with B1/B2, like the M6's config node, but no
/// 0x51. A page-only 1K check claims it, and then sends 1K commands to an
/// 8K mouse's radio bridge.
#[test]
fn the_m5s_bridge_is_not_a_1k_node() {
    let bridge = parsed("M5 8K bridge", &M5_8K_BRIDGE);
    assert!(
        bridge.has_usage_page(0x008c),
        "precondition: same page as the M6's"
    );
    assert_eq!(Keychron::config_dialect(&bridge), None);
}

/// Another Keychron on the same machine. Nothing on 0x8C or 0xFFC1.
#[test]
fn a_keychron_keyboards_nodes_are_never_claimed() {
    let nodes: [(&str, &[u8]); 3] = [
        ("keyboard", &Q13_MAX_KEYBOARD),
        ("VIA", &Q13_MAX_VIA),
        ("combo", &Q13_MAX_COMBO),
    ];
    for (name, bytes) in nodes {
        assert_eq!(
            Keychron::config_dialect(&parsed(name, bytes)),
            None,
            "Q13 Max {name}"
        );
    }
}

/// Synthetic: each half of each rule alone. 0xFFC1 without B3, B3 on 0x8C,
/// 0x8C with only B1/B2 and 0x52, and 0x51 on a page that isn't 0x8C.
#[test]
fn half_a_rule_is_no_dialect() {
    let cases: [(&str, &[u8]); 4] = [
        (
            "0xFFC1, only B5",
            &[
                0x06, 0xc1, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0xb5, 0x09, 0x04, 0x95, 0x14, 0x75,
                0x08, 0x91, 0x02, 0xc0,
            ],
        ),
        (
            "B3 on 0x8C",
            &[
                0x05, 0x8c, 0x09, 0x01, 0xa1, 0x01, 0x85, 0xb3, 0x09, 0x03, 0x95, 0x20, 0x75, 0x08,
                0x91, 0x02, 0xc0,
            ],
        ),
        (
            "0x8C, 0x52 but no 0x51",
            &[
                0x05, 0x8c, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x52, 0x09, 0x05, 0x95, 0x40, 0x75, 0x08,
                0xb1, 0x02, 0xc0,
            ],
        ),
        (
            "0x51 on 0xFF00",
            &[
                0x06, 0x00, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x51, 0x09, 0x04, 0x95, 0x14, 0x75,
                0x08, 0xb1, 0x02, 0xc0,
            ],
        ),
    ];
    for (name, bytes) in cases {
        assert_eq!(
            Keychron::config_dialect(&parsed(name, bytes)),
            None,
            "{name}"
        );
    }
}

// ------------------------------------------------------------------ channel ---

/// Against the real descriptor: `85 b3 .. 95 3f`, `85 b4`, `85 b5 .. 95 14`, `85 b6`.
#[test]
fn channel_report_ids_and_lengths_match_the_descriptor() {
    assert_eq!(Channel::Long.out_report(), 0xb3);
    assert_eq!(Channel::Long.in_report(), 0xb4);
    assert_eq!(Channel::Long.payload_len(), 63);

    assert_eq!(Channel::Short.out_report(), 0xb5);
    assert_eq!(Channel::Short.in_report(), 0xb6);
    assert_eq!(Channel::Short.payload_len(), 20);
}

/// `95 3f` is 63, `95 14` is 20: the report ID isn't payload.
#[test]
fn payload_lengths_exclude_the_report_id() {
    assert_eq!(LONG_LEN, 0x3f);
    assert_eq!(SHORT_LEN, 0x14);
}

// ------------------------------------------------------------- capabilities ---

/// Indexed by wire value, so the position matters as much as the value.
#[test]
fn report_rates_are_indexed_by_their_wire_value() {
    assert_eq!(REPORT_RATES, [125, 500, 1000, 2000, 4000, 8000]);

    // The capture: index 2 was written and the device reported 1000 Hz.
    assert_eq!(REPORT_RATES[2], 1000);
    // And the ceiling this device exists to exercise.
    assert_eq!(REPORT_RATES[5], 8000);
}

/// Not the C-18's list; a shared table would be wrong for both.
#[test]
fn the_rate_table_is_not_the_c18s() {
    assert!(
        !REPORT_RATES.contains(&250),
        "250 Hz is a C-18 rate; this device does not offer it"
    );
    assert!(
        REPORT_RATES.iter().any(|&hz| hz > 1000),
        "this device is the reason a 1000 Hz ceiling assumption breaks"
    );
}

#[test]
fn dpi_bounds_are_a_whole_number_of_steps() {
    assert_eq!(DPI_MIN, 50);
    assert_eq!(DPI_MAX, 26_000);
    assert_eq!(DPI_STEP, 50);
    assert_eq!(DPI_MIN % DPI_STEP, 0);
    assert_eq!(DPI_MAX % DPI_STEP, 0);
}

// ------------------------------------------------------------------ dialect ---

#[test]
fn only_the_observed_dialect_is_supported() {
    assert!(Dialect::EightK.check_supported().is_ok());

    for dialect in [Dialect::OneK, Dialect::FourK, Dialect::EightKNordic] {
        let err = dialect
            .check_supported()
            .expect_err("only the 8k dialect has been observed");
        assert!(
            matches!(err, Error::Unsupported(_)),
            "{dialect:?} should be Unsupported, got {err:?}"
        );
    }
}

// ------------------------------------------------------------------ request ---

/// The DPI write, byte for byte as the configurator sent it.
#[test]
fn a_dpi_request_serialises_to_the_captured_bytes() {
    let request = Request::new(
        Channel::Short,
        OP_SET_DPI,
        // active index ×3, then five little-endian u16 levels, then the count
        &[
            0x02, 0x02, 0x02, 0x78, 0x05, 0x08, 0x07, 0x92, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x05,
        ],
    )
    .expect("fourteen args fit a twenty-byte payload");

    assert_eq!(request.to_bytes(), SET_DPI_2450.to_vec());
}

#[test]
fn a_polling_request_serialises_to_the_captured_bytes() {
    let request = Request::new(
        Channel::Short,
        OP_SET_POLLING_RATE,
        &[0x02, 0x02, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06],
    )
    .expect("nine args fit");

    assert_eq!(request.to_bytes(), SET_POLLING_1000.to_vec());
}

#[test]
fn a_profile_request_serialises_to_the_captured_bytes() {
    let request =
        Request::new(Channel::Short, OP_SET_PROFILE, &[0x01, 0x05]).expect("two args fit");

    assert_eq!(request.to_bytes(), SET_PROFILE_2.to_vec());
}

/// The payload is zero-padded to the full channel length, not sent short.
#[test]
fn a_request_is_padded_to_its_channel_length() {
    let short = Request::new(Channel::Short, OP_GET_DESCRIPTOR, &[]).expect("no args");
    assert_eq!(short.to_bytes().len(), SHORT_LEN);

    let long = Request::new(Channel::Long, OP_GET_BASE_INFO, &[0x00]).expect("one arg");
    assert_eq!(long.to_bytes().len(), LONG_LEN);
}

/// A truncated command would be accepted and misread, so reject it up front.
#[test]
fn args_that_do_not_fit_are_rejected() {
    let too_many = vec![0u8; SHORT_LEN];
    assert!(
        Request::new(Channel::Short, OP_SET_DPI, &too_many).is_err(),
        "{SHORT_LEN} args plus an opcode cannot fit a {SHORT_LEN}-byte payload"
    );

    let exactly_full = vec![0u8; SHORT_LEN - 1];
    assert!(
        Request::new(Channel::Short, OP_SET_DPI, &exactly_full).is_ok(),
        "one less must fit exactly"
    );
}

// ----------------------------------------------------------------- matching ---

#[test]
fn an_ack_is_recognised_by_marker_status_and_opcode() {
    assert!(is_ack_for(&ACK_SET_DPI, OP_SET_DPI));
    assert!(
        !is_ack_for(&ACK_SET_DPI, OP_SET_POLLING_RATE),
        "wrong opcode"
    );

    let mut not_an_ack = ACK_SET_DPI;
    not_an_ack[0] = 0x40;
    assert!(!is_ack_for(&not_an_ack, OP_SET_DPI), "missing the marker");
}

/// A non-zero status is a failure, not an applied write.
#[test]
fn an_ack_with_a_nonzero_status_is_not_an_ack() {
    let mut failed = ACK_SET_DPI;
    failed[1] = 0x01;

    assert!(
        !is_ack_for(&failed, OP_SET_DPI),
        "status {:#04x} is not success",
        failed[1]
    );
}

/// Button replies interleave, so the opcode alone isn't enough.
#[test]
fn button_replies_are_matched_on_the_index_as_well_as_the_opcode() {
    let for_8 = Request::new(Channel::Long, OP_GET_BUTTON, &[0x08]).expect("one arg");
    let for_9 = Request::new(Channel::Long, OP_GET_BUTTON, &[0x09]).expect("one arg");

    assert!(is_reply_to(&BUTTON_8_REPLY, &for_8));
    assert!(
        !is_reply_to(&BUTTON_8_REPLY, &for_9),
        "button 8's reply must not satisfy a query for button 9"
    );
}

/// Byte 1 is only an echoed index for the button opcodes. `OP_GET_DESCRIPTOR`
/// has no args and answers `02 04 ..`, where `04` is data, so comparing byte 1
/// to `args[0]` everywhere would reject it.
#[test]
fn a_reply_to_an_argless_request_matches_on_the_opcode_alone() {
    let descriptor = Request::new(Channel::Short, OP_GET_DESCRIPTOR, &[]).expect("no args");

    assert_eq!(DESCRIPTOR_REPLY[1], 0x04, "byte 1 is data, not an index");
    assert!(
        descriptor.args.is_empty(),
        "the point of this test is that the request has no args"
    );
    assert!(
        is_reply_to(&DESCRIPTOR_REPLY, &descriptor),
        "an argless request must match on the opcode alone"
    );
}

/// A truncated reply must not match or panic. One-byte reads happen.
#[test]
fn a_truncated_button_reply_does_not_match() {
    let for_8 = Request::new(Channel::Long, OP_GET_BUTTON, &[0x08]).expect("one arg");

    assert!(!is_reply_to(&[], &for_8), "an empty reply");
    assert!(
        !is_reply_to(&BUTTON_8_REPLY[..1], &for_8),
        "the opcode alone is not enough for an indexed opcode"
    );
}

#[test]
fn a_reply_to_a_different_opcode_does_not_match() {
    let base_info = Request::new(Channel::Long, OP_GET_BASE_INFO, &[0x00]).expect("one arg");

    assert!(!is_reply_to(&BUTTON_8_REPLY, &base_info));
    assert!(is_reply_to(&BASE_INFO_2000HZ, &base_info));
}

// ---------------------------------------------------------------- base info ---

#[test]
fn base_info_decodes_the_reference_capture() {
    let info = BaseInfo::parse(&BASE_INFO_2000HZ).expect("the reference capture");

    assert_eq!(info.active_profile, 0);
    assert_eq!(info.active_dpi, 2);
    assert_eq!(info.dpi, [1400, 1800, 2400, 3200, 5000]);
    assert_eq!(info.lift_off, 2);
    assert_eq!(REPORT_RATES[usize::from(info.polling_wired)], 2000);
    assert_eq!(REPORT_RATES[usize::from(info.polling_wireless)], 2000);
}

/// Little-endian: `78 05` backwards is 30725, which no one would pick.
#[test]
fn dpi_values_are_little_endian() {
    let info = BaseInfo::parse(&BASE_INFO_2000HZ).expect("parse");

    assert_eq!(info.dpi[0], 0x0578);
    assert_ne!(info.dpi[0], 0x7805, "big-endian would give 30725");
    assert_eq!(info.dpi[4], 5000);
}

/// One click of polling rate, and only the two polling bytes move. That's the
/// evidence for the position and the high nibble.
#[test]
fn only_the_polling_bytes_change_when_the_rate_changes() {
    let differing: Vec<usize> = (0..BASE_INFO_2000HZ.len())
        .filter(|&i| BASE_INFO_2000HZ[i] != BASE_INFO_1000HZ[i])
        .collect();
    assert_eq!(differing, vec![INFO_POLLING_WIRED, INFO_POLLING_WIRELESS]);

    let slow = BaseInfo::parse(&BASE_INFO_1000HZ).expect("parse");
    assert_eq!(REPORT_RATES[usize::from(slow.polling_wired)], 1000);
}

/// Same for lift-off: `1e` to `1d`, low two bits only.
#[test]
fn only_the_sensor_byte_changes_when_lift_off_changes() {
    let differing: Vec<usize> = (0..BASE_INFO_2000HZ.len())
        .filter(|&i| BASE_INFO_2000HZ[i] != BASE_INFO_LOD_1MM[i])
        .collect();
    assert_eq!(differing, vec![INFO_SENSOR]);

    let near = BaseInfo::parse(&BASE_INFO_LOD_1MM).expect("parse");
    assert_eq!(
        LIFT_OFF_DISTANCES_UM[usize::from(near.lift_off)],
        Some(1000)
    );

    let far = BaseInfo::parse(&BASE_INFO_2000HZ).expect("parse");
    assert_eq!(LIFT_OFF_DISTANCES_UM[usize::from(far.lift_off)], Some(2000));

    // The sensor flags ride in the same byte and must survive the change.
    assert_eq!(near.sensor_flags, far.sensor_flags);
}

#[test]
fn the_active_profile_is_read_from_byte_one() {
    assert_eq!(
        BaseInfo::parse(&BASE_INFO_2000HZ).unwrap().active_profile,
        0
    );
    assert_eq!(
        BaseInfo::parse(&BASE_INFO_PROFILE_2)
            .unwrap()
            .active_profile,
        1
    );
}

/// A short read must not look like profile 0, 125 Hz, no DPI stages.
#[test]
fn a_truncated_base_info_is_an_error_not_zeros() {
    for len in 0..BASE_INFO_2000HZ.len().min(INFO_SENSOR + 1) {
        assert!(
            BaseInfo::parse(&BASE_INFO_2000HZ[..len]).is_err(),
            "{len} bytes is too short to hold every field, but parsed"
        );
    }
}

/// Recorded, not decoded. A different value later is news, not a regression.
/// Byte 19 already moved (`e3` to `e4`), so it isn't pinned here.
#[test]
fn the_undecoded_bytes_are_what_was_observed() {
    assert_eq!(INFO_UNDECODED, [0x03, 0x78]);
    assert_eq!(BASE_INFO_2000HZ[17..19], [0x03, 0x78]);
    assert_eq!(BASE_INFO_DEC05[17..19], [0x03, 0x78]);
}

/// 0.7 mm is wire value 3, not 0. The old `[700, 1000, 2000]` table put it at
/// 0 and would have indexed past the end on this capture.
#[test]
fn lift_off_0_7mm_is_wire_value_three() {
    let differing: Vec<usize> = (0..BASE_INFO_DEC05.len())
        .filter(|&i| BASE_INFO_DEC05[i] != BASE_INFO_LOD_07MM[i])
        .collect();
    assert_eq!(differing, vec![15]);

    let info = BaseInfo::parse(&BASE_INFO_LOD_07MM).expect("parse");
    assert_eq!(info.lift_off, 3);
    assert_eq!(LIFT_OFF_DISTANCES_UM[3], Some(700));
}

/// One entry for every value two bits can hold, so no decoded index panics.
#[test]
fn every_lift_off_wire_value_has_an_entry() {
    assert_eq!(LIFT_OFF_DISTANCES_UM.len(), 4);
    assert_eq!(LIFT_OFF_DISTANCES_UM[0], None, "0 has never been seen");
}

/// Each toggle switched off on its own, from all three on (`1e`).
#[test]
fn each_sensor_toggle_is_one_bit_of_byte_15() {
    let on = BaseInfo::parse(&BASE_INFO_DEC05).expect("parse");
    assert_eq!(on.sensor_flags, 0b111);

    for (bytes, flags, cleared, name) in [
        (
            BASE_INFO_RIPPLE_OFF,
            0b110,
            SENSOR_RIPPLE_CONTROL,
            "ripple control",
        ),
        (
            BASE_INFO_ANGLE_SNAP_OFF,
            0b101,
            SENSOR_ANGLE_SNAP,
            "angle snap",
        ),
        (
            BASE_INFO_MOTION_SYNC_OFF,
            0b011,
            SENSOR_MOTION_SYNC,
            "motion sync",
        ),
    ] {
        let info = BaseInfo::parse(&bytes).expect("parse");
        assert_eq!(info.sensor_flags, flags, "{name} off");
        assert_eq!(
            info.sensor_flags & cleared,
            0,
            "{name}'s constant names the wrong bit"
        );
        assert_eq!(info.lift_off, 2, "{name} moved the lift-off bits");
    }
}

/// Three stages written: byte 16 drops to 3 and the device fills the unused
/// slots with the last used level, whatever was sent for them.
#[test]
fn byte_16_is_the_stage_count() {
    assert_eq!(BASE_INFO_2000HZ[16], 0x05);
    assert_eq!(BASE_INFO_3_STAGES[16], 0x03);
    assert_eq!(INFO_DPI_COUNT, 16);

    let info = BaseInfo::parse(&BASE_INFO_3_STAGES).expect("parse");
    assert_eq!(info.dpi, [1400, 1800, 2400, 2400, 2400]);
}

/// Hypothesis, two values so far. If a capture breaks this, fix the doc on
/// `INFO_POLLING_WIRED`, not the parser.
#[test]
fn the_polling_low_nibble_has_matched_the_active_stage() {
    for bytes in [BASE_INFO_2000HZ, BASE_INFO_PROFILE_2, BASE_INFO_DEC05] {
        assert_eq!(bytes[2] & 0x0f, bytes[4], "{bytes:02x?}");
    }
}

// --------------------------------------------------------------- descriptor ---

#[test]
fn the_descriptor_decodes_the_reference_capture() {
    let desc = Descriptor::parse(&DESCRIPTOR_REPLY).expect("the reference capture");

    assert_eq!(desc.protocol, 4);
    assert_eq!(desc.vendor, 0x3434);
    assert_eq!(desc.product, 0xd048);
    assert_eq!(desc.firmware, (1, 0, 4));
}

/// `OP_GET_VERSION` said `"1.0.4"` in the same session; the packed form must agree.
#[test]
fn the_packed_firmware_version_agrees_with_the_ascii_one() {
    let desc = Descriptor::parse(&DESCRIPTOR_REPLY).expect("parse");
    let (major, minor, patch) = desc.firmware;

    assert_eq!(format!("{major}.{minor}.{patch}"), "1.0.4");
}

/// Must match `devices/keychron-m5-8k.device`.
#[test]
fn the_descriptor_ids_match_the_shipped_device_file() {
    let desc = Descriptor::parse(&DESCRIPTOR_REPLY).expect("parse");

    assert_eq!((desc.vendor, desc.product), (0x3434, 0xd048));
}

/// Synthetic, not captured: the reference capture's minor is 0, so it can't
/// tell a masked patch from an unmasked one. Byte 7 `0x04` -> `0x14` is 1.1.4.
#[test]
fn the_patch_is_the_low_nibble_only() {
    let mut reply = DESCRIPTOR_REPLY;
    reply[7] = 0x14;

    let desc = Descriptor::parse(&reply).expect("parse");

    assert_eq!(
        desc.firmware,
        (1, 1, 4),
        "an unmasked patch reads the minor's nibble too and gives 20"
    );
}
// ---------------------------------------------------------- request / send ---
//
// A datagram socketpair stands in for the hidraw node. One datagram is one
// report, like a hidraw read, and it goes both ways, so the test can play the
// mouse: queue its replies up front, then read back what the driver wrote.

/// The driver's end wrapped as a hidraw node, and the mouse's end.
fn fake_mouse() -> (HidrawDevice, UnixDatagram) {
    let (ours, mouse) = UnixDatagram::pair().expect("socketpair");
    mouse
        .set_read_timeout(Some(Duration::from_secs(1)))
        .expect("read timeout");
    let node = HidrawDevice::from_parts(
        File::from(OwnedFd::from(ours)),
        "/dev/hidraw-fake-keychron",
        HidInfo {
            bus: BusType::Usb,
            vendor: 0x3434,
            product: 0xd048,
            name: "not a real device".to_string(),
            phys: "test".to_string(),
        },
    );
    (node, mouse)
}

/// What a hidraw read returns: report ID, then the payload zero-padded.
fn frame(report_id: u8, payload: &[u8], payload_len: usize) -> Vec<u8> {
    let mut report = vec![report_id];
    report.extend_from_slice(payload);
    report.resize(payload_len + 1, 0);
    report
}

/// Queue a report for the driver to read.
fn reply(mouse: &UnixDatagram, report: &[u8]) {
    mouse.send(report).expect("queue reply");
}

/// The next report the driver wrote.
fn sent(mouse: &UnixDatagram) -> Vec<u8> {
    let mut buf = [0u8; 128];
    let n = mouse.recv(&mut buf).expect("the driver wrote nothing");
    buf[..n].to_vec()
}

fn assert_nothing_sent(mouse: &UnixDatagram) {
    mouse.set_nonblocking(true).expect("nonblocking");
    let mut buf = [0u8; 128];
    match mouse.recv(&mut buf) {
        Err(err) if err.kind() == ErrorKind::WouldBlock => {}
        other => panic!("expected nothing on the wire, got {other:?}"),
    }
}

/// `TX B5: 02 00 ..`: report ID, opcode, zeros, 21 bytes in all.
#[test]
fn a_short_request_goes_out_on_b5() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &DESCRIPTOR_REPLY, SHORT_LEN));

    let request = Request::new(Channel::Short, OP_GET_DESCRIPTOR, &[]).unwrap();
    Keychron::new(&mut node, Dialect::EightK)
        .request(&request)
        .expect("the reply was queued");

    let mut expected = vec![0u8; 21];
    expected[0] = 0xb5;
    expected[1] = 0x02;
    assert_eq!(sent(&mouse), expected);
}

/// `TX B3: 06 00 ..`, 64 bytes in all.
#[test]
fn a_long_request_goes_out_on_b3() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb4, &BASE_INFO_2000HZ, LONG_LEN));

    let request = Request::new(Channel::Long, OP_GET_BASE_INFO, &[0x00]).unwrap();
    Keychron::new(&mut node, Dialect::EightK)
        .request(&request)
        .expect("the reply was queued");

    let mut expected = vec![0u8; 64];
    expected[0] = 0xb3;
    expected[1] = 0x06;
    assert_eq!(sent(&mouse), expected);
}

/// The parsers expect the opcode at byte 0, so the report ID has to go.
#[test]
fn a_reply_comes_back_without_its_report_id() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &DESCRIPTOR_REPLY, SHORT_LEN));

    let request = Request::new(Channel::Short, OP_GET_DESCRIPTOR, &[]).unwrap();
    let payload = Keychron::new(&mut node, Dialect::EightK)
        .request(&request)
        .expect("the reply was queued");

    assert!(
        payload.starts_with(&DESCRIPTOR_REPLY),
        "expected 02 04 00 34 .., got {payload:02x?}"
    );
    assert_eq!(
        Descriptor::parse(&payload).expect("parse").firmware,
        (1, 0, 4)
    );
}

/// Replies lag by an exchange: the previous command's ACK can show up first.
#[test]
fn a_stale_reply_on_the_same_report_is_skipped() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &ACK_SET_DPI, SHORT_LEN));
    reply(&mouse, &frame(0xb6, &DESCRIPTOR_REPLY, SHORT_LEN));

    let request = Request::new(Channel::Short, OP_GET_DESCRIPTOR, &[]).unwrap();
    let payload = Keychron::new(&mut node, Dialect::EightK)
        .request(&request)
        .expect("the descriptor came second");

    assert_eq!(payload[..2], [0x02, 0x04]);
}

/// Synthetic decoy: `06` on B6 has the right opcode on the wrong report.
/// Without a report ID check it matches, and the DPI table reads as `ff`s.
#[test]
fn a_matching_opcode_on_the_wrong_report_is_skipped() {
    let (mut node, mouse) = fake_mouse();
    reply(
        &mouse,
        &frame(0xb6, &[0x06, 0xff, 0xff, 0xff, 0xff], SHORT_LEN),
    );
    reply(&mouse, &frame(0xb4, &BASE_INFO_2000HZ, LONG_LEN));

    let request = Request::new(Channel::Long, OP_GET_BASE_INFO, &[0x00]).unwrap();
    let payload = Keychron::new(&mut node, Dialect::EightK)
        .request(&request)
        .expect("base info came second, on B4");

    assert!(
        payload.starts_with(&BASE_INFO_2000HZ),
        "took the B6 decoy: {payload:02x?}"
    );
}

/// Synthetic: button 9's reply is made up; only button 8's was captured.
#[test]
fn another_buttons_reply_is_skipped() {
    let (mut node, mouse) = fake_mouse();
    reply(
        &mouse,
        &frame(0xb4, &[0x62, 0x09, 0x00, 0x01, 0x01], LONG_LEN),
    );
    reply(&mouse, &frame(0xb4, &BUTTON_8_REPLY, LONG_LEN));

    let request = Request::new(Channel::Long, OP_GET_BUTTON, &[0x08]).unwrap();
    let payload = Keychron::new(&mut node, Dialect::EightK)
        .request(&request)
        .expect("button 8 came second");

    assert!(payload.starts_with(&BUTTON_8_REPLY), "got {payload:02x?}");
}

/// Four of the five nodes take writes and never answer. That's a timeout,
/// not a hang and not a generic error. Slow: waits out the real deadline.
#[test]
fn silence_is_a_timeout() {
    let (mut node, _mouse) = fake_mouse();

    let request = Request::new(Channel::Short, OP_GET_DESCRIPTOR, &[]).unwrap();
    let err = Keychron::new(&mut node, Dialect::EightK)
        .request(&request)
        .expect_err("nothing was queued");

    assert!(matches!(err, Error::Timeout { .. }), "got {err:?}");
}

#[test]
fn an_unsupported_dialect_requests_nothing() {
    let (mut node, mouse) = fake_mouse();

    let request = Request::new(Channel::Short, OP_GET_DESCRIPTOR, &[]).unwrap();
    let err = Keychron::new(&mut node, Dialect::FourK)
        .request(&request)
        .expect_err("4K isn't supported");

    assert!(matches!(err, Error::Unsupported(_)), "got {err:?}");
    assert_nothing_sent(&mouse);
}

/// `TX B5: 0e 01 05`, `RX B6: e4 00 0e`.
#[test]
fn an_ack_completes_a_send() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &[0xe4, 0x00, 0x0e], SHORT_LEN));

    let request = Request::new(Channel::Short, OP_SET_PROFILE, &[0x01, 0x05]).unwrap();
    Keychron::new(&mut node, Dialect::EightK)
        .send(&request)
        .expect("acked");

    let mut expected = vec![0xb5];
    expected.extend_from_slice(&SET_PROFILE_2);
    assert_eq!(sent(&mouse), expected);
}

/// `TX B3: 52 08 00 01 10`, `RX B6: e4 00 52`. Long out, short ACK.
#[test]
fn a_long_command_is_acked_on_b6() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &[0xe4, 0x00, 0x52], SHORT_LEN));

    let request = Request::new(Channel::Long, OP_SET_BUTTON, &[0x08, 0x00, 0x01, 0x10]).unwrap();
    Keychron::new(&mut node, Dialect::EightK)
        .send(&request)
        .expect("acked on B6, not B4");

    let wire = sent(&mouse);
    assert_eq!(wire.len(), 64);
    assert_eq!(wire[..6], [0xb3, 0x52, 0x08, 0x00, 0x01, 0x10]);
}

/// Synthetic status: only `00` has been seen. Looping on `is_ack_for` alone
/// skips this and times out, so a rejected write reads as a dead device.
#[test]
fn a_nack_is_a_commit_error_not_a_timeout() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &[0xe4, 0x01, 0x40], SHORT_LEN));

    let request = Request::new(Channel::Short, OP_SET_DPI, &SET_DPI_2450[1..]).unwrap();
    let err = Keychron::new(&mut node, Dialect::EightK)
        .send(&request)
        .expect_err("status 01");

    let Error::Commit(message) = &err else {
        panic!("expected Error::Commit, got {err:?}");
    };
    assert!(
        message.contains("0x40") && message.contains("0x01"),
        "name the opcode and the status: {message:?}"
    );
}

/// The previous command's ACK, then ours. Synthetic status: the stale one is a
/// NACK, so taking it fails loudly. An OK would pass with no opcode check at all.
#[test]
fn an_ack_for_another_opcode_is_skipped() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &[0xe4, 0x01, 0x41], SHORT_LEN));
    reply(&mouse, &frame(0xb6, &ACK_SET_DPI, SHORT_LEN));

    let request = Request::new(Channel::Short, OP_SET_DPI, &SET_DPI_2450[1..]).unwrap();
    Keychron::new(&mut node, Dialect::EightK)
        .send(&request)
        .expect("our ACK came second");
}

/// Synthetic: a NACK-shaped report on B4. ACKs only come on B6, so this one
/// isn't an answer; taking it would fail a write that succeeded.
#[test]
fn an_ack_shaped_report_on_b4_is_skipped() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb4, &[0xe4, 0x01, 0x40], LONG_LEN));
    reply(&mouse, &frame(0xb6, &ACK_SET_DPI, SHORT_LEN));

    let request = Request::new(Channel::Short, OP_SET_DPI, &SET_DPI_2450[1..]).unwrap();
    Keychron::new(&mut node, Dialect::EightK)
        .send(&request)
        .expect("the B6 ACK is the real one");
}

#[test]
fn an_unsupported_dialect_sends_nothing() {
    let (mut node, mouse) = fake_mouse();

    let request = Request::new(Channel::Short, OP_SET_PROFILE, &[0x01, 0x05]).unwrap();
    let err = Keychron::new(&mut node, Dialect::EightKNordic)
        .send(&request)
        .expect_err("Nordic isn't supported");

    assert!(matches!(err, Error::Unsupported(_)), "got {err:?}");
    assert_nothing_sent(&mouse);
}

// ------------------------------------------------------- readers / setters ---
//
// The bytes the driver should write, built with `frame` and literal payload
// lengths (20 short, 63 long) so the expected side never leans on our constants.

fn expect_invalid(err: &Error) {
    assert!(matches!(err, Error::InvalidValue { .. }), "got {err:?}");
}

/// `TX B5: 02 00 ..`, `RX B6: 02 04 00 34 34 48 d0 04 01 10 04`.
#[test]
fn descriptor_asks_on_b5_and_decodes_the_reply() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &DESCRIPTOR_REPLY, SHORT_LEN));

    let desc = Keychron::new(&mut node, Dialect::EightK)
        .descriptor()
        .expect("the reply was queued");

    assert_eq!(sent(&mouse), frame(0xb5, &[0x02], 20));
    assert_eq!((desc.vendor, desc.product), (0x3434, 0xd048));
    assert_eq!(desc.firmware, (1, 0, 4));
}

/// `TX B3: 06 00 ..`, `RX B4: 06 00 32 32 ..`. Long channel both ways.
#[test]
fn base_info_asks_on_b3_and_decodes_the_reply() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb4, &BASE_INFO_2000HZ, LONG_LEN));

    let info = Keychron::new(&mut node, Dialect::EightK)
        .base_info()
        .expect("the reply was queued");

    assert_eq!(sent(&mouse), frame(0xb3, &[0x06], 63));
    assert_eq!(info.active_dpi, 2);
    assert_eq!(info.dpi, [1400, 1800, 2400, 3200, 5000]);
    assert_eq!(REPORT_RATES[usize::from(info.polling_wired)], 2000);
}

/// `TX B5: 40 02 02 02 78 05 08 07 92 09 80 0c 88 13 05`, `RX B6: e4 00 40`.
/// Only the ACK is queued: `set_dpi` writes what it's given and reads nothing
/// first. Re-reading base info is the caller's job.
#[test]
fn set_dpi_sends_the_captured_packet() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &[0xe4, 0x00, 0x40], SHORT_LEN));

    Keychron::new(&mut node, Dialect::EightK)
        .set_dpi(&[1400, 1800, 2450, 3200, 5000], 2)
        .expect("acked");

    let mut expected = vec![0xb5];
    expected.extend_from_slice(&SET_DPI_2450);
    assert_eq!(sent(&mouse), expected);
}

#[test]
fn set_dpi_rejects_more_levels_than_the_device_has() {
    let (mut node, mouse) = fake_mouse();

    let err = Keychron::new(&mut node, Dialect::EightK)
        .set_dpi(&[400, 800, 1600, 3200, 6400, 12800], 0)
        .expect_err("six levels, five slots");

    expect_invalid(&err);
    assert_nothing_sent(&mouse);
}

/// The active index has to land on a level that's actually being written.
#[test]
fn set_dpi_rejects_an_active_level_past_the_table() {
    for (levels, active) in [
        (&[1400u16, 1800, 2400, 3200, 5000][..], 5u8),
        (&[800, 1600][..], 2),
        (&[][..], 0),
    ] {
        let (mut node, mouse) = fake_mouse();

        let err = Keychron::new(&mut node, Dialect::EightK)
            .set_dpi(levels, active)
            .expect_err("active index past the levels");

        expect_invalid(&err);
        assert_nothing_sent(&mouse);
    }
}

/// Bounds and step come from the configurator's slider, not the device. Drop
/// this test if you'd rather let the mouse be the judge.
#[test]
fn set_dpi_rejects_values_off_the_slider() {
    for bad in [0u16, 25, 26_050, 2_425] {
        let (mut node, mouse) = fake_mouse();

        let err = Keychron::new(&mut node, Dialect::EightK)
            .set_dpi(&[1400, 1800, bad, 3200, 5000], 2)
            .expect_err("off the slider");

        expect_invalid(&err);
        assert_nothing_sent(&mouse);
    }
}

/// Synthetic. Unused slots repeat the last level: after a three-stage write
/// (2026-11-29) base info read back `1400 1800 2400 2400 2400`, so sending that
/// makes the wire match what the mouse stores. The configurator sent the old
/// values instead (`.. 60 09 80 0c 88 13 03`); a driver would have to read
/// first to do that. Pad with zeros instead and this vector changes.
#[test]
fn set_dpi_pads_unused_slots_with_the_last_level() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &[0xe4, 0x00, 0x40], SHORT_LEN));

    Keychron::new(&mut node, Dialect::EightK)
        .set_dpi(&[1400, 1800, 2400], 2)
        .expect("acked");

    assert_eq!(
        sent(&mouse),
        frame(
            0xb5,
            &[
                0x40, 0x02, 0x02, 0x02, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x60, 0x09, 0x60, 0x09,
                0x03
            ],
            20
        )
    );
}

/// `TX B5: 41 02 02 00 01 02 03 04 05 06`, `RX B6: e4 00 41`.
#[test]
fn set_report_rate_sends_the_captured_packet() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &[0xe4, 0x00, 0x41], SHORT_LEN));

    Keychron::new(&mut node, Dialect::EightK)
        .set_report_rate(2)
        .expect("acked");

    let mut expected = vec![0xb5];
    expected.extend_from_slice(&SET_POLLING_1000);
    assert_eq!(sent(&mouse), expected);
}

/// Six rates, so index 6 is past the end.
#[test]
fn set_report_rate_rejects_an_index_past_the_table() {
    let (mut node, mouse) = fake_mouse();

    let err = Keychron::new(&mut node, Dialect::EightK)
        .set_report_rate(6)
        .expect_err("no seventh rate");

    expect_invalid(&err);
    assert_nothing_sent(&mouse);
}

/// The M6 is full speed: 125, 500, 1000 Hz, so `ONE_K.rate_count` is 3.
/// 2000, 4000 and 8000 Hz are refused before anything goes out.
#[test]
fn set_report_rate_rejects_the_8k_only_rates_on_the_1k() {
    for index in [3, 4, 5] {
        let (mut node, mouse) = fake_mouse();

        let err = Keychron::new(&mut node, Dialect::OneK)
            .set_report_rate(index)
            .expect_err("the M6 tops out at 1000 Hz");

        expect_invalid(&err);
        assert_nothing_sent(&mouse);
    }
}

/// Index 2, 1000 Hz, is inside the 1K table, so the bound lets it through.
/// It still fails here (no 1K transport yet, and the fake can't do feature
/// ioctls after), but never as `InvalidValue`.
#[test]
fn set_report_rate_lets_1000hz_through_the_1k_bound() {
    let (mut node, mouse) = fake_mouse();

    let err = Keychron::new(&mut node, Dialect::OneK)
        .set_report_rate(2)
        .expect_err("no feature transport in the fake");

    assert!(
        !matches!(err, Error::InvalidValue { .. }),
        "the bound refused it: {err:?}"
    );
    assert_nothing_sent(&mouse);
}

/// No `DialectSpec` for 4K, so no rate table to check against. The table is
/// looked up first: index 9 is past every table, but the answer is still
/// `Unsupported`, not `InvalidValue`.
#[test]
fn set_report_rate_without_a_rate_table_is_unsupported() {
    for index in [0, 9] {
        let (mut node, mouse) = fake_mouse();

        let err = Keychron::new(&mut node, Dialect::FourK)
            .set_report_rate(index)
            .expect_err("4K has no table");

        assert!(
            matches!(err, Error::Unsupported(_)),
            "index {index}: got {err:?}"
        );
        assert_nothing_sent(&mouse);
    }
}

/// `TX B5: 0e 01 05`, `RX B6: e4 00 0e`.
#[test]
fn set_active_profile_sends_the_captured_packet() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &[0xe4, 0x00, 0x0e], SHORT_LEN));

    Keychron::new(&mut node, Dialect::EightK)
        .set_active_profile(1)
        .expect("acked");

    let mut expected = vec![0xb5];
    expected.extend_from_slice(&SET_PROFILE_2);
    assert_eq!(sent(&mouse), expected);
}

#[test]
fn set_active_profile_rejects_a_sixth_profile() {
    let (mut node, mouse) = fake_mouse();

    let err = Keychron::new(&mut node, Dialect::EightK)
        .set_active_profile(5)
        .expect_err("profiles are 0..5");

    expect_invalid(&err);
    assert_nothing_sent(&mouse);
}

/// Synthetic status. A setter that writes without waiting for the ACK would
/// return `Ok` here.
#[test]
fn a_rejected_profile_switch_is_a_commit_error() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &[0xe4, 0x01, 0x0e], SHORT_LEN));

    let err = Keychron::new(&mut node, Dialect::EightK)
        .set_active_profile(1)
        .expect_err("status 01");

    assert!(matches!(err, Error::Commit(_)), "got {err:?}");
}

/// `TX B3: 62 08 ..`, `RX B4: 62 08 00 01 10`: kind 1, data `10 00 00` (Forward).
#[test]
fn button_asks_on_b3_and_returns_kind_and_data() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb4, &BUTTON_8_REPLY, LONG_LEN));

    let mapping = Keychron::new(&mut node, Dialect::EightK)
        .button(0x08)
        .expect("the reply was queued");

    assert_eq!(sent(&mouse), frame(0xb3, &[0x62, 0x08], 63));
    assert_eq!(
        mapping,
        RawButton {
            kind: 0x01,
            data: [0x10, 0x00, 0x00]
        }
    );
}

/// "back front - shortcut key (brightness up)", 2026-12-05: `62 03 00 08 0c 6f`.
/// All three data bytes come back, not just the first.
#[test]
fn button_returns_every_data_byte() {
    let (mut node, mouse) = fake_mouse();
    reply(
        &mouse,
        &frame(0xb4, &[0x62, 0x03, 0x00, 0x08, 0x0c, 0x6f], LONG_LEN),
    );

    let raw = Keychron::new(&mut node, Dialect::EightK)
        .button(0x03)
        .expect("the reply was queued");

    assert_eq!(
        raw,
        RawButton {
            kind: 0x08,
            data: [0x0c, 0x6f, 0x00]
        }
    );
}

/// 2026-12-05: `52 08 00 09` over `00 fe` read back `62 08 00 09 00 fe`. Kind 9
/// takes no data, so `00 fe` is left over. `button()` reports the wire as is;
/// deciding which bytes a kind uses is the decoder's job.
#[test]
fn button_keeps_leftover_data_bytes() {
    let (mut node, mouse) = fake_mouse();
    reply(
        &mouse,
        &frame(0xb4, &[0x62, 0x08, 0x00, 0x09, 0x00, 0xfe], LONG_LEN),
    );

    let raw = Keychron::new(&mut node, Dialect::EightK)
        .button(0x08)
        .expect("the reply was queued");

    assert_eq!(
        raw,
        RawButton {
            kind: 0x09,
            data: [0x00, 0xfe, 0x00]
        }
    );
}

/// "back front - shortcut key (brightness up)", 2026-12-05, cut at the last data
/// byte. The trailing `00` is the device's padding, as captured.
const BUTTON_3_SHORTCUT: [u8; 7] = [0x62, 0x03, 0x00, 0x08, 0x0c, 0x6f, 0x00];

/// The fake mouse always pads to 63, so `button()` can't reach this branch.
/// A short slice must not index past the end or come back half-zeroed.
#[test]
fn a_truncated_button_reply_is_an_error() {
    for len in 0..7 {
        let err = RawButton::parse(&BUTTON_3_SHORTCUT[..len]).expect_err(&format!(
            "{len} bytes can't hold kind and three data bytes, but parsed"
        ));
        assert!(
            matches!(err, Error::InvalidValue { .. }),
            "{len} bytes: got {err:?}"
        );
    }
}

/// Seven bytes is exactly enough. Catches a `<=` in the length check.
#[test]
fn a_seven_byte_button_reply_parses() {
    assert_eq!(
        RawButton::parse(&BUTTON_3_SHORTCUT).expect("seven bytes"),
        RawButton {
            kind: 0x08,
            data: [0x0c, 0x6f, 0x00]
        }
    );
}

/// `TX B3: 52 08 00 01 10`, `RX B6: e4 00 52`.
#[test]
fn set_button_sends_the_captured_packet() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &[0xe4, 0x00, 0x52], SHORT_LEN));

    Keychron::new(&mut node, Dialect::EightK)
        .set_button(
            0x08,
            RawButton {
                kind: 0x01,
                data: [0x10, 0x00, 0x00],
            },
        )
        .expect("acked");

    assert_eq!(
        sent(&mouse),
        frame(0xb3, &[0x52, 0x08, 0x00, 0x01, 0x10], 63)
    );
}

/// `0x00..=0x0f` all answered on 2026-12-05; nothing past that was tried.
#[test]
fn set_button_rejects_an_index_past_the_last_slot() {
    for index in [0x10, 0x11, 0xff] {
        let (mut node, mouse) = fake_mouse();

        let err = Keychron::new(&mut node, Dialect::EightK)
            .set_button(
                index,
                RawButton {
                    kind: 0x01,
                    data: [0x10, 0x00, 0x00],
                },
            )
            .expect_err("past slot 0x0f");

        expect_invalid(&err);
        assert_nothing_sent(&mouse);
    }
}

/// Synthetic: `0x0f` is the last slot and must go out, which catches a `>`
/// for `>=`. Three non-zero data bytes (`02`/`fe` as seen after kind 1) so
/// a dropped byte can't hide in the padding, as it could in `52 08 00 01 10`.
#[test]
fn set_button_sends_the_last_slot_with_every_data_byte() {
    let (mut node, mouse) = fake_mouse();
    reply(&mouse, &frame(0xb6, &[0xe4, 0x00, 0x52], SHORT_LEN));

    Keychron::new(&mut node, Dialect::EightK)
        .set_button(
            0x0f,
            RawButton {
                kind: 0x01,
                data: [0x10, 0x02, 0xfe],
            },
        )
        .expect("acked");

    assert_eq!(
        sent(&mouse),
        frame(0xb3, &[0x52, 0x0f, 0x00, 0x01, 0x10, 0x02, 0xfe], 63)
    );
}

// ------------------------------------------------------------ dialect table ---
//
// Literals from the captures, never from the constants the table is built
// from. M5 8K: captures/keychron-m5-8k/. M6: captures/keychron-m6/, 2026-12-07.

#[test]
fn the_8k_table_is_the_report_transport_on_b3_to_b6() {
    let spec = Dialect::EightK.spec().expect("captured");

    assert_eq!(spec.transport, Transport::Reports { ack_report: 0xb6 });
    assert_eq!(
        spec.long,
        ChannelSpec {
            out_report: 0xb3,
            in_report: 0xb4,
            payload_len: 63
        }
    );
    assert_eq!(
        spec.short,
        ChannelSpec {
            out_report: 0xb5,
            in_report: 0xb6,
            payload_len: 20
        }
    );
}

/// `FSET 51 07 ..` then `FGET 51 51 07 ..`: one report each way.
#[test]
fn the_1k_table_is_feature_reports_51_and_52() {
    let spec = Dialect::OneK.spec().expect("captured");

    assert_eq!(spec.transport, Transport::Feature);
    assert_eq!(
        spec.long,
        ChannelSpec {
            out_report: 0x52,
            in_report: 0x52,
            payload_len: 64
        }
    );
    assert_eq!(
        spec.short,
        ChannelSpec {
            out_report: 0x51,
            in_report: 0x51,
            payload_len: 20
        }
    );
}

/// The 8K asks `02` (short) and `06` (long); the M6 asks `06` and `07`, both
/// short. `06` means different things on the two.
#[test]
fn descriptor_and_base_info_opcodes_differ_by_dialect() {
    let eight_k = Dialect::EightK.spec().expect("captured");
    let one_k = Dialect::OneK.spec().expect("captured");

    assert_eq!(eight_k.get_descriptor, (Channel::Short, 0x02));
    assert_eq!(eight_k.get_base_info, (Channel::Long, 0x06));
    assert_eq!(one_k.get_descriptor, (Channel::Short, 0x06));
    assert_eq!(one_k.get_base_info, (Channel::Short, 0x07));
}

#[test]
fn channel_picks_the_matching_spec() {
    let spec = Dialect::OneK.spec().expect("captured");

    assert_eq!(spec.channel(Channel::Long).out_report, 0x52);
    assert_eq!(spec.channel(Channel::Short).out_report, 0x51);
}

/// `41 02 02 00 01 02 03 04 05 06` on the 8K, `41 00 00 00 01 02` on the M6.
/// `42 01 01 01 01 00 01 00 02` and `42 01 01 02 01 00 02`.
#[test]
fn the_setter_tails_are_as_captured() {
    let eight_k = Dialect::EightK.spec().expect("captured");
    let one_k = Dialect::OneK.spec().expect("captured");

    assert_eq!(
        eight_k.polling_tail,
        &[0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06]
    );
    assert_eq!(one_k.polling_tail, &[0x00, 0x01, 0x02]);
    assert_eq!(eight_k.sys_features_tail, &[0x00, 0x01, 0x00, 0x02]);
    assert_eq!(one_k.sys_features_tail, &[0x00, 0x02]);
}

/// 8000 Hz on the 8K; 1000 Hz on the M6, full speed's ceiling.
#[test]
fn rate_count_stops_at_each_dialects_top_rate() {
    let eight_k = Dialect::EightK.spec().expect("captured");
    let one_k = Dialect::OneK.spec().expect("captured");

    assert_eq!(REPORT_RATES[eight_k.rate_count - 1], 8000);
    assert_eq!(REPORT_RATES[one_k.rate_count - 1], 1000);
}

#[test]
fn uncaptured_dialects_have_no_table() {
    assert_eq!(Dialect::FourK.spec(), None);
    assert_eq!(Dialect::EightKNordic.spec(), None);
}

// ------------------------------------------------- 1K vectors, shared parsers ---
//
// The point of the split: these parsers don't know which dialect they're in.

/// M6 connect, `FGET 51 51 07 00 22 22 02 ..`, report ID dropped.
const BASE_INFO_1K: [u8; 20] = [
    0x07, 0x00, 0x22, 0x22, 0x02, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0x88, 0x13, 0x75,
    0x05, 0x08, 0x00, 0x00,
];

/// Bits 5-6 of byte 15 (`0x60`) aren't decoded and land in `sensor_flags` as
/// `0b11_000`. The three known toggles are still bits 0-2.
#[test]
fn base_info_parses_the_1k_reply() {
    let info = BaseInfo::parse(&BASE_INFO_1K).expect("20 bytes");

    assert_eq!(
        info,
        BaseInfo {
            active_profile: 0,
            polling_wired: 2,
            polling_wireless: 2,
            active_dpi: 2,
            dpi: [1400, 1800, 2400, 3200, 5000],
            lift_off: 1,
            sensor_flags: 0b11_101,
        }
    );
}

/// `FGET 51 51 06 01 00 34 34 3f d0 07 01 00 64 01`, report ID dropped.
#[test]
fn descriptor_parses_the_1k_reply() {
    let reply = [
        0x06, 0x01, 0x00, 0x34, 0x34, 0x3f, 0xd0, 0x07, 0x01, 0x00, 0x64, 0x01,
    ];

    assert_eq!(
        Descriptor::parse(&reply).expect("12 bytes"),
        Descriptor {
            protocol: 1,
            vendor: 0x3434,
            product: 0xd03f,
            firmware: (1, 0, 7)
        }
    );
}

/// "front button to F1": `FGET 52 52 62 03 00 02 00 3a`, report ID dropped.
#[test]
fn raw_button_parses_the_1k_reply() {
    let reply = [0x62, 0x03, 0x00, 0x02, 0x00, 0x3a, 0x00];

    assert_eq!(
        RawButton::parse(&reply).expect("7 bytes"),
        RawButton {
            kind: 0x02,
            data: [0x00, 0x3a, 0x00]
        }
    );
}

// -------------------------------------------------------------- decode_button ---

/// Only kind 0 looks at the slot. The other decode tests use 00, left, unless
/// a capture names one.
fn raw(kind: u8, data: [u8; BUTTON_DATA_LEN]) -> RawButton {
    RawButton { kind, data }
}

/// Kind 1's first data byte is a HID button mask, one bit per button, so bit
/// n is libratbag button n + 1. `02`..`10` are labelled in the M5 8K captures;
/// `01` (left) follows from the pattern.
#[test]
fn a_mouse_kind_single_bit_is_buttons_1_to_5() {
    let cases = [(0x01, 1), (0x02, 2), (0x04, 3), (0x08, 4), (0x10, 5)];
    for (mask, button) in cases {
        assert_eq!(
            decode_button(0x00, raw(0x01, [mask, 0x00, 0x00])),
            ButtonAction::Button(button),
            "mask {mask:#04x}"
        );
    }
}

/// `RX B4: 62 08 00 01 10`, labelled Forward.
#[test]
fn the_captured_forward_reply_decodes_to_button_5() {
    let reply = RawButton::parse(&[0x62, 0x08, 0x00, 0x01, 0x10, 0x00, 0x00]).expect("parse");
    assert_eq!(decode_button(0x08, reply), ButtonAction::Button(5));
}

/// Synthetic. No bit, or two at once, isn't one button.
#[test]
fn a_mouse_kind_without_exactly_one_button_bit_is_unknown() {
    for mask in [0x00, 0x03, 0x18] {
        assert_eq!(
            decode_button(0x00, raw(0x01, [mask, 0x00, 0x00])),
            ButtonAction::Unknown,
            "mask {mask:#04x}"
        );
    }
}

/// `02 00 0a` was "keyboard key g" on the M5 8K; `00 3a` F1 and `00 48` Pause
/// on the M6. evdev: KEY_G 34, KEY_F1 59, KEY_PAUSE 119.
#[test]
fn a_key_kind_without_a_modifier_is_that_key() {
    let cases = [(0x0a, 34), (0x3a, 59), (0x48, 119)];
    for (usage, keycode) in cases {
        assert_eq!(
            decode_button(0x00, raw(0x02, [0x00, usage, 0x00])),
            ButtonAction::Key(keycode),
            "usage {usage:#04x}"
        );
    }
}

/// Synthetic: Shift+G. `ButtonAction::Key` holds one keycode, so a modifier
/// can't ride along. Not a macro yet either.
#[test]
fn a_key_kind_with_a_modifier_is_unknown_for_now() {
    assert_eq!(
        decode_button(0x00, raw(0x02, [0x02, 0x0a, 0x00])),
        ButtonAction::Unknown
    );
}

/// `03 e9` / `03 ea`, labelled volume up / down on the M6. evdev:
/// KEY_VOLUMEUP 115, KEY_VOLUMEDOWN 114.
#[test]
fn a_consumer_kind_is_the_consumer_key() {
    assert_eq!(
        decode_button(0x00, raw(0x03, [0xe9, 0x00, 0x00])),
        ButtonAction::Key(115)
    );
    assert_eq!(
        decode_button(0x00, raw(0x03, [0xea, 0x00, 0x00])),
        ButtonAction::Key(114)
    );
}

/// Kind 0 is what the slot does, whatever its data. The replies are the M5 8K's
/// before-table from the slot map (2026-12-26): every slot kind 0, data left
/// over from earlier remaps. Slot 01 holds the left-click mask but is middle;
/// 04 holds "g" but is forward. 0a is the thumb wheel rolled up, which scrolls
/// left; checked by hand the same day.
#[test]
fn the_default_kind_is_what_the_slot_does() {
    let cases = [
        (0x00, [0x00, 0x00, 0x00], ButtonAction::Button(1)),
        (0x01, [0x01, 0x00, 0x00], ButtonAction::Button(3)),
        (0x02, [0x02, 0x00, 0x00], ButtonAction::Button(2)),
        (0x03, [0xff, 0xff, 0xff], ButtonAction::Button(4)),
        (0x04, [0x00, 0x0a, 0x00], ButtonAction::Button(5)),
        (
            0x0e,
            [0x00, 0x02, 0x00],
            ButtonAction::Special(SpecialAction::WheelUp),
        ),
        (
            0x0d,
            [0x00, 0xfe, 0x00],
            ButtonAction::Special(SpecialAction::WheelDown),
        ),
        (
            0x0a,
            [0x00, 0x00, 0xfe],
            ButtonAction::Special(SpecialAction::WheelLeft),
        ),
        (
            0x0b,
            [0x00, 0x00, 0x02],
            ButtonAction::Special(SpecialAction::WheelRight),
        ),
    ];
    for (slot, data, action) in cases {
        assert_eq!(
            decode_button(slot, raw(0x00, data)),
            action,
            "slot {slot:02x}"
        );
    }
}

/// 07 stores data but no control types it; 0c and 0f store nothing. 10 is
/// past the last slot.
#[test]
fn the_default_kind_on_a_slot_with_no_control_is_unknown() {
    for slot in [0x07, 0x0c, 0x0f, 0x10] {
        assert_eq!(
            decode_button(slot, raw(0x00, [0x00, 0x00, 0x00])),
            ButtonAction::Unknown,
            "slot {slot:02x}"
        );
    }
}

/// A remapped slot is its code, not its default: left set to forward reads as
/// forward, wheel up set to "g" as "g".
#[test]
fn only_the_default_kind_looks_at_the_slot() {
    assert_eq!(
        decode_button(0x00, raw(0x01, [0x10, 0x00, 0x00])),
        ButtonAction::Button(5)
    );
    assert_eq!(
        decode_button(0x0e, raw(0x02, [0x00, 0x0a, 0x00])),
        ButtonAction::Key(34)
    );
}

/// Kind 9 was seen with no data and no label; `7f` was never seen.
#[test]
fn unlabelled_kinds_are_unknown() {
    assert_eq!(
        decode_button(0x00, raw(0x09, [0x00; 3])),
        ButtonAction::Unknown
    );
    assert_eq!(
        decode_button(0x00, raw(0x7f, [0x01, 0x00, 0x00])),
        ButtonAction::Unknown
    );
}

/// Mouse kind with no button bit: byte 1 is the vertical wheel, byte 2 the
/// horizontal, signed, + up/right. Replies from the M5 8K, 2026-12-05. The last
/// two put the thumb wheel's slots on the vertical axis, so it's the code that
/// counts, not the slot.
#[test]
fn a_mouse_kind_with_wheel_bytes_is_that_wheel() {
    let cases = [
        (
            [0x62, 0x09, 0x00, 0x01, 0x00, 0x02, 0x00],
            SpecialAction::WheelUp,
        ),
        (
            [0x62, 0x08, 0x00, 0x01, 0x00, 0xfe, 0x00],
            SpecialAction::WheelDown,
        ),
        (
            [0x62, 0x0a, 0x00, 0x01, 0x00, 0x00, 0xfe],
            SpecialAction::WheelLeft,
        ),
        (
            [0x62, 0x0b, 0x00, 0x01, 0x00, 0x00, 0x02],
            SpecialAction::WheelRight,
        ),
        (
            [0x62, 0x0a, 0x00, 0x01, 0x00, 0xfe, 0x00],
            SpecialAction::WheelDown,
        ),
        (
            [0x62, 0x0b, 0x00, 0x01, 0x00, 0x02, 0x00],
            SpecialAction::WheelUp,
        ),
    ];
    for (reply, special) in cases {
        let button = RawButton::parse(&reply).expect("parse");
        assert_eq!(
            decode_button(reply[1], button),
            ButtonAction::Special(special),
            "{reply:02x?}"
        );
    }
}

/// Synthetic. Only one notch each way was ever written: a step of 1, or both
/// axes at once, isn't something we've seen the mouse do.
#[test]
fn wheel_bytes_never_seen_are_unknown() {
    for data in [[0x00, 0x01, 0x00], [0x00, 0x00, 0xff], [0x00, 0x02, 0x02]] {
        assert_eq!(
            decode_button(0x00, raw(0x01, data)),
            ButtonAction::Unknown,
            "{data:02x?}"
        );
    }
}

/// Kind 5, data byte 0. `01` from the M5 8K (2026-12-05): pressed six times,
/// the stage went 3 4 0 1 2 3, so it wraps. `02` / `03` from the M6 (2026-12-07),
/// labelled "next dpi" and "previous dpi".
#[test]
fn the_dpi_kind_is_a_resolution_special() {
    let cases = [
        (
            [0x62, 0x01, 0x00, 0x05, 0x01, 0x00, 0x00],
            SpecialAction::ResolutionCycleUp,
        ),
        (
            [0x62, 0x0b, 0x00, 0x05, 0x02, 0x00, 0x00],
            SpecialAction::ResolutionUp,
        ),
        (
            [0x62, 0x0a, 0x00, 0x05, 0x03, 0x00, 0x00],
            SpecialAction::ResolutionDown,
        ),
    ];
    for (reply, special) in cases {
        let button = RawButton::parse(&reply).expect("parse");
        assert_eq!(
            decode_button(reply[1], button),
            ButtonAction::Special(special),
            "{reply:02x?}"
        );
    }
}

/// Synthetic. A write leaves the bytes its kind doesn't use alone: `52 08 00 09`
/// read back as `09 00 fe`, the `fe` from an earlier wheel-down. A DPI slot
/// that used to be a wheel can carry the same leftovers.
#[test]
fn the_dpi_kind_ignores_leftover_bytes() {
    assert_eq!(
        decode_button(0x08, raw(0x05, [0x01, 0x00, 0xfe])),
        ButtonAction::Special(SpecialAction::ResolutionCycleUp)
    );
    assert_eq!(
        decode_button(0x0e, raw(0x05, [0x03, 0x02, 0x00])),
        ButtonAction::Special(SpecialAction::ResolutionDown)
    );
}

/// `00` and `04` were never written.
#[test]
fn dpi_codes_never_seen_are_unknown() {
    for code in [0x00, 0x04, 0xff] {
        assert_eq!(
            decode_button(0x00, raw(0x05, [code, 0x00, 0x00])),
            ButtonAction::Unknown,
            "code {code:02x}"
        );
    }
}

// -------------------------------------------------------------- encode_button ---

/// Mouse kind: the mask is `1 << (button - 1)`, the other two bytes stay zero.
/// `08` and `10` are the captured Back and Forward writes (`52 08 00 01 10`).
#[test]
fn buttons_1_to_5_encode_to_a_single_bit_mask() {
    let cases = [(1, 0x01), (2, 0x02), (3, 0x04), (4, 0x08), (5, 0x10)];
    for (button, mask) in cases {
        assert_eq!(
            encode_button(&ButtonAction::Button(button)).expect("a mouse button encodes"),
            raw(0x01, [mask, 0x00, 0x00]),
            "button {button}"
        );
    }
}

/// Buttons are numbered from 1, and the mask is one byte.
#[test]
fn button_numbers_outside_the_mask_are_rejected() {
    for button in [0, 9, 32, u32::MAX] {
        let err = encode_button(&ButtonAction::Button(button)).expect_err("no such mask bit");
        expect_invalid(&err);
    }
}

/// `52 04 00 02 00 0a` was "keyboard key g". evdev KEY_G 34, KEY_F1 59.
#[test]
fn an_ordinary_key_encodes_as_the_key_kind_with_no_modifier() {
    let cases = [(34, 0x0a), (59, 0x3a)];
    for (keycode, usage) in cases {
        assert_eq!(
            encode_button(&ButtonAction::Key(keycode)).expect("a keyboard key encodes"),
            raw(0x02, [0x00, usage, 0x00]),
            "keycode {keycode}"
        );
    }
}

/// Volume up is in both usage tables (keyboard `80`, consumer `e9`). The M6
/// capture labelled `03 e9`, so the consumer kind has to win here.
#[test]
fn volume_keys_encode_as_the_consumer_kind() {
    assert_eq!(
        encode_button(&ButtonAction::Key(115)).expect("volume up encodes"),
        raw(0x03, [0xe9, 0x00, 0x00])
    );
    assert_eq!(
        encode_button(&ButtonAction::Key(114)).expect("volume down encodes"),
        raw(0x03, [0xea, 0x00, 0x00])
    );
}

/// Pause is in both tables too (keyboard `48`, consumer `b1`), but the M6
/// capture labelled `02 00 48`, so here the keyboard kind has to win. Together
/// with the volume test this means "keyboard first" and "consumer first" are
/// both wrong.
#[test]
fn pause_encodes_as_the_key_kind() {
    assert_eq!(
        encode_button(&ButtonAction::Key(119)).expect("pause encodes"),
        raw(0x02, [0x00, 0x48, 0x00])
    );
}

/// KEY_ZOOMOUT 419 is consumer usage `0x22e`. Every consumer usage captured
/// fits one byte, and nothing says where a high byte would go, so don't guess.
#[test]
fn a_consumer_usage_wider_than_one_byte_is_rejected() {
    let err = encode_button(&ButtonAction::Key(419)).expect_err("usage 0x22e doesn't fit data[0]");
    expect_invalid(&err);
}

/// Synthetic, not captured. These seven are in both tables, but their
/// consumer usage is two bytes wide, so the keyboard usage is the only one
/// that fits. KEY_UNDO 131, KEY_COPY 133, KEY_PASTE 135, KEY_FIND 136,
/// KEY_CUT 137, KEY_CANCEL 223, KEY_SELECT 353.
#[test]
fn a_too_wide_consumer_usage_falls_back_to_the_keyboard_kind() {
    let cases = [
        (131, 0x7a),
        (133, 0x7c),
        (135, 0x7d),
        (136, 0x7e),
        (137, 0x7b),
        (223, 0x9b),
        (353, 0x77),
    ];
    for (keycode, usage) in cases {
        assert_eq!(
            encode_button(&ButtonAction::Key(keycode)).expect("the keyboard usage fits"),
            raw(0x02, [0x00, usage, 0x00]),
            "keycode {keycode}"
        );
    }
}

/// KEY_RESERVED, and a code past anything in either table.
#[test]
fn a_keycode_neither_table_has_is_rejected() {
    for keycode in [0, 0xffff] {
        let err = encode_button(&ButtonAction::Key(keycode)).expect_err("no usage for it");
        expect_invalid(&err);
    }
}

/// The configurator's own wheel writes, M5 8K 2026-12-05: `52 09 00 01 00 02`,
/// `52 08 00 01 00 fe`, `52 0a 00 01 00 00 fe`, `52 0b 00 01 00 00 02`.
#[test]
fn wheel_specials_encode_as_the_mouse_kind() {
    let cases = [
        (SpecialAction::WheelUp, [0x00, 0x02, 0x00]),
        (SpecialAction::WheelDown, [0x00, 0xfe, 0x00]),
        (SpecialAction::WheelLeft, [0x00, 0x00, 0xfe]),
        (SpecialAction::WheelRight, [0x00, 0x00, 0x02]),
    ];
    for (special, data) in cases {
        assert_eq!(
            encode_button(&ButtonAction::Special(special)).expect("a wheel encodes"),
            raw(0x01, data),
            "{special:?}"
        );
    }
}

/// `52 01 00 05 01` on the M5 8K; `52 0b 00 05 02` "next dpi" and
/// `52 0a 00 05 03` "previous dpi" on the M6.
#[test]
fn resolution_specials_encode_as_the_dpi_kind() {
    let cases = [
        (SpecialAction::ResolutionCycleUp, 0x01),
        (SpecialAction::ResolutionUp, 0x02),
        (SpecialAction::ResolutionDown, 0x03),
    ];
    for (special, code) in cases {
        assert_eq!(
            encode_button(&ButtonAction::Special(special)).expect("a DPI action encodes"),
            raw(0x05, [code, 0x00, 0x00]),
            "{special:?}"
        );
    }
}

/// Piper offers every special. These have no code we've seen, so commit has
/// to refuse them rather than write a guess.
#[test]
fn specials_without_a_wire_form_are_rejected() {
    let cases = [
        SpecialAction::Unknown,
        SpecialAction::DoubleClick,
        SpecialAction::ResolutionCycleDown,
        SpecialAction::ResolutionAlternate,
        SpecialAction::ProfileCycleUp,
        SpecialAction::BatteryLevel,
    ];
    for special in cases {
        let err = encode_button(&ButtonAction::Special(special))
            .expect_err(&format!("{special:?} has no wire form"));
        expect_invalid(&err);
    }
}

/// `Unknown` means the device told us something we couldn't read, so there is
/// no honest wire form for it. Macros aren't decoded yet either.
#[test]
fn actions_the_driver_cannot_express_are_rejected() {
    let cases = [ButtonAction::Unknown, ButtonAction::Macro(Vec::new())];
    for action in cases {
        let err = encode_button(&action).expect_err(&format!("{action:?} has no wire form"));
        expect_invalid(&err);
    }
}

// ------------------------------------------------------------------ profiles ---

fn info(bytes: &[u8]) -> BaseInfo {
    BaseInfo::parse(bytes).expect("captured base info parses")
}

/// The M5 8K's `Buttons=` line, in Piper order: left right middle back
/// forward, wheel up, wheel down, side scroll ×2. Slot map from 2026-12-26.
const M5_8K_SLOTS: [u8; 9] = [0x00, 0x02, 0x01, 0x03, 0x04, 0x0e, 0x0d, 0x0a, 0x0b];

/// One per `M5_8K_SLOTS` entry, paired with its slot. Synthetic bindings from
/// captured codes: left, right, middle, "g", F1, volume up, kind 0 with a
/// leftover on wheel down, forward, kind 9.
fn nine_buttons() -> Vec<(u8, RawButton)> {
    let raws = [
        raw(0x01, [0x01, 0x00, 0x00]),
        raw(0x01, [0x02, 0x00, 0x00]),
        raw(0x01, [0x04, 0x00, 0x00]),
        raw(0x02, [0x00, 0x0a, 0x00]),
        raw(0x02, [0x00, 0x3a, 0x00]),
        raw(0x03, [0xe9, 0x00, 0x00]),
        raw(0x00, [0x0c, 0x6f, 0x00]),
        raw(0x01, [0x10, 0x00, 0x00]),
        raw(0x09, [0x00, 0x00, 0x00]),
    ];
    M5_8K_SLOTS.into_iter().zip(raws).collect()
}

fn active(profiles: &[Profile]) -> &Profile {
    let active: Vec<&Profile> = profiles.iter().filter(|p| p.is_active).collect();
    assert_eq!(active.len(), 1, "exactly one active profile");
    active[0]
}

/// The policy: five profiles, the active one filled, four disabled and empty.
#[test]
fn probe_exposes_five_profiles_with_only_the_active_one_filled() {
    let profiles = profiles(&info(&BASE_INFO_2000HZ), 5, &nine_buttons()).expect("profiles");

    assert_eq!(profiles.len(), 5);
    for (i, profile) in profiles.iter().enumerate() {
        assert_eq!(profile.index, i as u32, "profiles are in index order");
        if i == 0 {
            assert!(
                profile.is_active && !profile.disabled,
                "profile 0 is the active one"
            );
            assert!(!profile.resolutions.is_empty() && !profile.buttons.is_empty());
        } else {
            assert!(!profile.is_active && profile.disabled, "profile {i}");
            assert!(
                profile.resolutions.is_empty(),
                "profile {i}: nothing was read"
            );
            assert!(profile.buttons.is_empty(), "profile {i}: nothing was read");
        }
    }
}

/// Byte 1 of `BASE_INFO_PROFILE_2` is `01`, so the second profile is filled.
#[test]
fn the_filled_profile_is_the_one_base_info_names() {
    let profiles = profiles(&info(&BASE_INFO_PROFILE_2), 5, &nine_buttons()).expect("profiles");

    assert_eq!(active(&profiles).index, 1);
    assert!(profiles[0].disabled && !profiles[0].is_active);
    assert!(!profiles[1].disabled);
}

/// Five stages at 1400 1800 2400 3200 5000, stage 3 (index 2) active.
#[test]
fn the_active_profile_has_one_resolution_per_stage() {
    let profiles = profiles(&info(&BASE_INFO_2000HZ), 5, &nine_buttons()).expect("profiles");
    let profile = active(&profiles);

    let dpis: Vec<Dpi> = profile.resolutions.iter().map(|r| r.dpi).collect();
    assert_eq!(
        dpis,
        [1400, 1800, 2400, 3200, 5000].map(Dpi::Single).to_vec()
    );
    for (i, res) in profile.resolutions.iter().enumerate() {
        assert_eq!(res.index, i as u32);
        assert_eq!(res.is_active, i == 2, "resolution {i}");
        assert_eq!(
            res.is_default,
            i == 2,
            "the stage the mouse is on, resolution {i}"
        );
    }
}

/// `[16] = 03`: slots 3 and 4 hold copies of 2400 but aren't stages.
#[test]
fn only_the_stages_in_use_become_resolutions() {
    let profiles = profiles(&info(&BASE_INFO_3_STAGES), 3, &nine_buttons()).expect("profiles");

    let dpis: Vec<Dpi> = active(&profiles)
        .resolutions
        .iter()
        .map(|r| r.dpi)
        .collect();
    assert_eq!(dpis, [1400, 1800, 2400].map(Dpi::Single).to_vec());
}

/// Every resolution offers the full 50..=26000 range in steps of 50.
#[test]
fn each_resolution_offers_every_settable_dpi() {
    let profiles = profiles(&info(&BASE_INFO_2000HZ), 5, &nine_buttons()).expect("profiles");

    for res in &active(&profiles).resolutions {
        assert_eq!(res.dpis.len(), 520);
        assert_eq!(res.dpis.first(), Some(&50));
        assert_eq!(res.dpis.last(), Some(&26_000));
        assert!(res.dpis.windows(2).all(|w| w[1] - w[0] == 50));
    }
}

/// Wired rate index: `3_` is 2000 Hz, `2_` is 1000 Hz.
#[test]
fn the_report_rate_is_the_wired_index_in_hz() {
    let at_2000 = profiles(&info(&BASE_INFO_2000HZ), 5, &nine_buttons()).expect("profiles");
    let at_1000 = profiles(&info(&BASE_INFO_1000HZ), 5, &nine_buttons()).expect("profiles");

    assert_eq!(active(&at_2000).report_rate, 2000);
    assert_eq!(active(&at_1000).report_rate, 1000);
    assert_eq!(
        active(&at_2000).report_rates,
        vec![125, 500, 1000, 2000, 4000, 8000]
    );
}

/// Byte 15: `1e` has angle snap on, `16` (labelled "angle snap -> off") off.
#[test]
fn angle_snapping_comes_from_the_sensor_byte() {
    let on = profiles(&info(&BASE_INFO_DEC05), 5, &nine_buttons()).expect("profiles");
    let off = profiles(&info(&BASE_INFO_ANGLE_SNAP_OFF), 5, &nine_buttons()).expect("profiles");

    assert_eq!(active(&on).angle_snapping, 1);
    assert_eq!(active(&off).angle_snapping, 0);
}

/// Buttons in the order given, decoded, each accepting what commit will be
/// able to write back: buttons, specials and keys, in `ActionType` order. No
/// `None` until kind 9 is known to be "disabled".
#[test]
fn the_active_profile_has_one_button_per_listed_slot() {
    let profiles = profiles(&info(&BASE_INFO_2000HZ), 5, &nine_buttons()).expect("profiles");
    let buttons = &active(&profiles).buttons;

    let actions: Vec<ButtonAction> = buttons.iter().map(|b| b.action.clone()).collect();
    assert_eq!(
        actions,
        vec![
            ButtonAction::Button(1),
            ButtonAction::Button(2),
            ButtonAction::Button(3),
            ButtonAction::Key(34),
            ButtonAction::Key(59),
            ButtonAction::Key(115),
            ButtonAction::Special(SpecialAction::WheelDown),
            ButtonAction::Button(5),
            ButtonAction::Unknown,
        ]
    );
    for (i, button) in buttons.iter().enumerate() {
        assert_eq!(button.index, i as u32);
        assert_eq!(
            button.action_types,
            vec![
                ActionType::Button as u32,
                ActionType::Special as u32,
                ActionType::Key as u32
            ],
            "button {i}"
        );
    }
}

/// Name, base info, stage count, buttons.
type RejectCase<'a> = (&'a str, BaseInfo, usize, &'a [(u8, RawButton)]);

/// Synthetic: values a healthy mouse never sends. An index past a table
/// would panic later, so probe refuses up front.
#[test]
fn profiles_rejects_what_the_tables_cant_hold() {
    let good = info(&BASE_INFO_2000HZ);
    let buttons = nine_buttons();

    let cases: [RejectCase; 5] = [
        (
            "sixth profile",
            BaseInfo {
                active_profile: 5,
                ..good.clone()
            },
            5,
            &buttons,
        ),
        (
            "seventh rate",
            BaseInfo {
                polling_wired: 6,
                ..good.clone()
            },
            5,
            &buttons,
        ),
        ("no stages", good.clone(), 0, &buttons),
        ("six stages", good.clone(), 6, &buttons),
        (
            "active stage past the count",
            BaseInfo {
                active_dpi: 3,
                ..good.clone()
            },
            3,
            &buttons,
        ),
    ];
    for (name, info, count, buttons) in cases {
        let err = profiles(&info, count, buttons).expect_err(name);
        assert!(
            matches!(err, Error::InvalidValue { .. }),
            "{name}: got {err:?}"
        );
    }
}

// -------------------------------------------------------------- button_slots ---

/// A keychron entry. `buttons: None` leaves the driver section out entirely.
fn entry_with(buttons: Option<&str>) -> DeviceEntry {
    let mut driver_sections = std::collections::BTreeMap::new();
    if let Some(value) = buttons {
        driver_sections.insert(
            "keychron".to_owned(),
            [("Buttons".to_owned(), value.to_owned())].into(),
        );
    }
    DeviceEntry {
        path: "keychron-test.device".into(),
        name: "Keychron Test".to_owned(),
        device_type: crate::types::DeviceType::Mouse,
        driver: "keychron".to_owned(),
        matches: vec![],
        driver_sections,
    }
}

fn probe_message(err: Error) -> String {
    match err {
        Error::ProbeFailed { driver, message } => {
            assert_eq!(driver, "keychron");
            message
        }
        other => panic!("expected ProbeFailed, got {other:?}"),
    }
}

/// The shipped M5 8K line comes back as written, in Piper order.
#[test]
fn button_slots_reads_the_list_in_file_order() {
    assert_eq!(
        button_slots(&entry_with(Some("00;02;01;03;04;0e;0d;0a;0b"))).expect("slots"),
        vec![0x00, 0x02, 0x01, 0x03, 0x04, 0x0e, 0x0d, 0x0a, 0x0b]
    );
}

/// `0f` is the last of 16 slots.
#[test]
fn button_slots_accepts_the_last_slot() {
    assert_eq!(
        button_slots(&entry_with(Some("0f"))).expect("slots"),
        vec![0x0f]
    );
}

/// Every supported Keychron ships a `.device` file, so a missing line is a
/// packaging bug, not an unlisted mouse.
#[test]
fn button_slots_without_a_driver_section_fails_the_probe() {
    let message = probe_message(button_slots(&entry_with(None)).expect_err("no section"));
    assert!(message.contains("Buttons"), "{message}");
}

/// `10` parses as hex but is past the 16-slot table.
#[test]
fn button_slots_rejects_a_slot_the_mouse_does_not_have() {
    let message = probe_message(button_slots(&entry_with(Some("00;10"))).expect_err("no slot 10"));
    assert!(message.contains("10"), "{message}");
}

/// The files that ship, read the way probe reads them. The line has to sit in
/// `[Driver/keychron]`; under `[Device]` the parser keeps it where `get`
/// never looks.
#[test]
fn the_shipped_device_files_list_the_m5_8k_slots() {
    let db = crate::db::DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("device database");
    for (product, file) in [(0xd048, "M5 8K"), (0xd028, "Ultra-Link 8K")] {
        let entry = db
            .find(BusType::Usb, 0x3434, product)
            .unwrap_or_else(|| panic!("no .device entry for the {file}"));
        assert_eq!(
            button_slots(entry).unwrap_or_else(|err| panic!("{file}: {err}")),
            vec![0x00, 0x02, 0x01, 0x03, 0x04, 0x0e, 0x0d, 0x0a, 0x0b],
            "{file}"
        );
    }
}

/// What `get_hex_list` refuses reaches probe as a ProbeFailed, message intact.
#[test]
fn button_slots_passes_a_parse_error_through() {
    let message = probe_message(button_slots(&entry_with(Some("00;zz"))).expect_err("zz"));
    assert!(message.contains("zz"), "{message}");
}

// -------------------------------------------------------------------- reload ---

/// One button reply on B4: `62 <index> 00 <kind> <data×3>`.
fn button_reply(index: u8, kind: u8, data: [u8; BUTTON_DATA_LEN]) -> Vec<u8> {
    frame(
        0xb4,
        &[0x62, index, 0x00, kind, data[0], data[1], data[2]],
        LONG_LEN,
    )
}

/// `nine_buttons` as the mouse sends them, one reply per `M5_8K_SLOTS` slot
/// in order: `(slot, kind, data)`.
const RELOAD_BUTTONS: [(u8, u8, [u8; BUTTON_DATA_LEN]); 9] = [
    (0x00, 0x01, [0x01, 0x00, 0x00]),
    (0x02, 0x01, [0x02, 0x00, 0x00]),
    (0x01, 0x01, [0x04, 0x00, 0x00]),
    (0x03, 0x02, [0x00, 0x0a, 0x00]),
    (0x04, 0x02, [0x00, 0x3a, 0x00]),
    (0x0e, 0x03, [0xe9, 0x00, 0x00]),
    (0x0d, 0x00, [0x0c, 0x6f, 0x00]),
    (0x0a, 0x01, [0x10, 0x00, 0x00]),
    (0x0b, 0x09, [0x00, 0x00, 0x00]),
];

/// Base info, then the first `buttons` of `RELOAD_BUTTONS`.
fn queue_mouse_state(mouse: &UnixDatagram, base_info: &[u8], buttons: usize) {
    reply(mouse, &frame(0xb4, base_info, LONG_LEN));
    for &(index, kind, data) in &RELOAD_BUTTONS[..buttons] {
        reply(mouse, &button_reply(index, kind, data));
    }
}

/// What probe would have left: profile 2 active at 1000 Hz, plus identity
/// that reload must not touch. The mouse is then queued as profile 1 at 2000 Hz.
fn probed_device() -> (Device, KeychronBackend) {
    let before = info(&BASE_INFO_PROFILE_2);
    let mut device = Device::new(
        ModelId::new(BusType::Usb, 0x3434, 0xd048),
        "Keychron M5 8K",
        "keychron",
    );
    device.devnode = Some("/dev/hidraw-fake-keychron".into());
    device.firmware_version = "1.0.4".to_string();
    device.profiles = profiles(&before, 5, &nine_buttons()).expect("profiles");
    let backend = KeychronBackend {
        dialect: Dialect::EightK,
        base_info: before,
        buttons: M5_8K_SLOTS.to_vec(),
    };
    (device, backend)
}

/// `TX B3: 06`, then `TX B3: 62 <index>` for each listed slot, in order.
#[test]
fn reload_asks_for_base_info_then_each_listed_button() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = probed_device();
    queue_mouse_state(&mouse, &BASE_INFO_2000HZ, 9);

    backend.reload(&mut device, &mut node).expect("reload");

    assert_eq!(
        sent(&mouse),
        frame(0xb3, &[0x06], LONG_LEN),
        "base info first"
    );
    for index in [0x00, 0x02, 0x01, 0x03, 0x04, 0x0e, 0x0d, 0x0a, 0x0b] {
        assert_eq!(
            sent(&mouse),
            frame(0xb3, &[0x62, index], LONG_LEN),
            "button {index:#04x}"
        );
    }
    assert_nothing_sent(&mouse);
}

/// The device ends up describing the mouse as it is now, not as probed.
#[test]
fn reload_replaces_the_profiles_with_what_the_mouse_reports() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = probed_device();
    queue_mouse_state(&mouse, &BASE_INFO_2000HZ, 9);

    backend.reload(&mut device, &mut node).expect("reload");

    assert_eq!(device.profiles.len(), 5);
    let profile = active(&device.profiles);
    assert_eq!(profile.index, 0, "the mouse moved to profile 1");
    assert_eq!(profile.report_rate, 2000);
    let dpis: Vec<Dpi> = profile.resolutions.iter().map(|r| r.dpi).collect();
    assert_eq!(
        dpis,
        [1400, 1800, 2400, 3200, 5000].map(Dpi::Single).to_vec()
    );
    let actions: Vec<ButtonAction> = profile.buttons.iter().map(|b| b.action.clone()).collect();
    assert_eq!(
        actions,
        vec![
            ButtonAction::Button(1),
            ButtonAction::Button(2),
            ButtonAction::Button(3),
            ButtonAction::Key(34),
            ButtonAction::Key(59),
            ButtonAction::Key(115),
            ButtonAction::Special(SpecialAction::WheelDown),
            ButtonAction::Button(5),
            ButtonAction::Unknown,
        ]
    );
    let old = &device.profiles[1];
    assert!(
        old.disabled && !old.is_active,
        "profile 2 isn't active any more"
    );
    assert!(
        old.resolutions.is_empty() && old.buttons.is_empty(),
        "and nothing current is known about it"
    );
}

/// Commit builds `OP_SET_DPI` from the cache, so a stale cache would write old
/// values back over the mouse's.
#[test]
fn reload_refreshes_the_cached_base_info() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = probed_device();
    queue_mouse_state(&mouse, &BASE_INFO_2000HZ, 9);

    backend.reload(&mut device, &mut node).expect("reload");

    assert_eq!(backend.base_info, info(&BASE_INFO_2000HZ));
}

/// A change staged but not committed is gone afterwards.
#[test]
fn reload_drops_staged_changes() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = probed_device();
    device.profiles[1].report_rate = 500;
    device.profiles[1].is_dirty = true;
    assert!(device.is_dirty(), "precondition: something is staged");
    queue_mouse_state(&mouse, &BASE_INFO_2000HZ, 9);

    backend.reload(&mut device, &mut node).expect("reload");

    assert!(!device.is_dirty(), "nothing is staged after a reload");
    assert!(
        device.profiles.iter().all(|p| p.report_rate != 500),
        "the staged rate is gone"
    );
}

/// Which device this is doesn't change on a reload.
#[test]
fn reload_keeps_the_device_identity() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = probed_device();
    queue_mouse_state(&mouse, &BASE_INFO_2000HZ, 9);

    backend.reload(&mut device, &mut node).expect("reload");

    assert_eq!(device.name, "Keychron M5 8K");
    assert_eq!(device.driver, "keychron");
    assert_eq!(device.firmware_version, "1.0.4");
    assert_eq!(
        device.devnode.as_deref(),
        Some(std::path::Path::new("/dev/hidraw-fake-keychron"))
    );
    assert_eq!(
        (device.model.vendor, device.model.product),
        (0x3434, 0xd048)
    );
}

/// Button 3 (slot `0x03`) never answers. All or nothing: the device and the cache
/// are exactly as before. `Device` has no `PartialEq`, so compare the `Debug`
/// output, which covers every field. Slow: waits out the real deadline.
#[test]
fn a_failed_reload_leaves_the_device_and_cache_untouched() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = probed_device();
    let device_before = format!("{device:?}");
    let cache_before = backend.base_info.clone();
    queue_mouse_state(&mouse, &BASE_INFO_2000HZ, 3);

    let err = backend
        .reload(&mut device, &mut node)
        .expect_err("button 0x03 is silent");

    assert!(matches!(err, Error::Timeout { .. }), "got {err:?}");
    assert_eq!(format!("{device:?}"), device_before, "device half-updated");
    assert_eq!(backend.base_info, cache_before, "cache half-updated");
}

/// The backend remembers the dialect probe chose. A hardcoded `EightK` would
/// send here; an unsupported one must send nothing.
#[test]
fn reload_talks_in_the_backends_dialect() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = probed_device();
    backend.dialect = Dialect::FourK;
    let device_before = format!("{device:?}");

    let err = backend
        .reload(&mut device, &mut node)
        .expect_err("4K isn't supported");

    assert!(matches!(err, Error::Unsupported(_)), "got {err:?}");
    assert_nothing_sent(&mouse);
    assert_eq!(format!("{device:?}"), device_before);
}

// ------------------------------------------------------------- read_profiles ---

/// `TX B3: 06`, then `TX B3: 62 <index>` per listed slot, and nothing more.
#[test]
fn read_profiles_asks_for_base_info_then_each_listed_button() {
    let (mut node, mouse) = fake_mouse();
    queue_mouse_state(&mouse, &BASE_INFO_2000HZ, 9);

    Keychron::new(&mut node, Dialect::EightK)
        .read_profiles(&M5_8K_SLOTS)
        .expect("read");

    assert_eq!(
        sent(&mouse),
        frame(0xb3, &[0x06], LONG_LEN),
        "base info first"
    );
    for index in [0x00, 0x02, 0x01, 0x03, 0x04, 0x0e, 0x0d, 0x0a, 0x0b] {
        assert_eq!(
            sent(&mouse),
            frame(0xb3, &[0x62, index], LONG_LEN),
            "button {index:#04x}"
        );
    }
    assert_nothing_sent(&mouse);
}

/// The backend caches this, so it must be the reply itself, parsed.
#[test]
fn read_profiles_returns_the_base_info_it_read() {
    let (mut node, mouse) = fake_mouse();
    queue_mouse_state(&mouse, &BASE_INFO_2000HZ, 9);

    let (base_info, _) = Keychron::new(&mut node, Dialect::EightK)
        .read_profiles(&M5_8K_SLOTS)
        .expect("read");

    assert_eq!(base_info, info(&BASE_INFO_2000HZ));
}

/// Profile 1 active at 2000 Hz, five stages, the nine queued buttons decoded.
#[test]
fn read_profiles_builds_the_profiles_from_the_replies() {
    let (mut node, mouse) = fake_mouse();
    queue_mouse_state(&mouse, &BASE_INFO_2000HZ, 9);

    let (_, profiles) = Keychron::new(&mut node, Dialect::EightK)
        .read_profiles(&M5_8K_SLOTS)
        .expect("read");

    assert_eq!(profiles.len(), 5);
    let profile = active(&profiles);
    assert_eq!(profile.index, 0);
    assert_eq!(profile.report_rate, 2000);
    let dpis: Vec<Dpi> = profile.resolutions.iter().map(|r| r.dpi).collect();
    assert_eq!(
        dpis,
        [1400, 1800, 2400, 3200, 5000].map(Dpi::Single).to_vec()
    );
    let actions: Vec<ButtonAction> = profile.buttons.iter().map(|b| b.action.clone()).collect();
    assert_eq!(
        actions,
        vec![
            ButtonAction::Button(1),
            ButtonAction::Button(2),
            ButtonAction::Button(3),
            ButtonAction::Key(34),
            ButtonAction::Key(59),
            ButtonAction::Key(115),
            ButtonAction::Special(SpecialAction::WheelDown),
            ButtonAction::Button(5),
            ButtonAction::Unknown,
        ]
    );
}

/// `[16] = 03`: the stage count comes from the raw reply, since `BaseInfo`
/// doesn't keep it. Three stages, not five slots.
#[test]
fn read_profiles_takes_the_stage_count_from_byte_16() {
    let (mut node, mouse) = fake_mouse();
    queue_mouse_state(&mouse, &BASE_INFO_3_STAGES, 9);

    let (_, profiles) = Keychron::new(&mut node, Dialect::EightK)
        .read_profiles(&M5_8K_SLOTS)
        .expect("read");

    let dpis: Vec<Dpi> = active(&profiles)
        .resolutions
        .iter()
        .map(|r| r.dpi)
        .collect();
    assert_eq!(dpis, [1400, 1800, 2400].map(Dpi::Single).to_vec());
}

/// Slot `0x03` never answers: the whole read fails, no partial result.
/// Slow: waits out the real deadline.
#[test]
fn a_silent_button_fails_read_profiles() {
    let (mut node, mouse) = fake_mouse();
    queue_mouse_state(&mouse, &BASE_INFO_2000HZ, 3);

    let err = Keychron::new(&mut node, Dialect::EightK)
        .read_profiles(&M5_8K_SLOTS)
        .expect_err("button 0x03 is silent");

    assert!(matches!(err, Error::Timeout { .. }), "got {err:?}");
}

// ---------------------------------------------------- backend set_active_profile ---

fn ack(opcode: u8) -> Vec<u8> {
    frame(0xb6, &[0xe4, 0x00, opcode], SHORT_LEN)
}

/// `TX B5: 0e 00 05`, then the reload: `B3 06` and `B3 62 <index>` ×9.
#[test]
fn backend_switch_sends_the_switch_then_reloads() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = probed_device();
    reply(&mouse, &ack(0x0e));
    queue_mouse_state(&mouse, &BASE_INFO_2000HZ, 9);

    backend
        .set_active_profile(&mut device, &mut node, 0)
        .expect("switch");

    assert_eq!(
        sent(&mouse),
        frame(0xb5, &[0x0e, 0x00, 0x05], SHORT_LEN),
        "the switch first"
    );
    assert_eq!(
        sent(&mouse),
        frame(0xb3, &[0x06], LONG_LEN),
        "then base info"
    );
    for index in [0x00, 0x02, 0x01, 0x03, 0x04, 0x0e, 0x0d, 0x0a, 0x0b] {
        assert_eq!(
            sent(&mouse),
            frame(0xb3, &[0x62, index], LONG_LEN),
            "button {index:#04x}"
        );
    }
    assert_nothing_sent(&mouse);
}

/// The device was on profile 2; afterwards profile 1 is the filled one.
#[test]
fn backend_switch_fills_the_new_profile() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = probed_device();
    reply(&mouse, &ack(0x0e));
    queue_mouse_state(&mouse, &BASE_INFO_2000HZ, 9);

    backend
        .set_active_profile(&mut device, &mut node, 0)
        .expect("switch");

    assert_eq!(active(&device.profiles).index, 0);
    assert!(
        !device.profiles[0].resolutions.is_empty(),
        "profile 1 was read"
    );
    assert!(
        device.profiles[1].disabled && device.profiles[1].buttons.is_empty(),
        "profile 2 is stale now"
    );
    assert_eq!(backend.base_info, info(&BASE_INFO_2000HZ));
}

/// Synthetic status `01`: the mouse refused, so no reload, nothing changed.
#[test]
fn a_refused_switch_leaves_the_device_untouched() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = probed_device();
    let before = format!("{device:?}");
    reply(&mouse, &frame(0xb6, &[0xe4, 0x01, 0x0e], SHORT_LEN));

    let err = backend
        .set_active_profile(&mut device, &mut node, 0)
        .expect_err("status 01");

    assert!(matches!(err, Error::Commit(_)), "got {err:?}");
    assert_eq!(sent(&mouse), frame(0xb5, &[0x0e, 0x00, 0x05], SHORT_LEN));
    assert_nothing_sent(&mouse);
    assert_eq!(format!("{device:?}"), before);
}

/// The D-Bus index is a `u32`. 256 must not wrap to profile 1.
#[test]
fn a_profile_index_past_a_byte_is_refused_before_sending() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = probed_device();

    let err = backend
        .set_active_profile(&mut device, &mut node, 256)
        .expect_err("no profile 256");

    assert!(
        matches!(
            err,
            Error::NoSuchIndex {
                kind: "profile",
                index: 256
            }
        ),
        "got {err:?}"
    );
    assert_nothing_sent(&mouse);
}

/// Fits a byte but there are only five: the mouse-level setter refuses.
#[test]
fn a_sixth_profile_is_refused_before_sending() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = probed_device();

    let err = backend
        .set_active_profile(&mut device, &mut node, 5)
        .expect_err("no profile 6");

    expect_invalid(&err);
    assert_nothing_sent(&mouse);
}

// ------------------------------------------------------------- backend commit ---

/// A freshly read device whose cache agrees with it: profile 1 active, 2000 Hz,
/// stage 3 of 1400 1800 2400 3200 5000.
fn read_device() -> (Device, KeychronBackend) {
    let now = info(&BASE_INFO_2000HZ);
    let mut device = Device::new(
        ModelId::new(BusType::Usb, 0x3434, 0xd048),
        "Keychron M5 8K",
        "keychron",
    );
    device.profiles = profiles(&now, 5, &nine_buttons()).expect("profiles");
    let backend = KeychronBackend {
        dialect: Dialect::EightK,
        base_info: now,
        buttons: M5_8K_SLOTS.to_vec(),
    };
    (device, backend)
}

#[test]
fn commit_with_nothing_staged_sends_nothing() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = read_device();

    backend
        .commit(&mut device, &mut node)
        .expect("nothing to do");

    assert_nothing_sent(&mouse);
}

/// Piper button 2 (middle) is slot `0x01`, not `0x02`: the list, not the
/// position, picks the slot. Back is mask `08`: `TX B3: 52 01 00 01 08 00 00`.
#[test]
fn a_changed_button_is_written_to_its_listed_slot() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = read_device();
    device.profiles[0].buttons[2]
        .set_action(ButtonAction::Button(4))
        .expect("stage");
    reply(&mouse, &ack(0x52));

    backend.commit(&mut device, &mut node).expect("commit");

    assert_eq!(
        sent(&mouse),
        frame(0xb3, &[0x52, 0x01, 0x00, 0x01, 0x08, 0x00, 0x00], LONG_LEN)
    );
    assert_nothing_sent(&mouse);
    assert!(
        !device.is_dirty(),
        "committed changes aren't staged any more"
    );
}

/// No per-stage setter, so one changed stage sends the whole table with the
/// active stage and count. 5050 = `0x13ba`.
#[test]
fn a_changed_dpi_sends_the_whole_table() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = read_device();
    device.profiles[0].resolutions[4]
        .set_dpi(Dpi::Single(5050))
        .expect("stage");
    reply(&mouse, &ack(0x40));

    backend.commit(&mut device, &mut node).expect("commit");

    assert_eq!(
        sent(&mouse),
        frame(
            0xb5,
            &[
                0x40, 0x02, 0x02, 0x02, 0x78, 0x05, 0x08, 0x07, 0x60, 0x09, 0x80, 0x0c, 0xba, 0x13,
                0x05
            ],
            SHORT_LEN
        )
    );
    assert_nothing_sent(&mouse);
    assert!(!device.is_dirty());
}

/// Profile 1 active, stage 3 of 1400 1800 2400, as read: three resolutions,
/// not five.
fn read_three_stage_device() -> (Device, KeychronBackend) {
    let now = info(&BASE_INFO_3_STAGES);
    let mut device = Device::new(
        ModelId::new(BusType::Usb, 0x3434, 0xd048),
        "Keychron M5 8K",
        "keychron",
    );
    device.profiles = profiles(&now, 3, &nine_buttons()).expect("profiles");
    let backend = KeychronBackend {
        dialect: Dialect::EightK,
        base_info: now,
        buttons: M5_8K_SLOTS.to_vec(),
    };
    (device, backend)
}

/// Count `03` on the wire, so the mouse keeps three stages. The unused slots
/// carry copies of the last level, as the mouse stores them. 1450 = `0x05aa`.
#[test]
fn a_three_stage_dpi_change_keeps_three_stages() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = read_three_stage_device();
    device.profiles[0].resolutions[0]
        .set_dpi(Dpi::Single(1450))
        .expect("stage");
    reply(&mouse, &ack(0x40));

    backend.commit(&mut device, &mut node).expect("commit");

    assert_eq!(
        sent(&mouse),
        frame(
            0xb5,
            &[
                0x40, 0x02, 0x02, 0x02, 0xaa, 0x05, 0x08, 0x07, 0x60, 0x09, 0x60, 0x09, 0x60, 0x09,
                0x03
            ],
            SHORT_LEN
        )
    );
    assert_nothing_sent(&mouse);
    assert!(!device.is_dirty());
}

/// The cache holds all five slots, padded the way base info would read back.
/// Otherwise the next commit compares against slots the mouse doesn't have.
#[test]
fn a_three_stage_commit_pads_the_cache_like_the_mouse() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = read_three_stage_device();
    device.profiles[0].resolutions[0]
        .set_dpi(Dpi::Single(1450))
        .expect("stage");
    reply(&mouse, &ack(0x40));

    backend.commit(&mut device, &mut node).expect("commit");

    assert_eq!(backend.base_info.dpi, [1450, 1800, 2400, 2400, 2400]);
    assert_eq!(backend.base_info.active_dpi, 2);
}

/// 2000 Hz to 1000 Hz is rate index 2: the captured `SET_POLLING_1000`.
#[test]
fn a_changed_report_rate_sends_its_index() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = read_device();
    device.profiles[0].set_report_rate(1000).expect("stage");
    reply(&mouse, &ack(0x41));

    backend.commit(&mut device, &mut node).expect("commit");

    let mut expected = vec![0xb5];
    expected.extend_from_slice(&SET_POLLING_1000);
    assert_eq!(sent(&mouse), expected);
    assert_nothing_sent(&mouse);
    assert!(!device.is_dirty());
}

/// Synthetic status `01`. The changes stay staged so the user can retry, and
/// the daemon resyncs.
#[test]
fn a_refused_write_leaves_the_changes_staged() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = read_device();
    device.profiles[0].resolutions[4]
        .set_dpi(Dpi::Single(5050))
        .expect("stage");
    reply(&mouse, &frame(0xb6, &[0xe4, 0x01, 0x40], SHORT_LEN));

    let err = backend
        .commit(&mut device, &mut node)
        .expect_err("status 01");

    assert!(matches!(err, Error::Commit(_)), "got {err:?}");
    assert!(
        device.is_dirty(),
        "nothing was confirmed, so nothing is cleared"
    );
}

/// Button 9 passes `set_action` (it's a Button) but has no mask bit. Refused
/// before anything goes out.
#[test]
fn a_binding_the_mouse_cannot_hold_is_refused_before_sending() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = read_device();
    device.profiles[0].buttons[0]
        .set_action(ButtonAction::Button(9))
        .expect("stage");

    let err = backend
        .commit(&mut device, &mut node)
        .expect_err("no mask bit for 9");

    expect_invalid(&err);
    assert_nothing_sent(&mouse);
    assert!(device.is_dirty());
}

/// Every setter writes to whichever profile is active, so a change staged on
/// an inactive one has nowhere to go. Policy, not captured.
#[test]
fn changes_to_an_inactive_profile_are_refused() {
    let (mut node, mouse) = fake_mouse();
    let (mut device, mut backend) = read_device();
    device.profiles[2].is_dirty = true;

    let err = backend
        .commit(&mut device, &mut node)
        .expect_err("profile 3 isn't active");

    expect_invalid(&err);
    assert_nothing_sent(&mouse);
}
