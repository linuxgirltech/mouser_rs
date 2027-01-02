//! Unit tests for `driver::razer`, compiled into it via `#[path]`.
//!
//! Expected bytes come from the captures: requests both mice answered to,
//! and what they answered (captures/razer-deathadder-essential,
//! captures/razer-basilisk-v3). Descriptors were read through sysfs.
//!
//! Written against the skeleton, so most of these panic on `todo!()` until
//! the bodies are filled in.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::*;
use crate::db::DeviceDb;
use crate::error::Error;
use crate::types::{BusType, ButtonAction, DeviceType, Dpi, MacroEvent, SpecialAction};

// ---------------------------------------------------------------- helpers ---

/// A full report from its leading bytes and CRC, zeros between.
fn wire(head: &[u8], crc: u8) -> [u8; REPORT_LEN] {
    let mut bytes = [0u8; REPORT_LEN];
    bytes[..head.len()].copy_from_slice(head);
    bytes[88] = crc;
    bytes
}

fn padded(args: &[u8], len: usize) -> Vec<u8> {
    let mut v = args.to_vec();
    v.resize(len, 0);
    v
}

/// A request built by hand, not through `Report::request`, so a test of a
/// builder doesn't lean on another.
fn req(command: Command, size: usize, args: &[u8]) -> Report {
    Report {
        status: Status::New,
        class: command.0,
        command: command.1,
        args: padded(args, size),
    }
}

fn answer(request: &Report, status: Status, args: &[u8]) -> Report {
    Report {
        status,
        class: request.class,
        command: request.command,
        args: args.to_vec(),
    }
}

fn info(product: u16, name: &str) -> HidInfo {
    HidInfo {
        bus: BusType::Usb,
        vendor: VENDOR_RAZER,
        product,
        name: name.to_string(),
        phys: "test".to_string(),
    }
}

fn shipped(product: u16) -> DeviceEntry {
    let db = DeviceDb::load_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../devices"))
        .expect("the shipped database");
    db.find(BusType::Usb, VENDOR_RAZER, product)
        .expect("a .device file for it")
        .clone()
}

/// A fresh directory under the system temp dir, named by pid and test.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pipsqueak-razer-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

/// A node that fails any ioctl: proves a code path never asked it anything.
fn dev_null(vendor: u16) -> HidrawDevice {
    let file = fs::File::open("/dev/null").expect("open /dev/null");
    HidrawDevice::from_parts(
        file,
        "/dev/null",
        HidInfo {
            bus: BusType::Usb,
            vendor,
            product: 0x0099,
            name: "not a real mouse".to_string(),
            phys: "test".to_string(),
        },
    )
}

// ------------------------------------------------------------------- fake ---

enum Reply {
    Args(Vec<u8>),
    NotSupported,
    Failure,
}

/// Answers by exact request. Anything else panics, which is how a test
/// shows a request wasn't sent.
struct Fake {
    table: Vec<(Report, Reply)>,
    sent: Vec<Report>,
}

impl Fake {
    fn new() -> Self {
        Self {
            table: Vec::new(),
            sent: Vec::new(),
        }
    }

    fn on(mut self, request: Report, reply: Reply) -> Self {
        self.table.push((request, reply));
        self
    }

    /// Answers each button's read. `echo` is the third byte: 01 on the
    /// DeathAdder whatever is asked, 00 on the others.
    fn with_buttons(mut self, echo: u8, buttons: &[(u8, Block)]) -> Self {
        for (id, block) in buttons {
            let mut args = vec![VARSTORE, *id, echo];
            args.extend_from_slice(block);
            self = self.on(
                req(GET_BUTTON, 0x0a, &[VARSTORE, *id, 0x00]),
                Reply::Args(args),
            );
        }
        self
    }
}

impl Exchange for Fake {
    fn exchange(&mut self, request: &Report) -> Result<Report> {
        self.sent.push(request.clone());
        let (_, reply) = self
            .table
            .iter()
            .find(|(known, _)| known == request)
            .unwrap_or_else(|| panic!("unexpected request {request:02x?}"));
        match reply {
            Reply::Args(args) => Ok(answer(request, Status::Ok, args)),
            Reply::NotSupported => Err(Error::Unsupported("not supported")),
            Reply::Failure => Err(Error::Commit("failure".to_string())),
        }
    }
}

// ------------------------------------------------------- captured answers ---

const DEATHADDER_FIRMWARE: [u8; 2] = [0x01, 0x00];
const BASILISK_FIRMWARE: [u8; 2] = [0x01, 0x02];
const POLL_1000: [u8; 1] = [0x01];

/// Stored, active 1, one stage: 1700.
const DEATHADDER_STAGES: [u8; 10] = [0x01, 0x01, 0x01, 0x01, 0x06, 0xa4, 0x06, 0xa4, 0x00, 0x00];

/// Stored, active 5, five stages: 400 800 1600 3200 6400.
const BASILISK_STAGES: [u8; 38] = [
    0x01, 0x05, 0x05, 0x01, 0x01, 0x90, 0x01, 0x90, 0x00, 0x00, 0x02, 0x03, 0x20, 0x03, 0x20, 0x00,
    0x00, 0x03, 0x06, 0x40, 0x06, 0x40, 0x00, 0x00, 0x04, 0x0c, 0x80, 0x0c, 0x80, 0x00, 0x00, 0x05,
    0x19, 0x00, 0x19, 0x00, 0x00, 0x00,
];

const DEATHADDER_LOGO_BRIGHTNESS: [u8; 3] = [0x01, 0x04, 0xff];
const BASILISK_LOGO_BRIGHTNESS: [u8; 3] = [0x01, 0x04, 0xb2];
const BASILISK_WHEEL_BRIGHTNESS: [u8; 3] = [0x01, 0x01, 0xb2];

/// Static, green. `00 28` at 3..5 is undecoded.
const DEATHADDER_LOGO_EFFECT: [u8; 12] = [
    0x00, 0x04, 0x01, 0x00, 0x28, 0x01, 0x00, 0xff, 0x00, 0x00, 0x00, 0x00,
];
const BASILISK_LOGO_EFFECT: [u8; 12] = [
    0x00, 0x04, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];
const BASILISK_WHEEL_EFFECT: [u8; 12] = [
    0x00, 0x01, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

fn basilisk_stages() -> Stages {
    Stages {
        active: 5,
        dpis: vec![
            (400, 400),
            (800, 800),
            (1600, 1600),
            (3200, 3200),
            (6400, 6400),
        ],
    }
}

// ------------------------------------------------------------ descriptors ---

/// Boot mouse, then the config Feature. The config node.
const DEATHADDER_IFACE0: [u8; 94] = [
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x05,
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x01, 0x95, 0x03, 0x81, 0x03,
    0x06, 0x00, 0xff, 0x09, 0x40, 0x75, 0x08, 0x95, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x81, 0x02, 0x05,
    0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0x09, 0x30, 0x09,
    0x31, 0x16, 0x00, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06, 0xc0, 0x06, 0x00,
    0xff, 0x09, 0x02, 0x15, 0x00, 0x25, 0x00, 0x75, 0x08, 0x95, 0x5a, 0xb1, 0x01, 0xc0,
];

/// Keyboard, consumer, system, vendor: report IDs 1-5.
const DEATHADDER_IFACE1: [u8; 159] = [
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00,
    0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x19, 0x00, 0x2a, 0xff, 0x00, 0x15, 0x00, 0x26,
    0xff, 0x00, 0x75, 0x08, 0x95, 0x0e, 0x81, 0x00, 0xc0, 0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, 0x85,
    0x02, 0x19, 0x00, 0x2a, 0x3c, 0x02, 0x15, 0x00, 0x26, 0x3c, 0x02, 0x95, 0x01, 0x75, 0x10, 0x81,
    0x00, 0x75, 0x08, 0x95, 0x0d, 0x81, 0x01, 0xc0, 0x05, 0x01, 0x09, 0x80, 0xa1, 0x01, 0x85, 0x03,
    0x19, 0x81, 0x29, 0x83, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x03, 0x81, 0x02, 0x95, 0x05,
    0x81, 0x01, 0x75, 0x08, 0x95, 0x0e, 0x81, 0x01, 0xc0, 0x05, 0x01, 0x09, 0x00, 0xa1, 0x01, 0x85,
    0x04, 0x09, 0x03, 0x15, 0x00, 0x26, 0xff, 0x00, 0x35, 0x00, 0x46, 0xff, 0x00, 0x75, 0x08, 0x95,
    0x0f, 0x81, 0x00, 0xc0, 0x05, 0x01, 0x09, 0x00, 0xa1, 0x01, 0x85, 0x05, 0x09, 0x03, 0x15, 0x00,
    0x26, 0xff, 0x00, 0x35, 0x00, 0x46, 0xff, 0x00, 0x75, 0x08, 0x95, 0x0f, 0x81, 0x00, 0xc0,
];

/// Boot mouse only: no vendor page.
const BASILISK_IFACE0: [u8; 79] = [
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x05,
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x01, 0x95, 0x0b, 0x81, 0x03,
    0x05, 0x0c, 0x0a, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0x05,
    0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0x09, 0x30, 0x09,
    0x31, 0x16, 0x00, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06, 0xc0, 0xc0,
];

/// Consumer page wrapping the config Feature. The config node.
const BASILISK_IFACE3: [u8; 22] = [
    0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, 0x06, 0x00, 0xff, 0x09, 0x02, 0x15, 0x00, 0x25, 0x01, 0x75,
    0x08, 0x95, 0x5a, 0xb1, 0x01, 0xc0,
];

/// The C-18's config node: 0xFF00, unnumbered, but an 8-byte Feature.
const C18_IFACE2: [u8; 32] = [
    0x06, 0x00, 0xff, 0x0a, 0x00, 0xff, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x09, 0x20, 0x75,
    0x08, 0x95, 0x40, 0x81, 0x02, 0x09, 0x21, 0x91, 0x02, 0x09, 0x22, 0x95, 0x08, 0xb1, 0x02, 0xc0,
];

/// Pro Click V2 Vertical on the cable (00c7): boot mouse, then the config Feature.
const PRO_CLICK_IFACE0: [u8; 94] = [
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x05,
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x01, 0x95, 0x0b, 0x81, 0x03,
    0x05, 0x0c, 0x0a, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0x05,
    0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0x09, 0x30, 0x09,
    0x31, 0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06, 0xc0, 0x06, 0x00,
    0xff, 0x09, 0x02, 0x15, 0x00, 0x25, 0x01, 0x75, 0x08, 0x95, 0x5a, 0xb1, 0x01, 0xc0,
];

/// Its receiver (00c8): the same shape. The config node.
const PRO_CLICK_RECEIVER_IFACE0: [u8; 100] = [
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x05,
    0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x01, 0x95, 0x03, 0x81, 0x03,
    0x75, 0x01, 0x95, 0x08, 0x81, 0x03, 0x05, 0x0c, 0x0a, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x75,
    0x08, 0x95, 0x01, 0x81, 0x06, 0x05, 0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95,
    0x01, 0x81, 0x06, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10, 0x95,
    0x02, 0x81, 0x06, 0xc0, 0x06, 0x00, 0xff, 0x09, 0x02, 0x15, 0x00, 0x25, 0x01, 0x75, 0x08, 0x95,
    0x5a, 0xb1, 0x01, 0xc0,
];

/// Receiver iface 1: keyboard and vendor reports, one of them on page
/// 0xFF00, but numbered (report 0x0a).
const PRO_CLICK_RECEIVER_IFACE1: [u8; 314] = [
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00,
    0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x19, 0x00, 0x2a, 0xff, 0x00, 0x15, 0x00, 0x26,
    0xff, 0x00, 0x75, 0x08, 0x95, 0x0e, 0x81, 0x00, 0x05, 0x08, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00,
    0x25, 0x01, 0x75, 0x01, 0x95, 0x03, 0x91, 0x02, 0x95, 0x05, 0x91, 0x01, 0xc0, 0x05, 0x01, 0x09,
    0x02, 0xa1, 0x01, 0x85, 0x0a, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x06, 0x15,
    0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x06, 0x81, 0x02, 0x75, 0x01, 0x95, 0x02, 0x81, 0x03, 0x06,
    0x00, 0xff, 0x09, 0x40, 0x75, 0x08, 0x95, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x81, 0x02, 0x05, 0x01,
    0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0x09, 0x30, 0x09, 0x31,
    0x16, 0x00, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02, 0x81, 0x06, 0xc0, 0xc0, 0x05, 0x0c,
    0x09, 0x01, 0xa1, 0x01, 0x85, 0x02, 0x19, 0x00, 0x2a, 0x3c, 0x02, 0x15, 0x00, 0x26, 0x3c, 0x02,
    0x95, 0x01, 0x75, 0x10, 0x81, 0x00, 0x75, 0x08, 0x95, 0x0d, 0x81, 0x01, 0xc0, 0x05, 0x01, 0x09,
    0x80, 0xa1, 0x01, 0x85, 0x03, 0x19, 0x81, 0x29, 0x83, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95,
    0x03, 0x81, 0x02, 0x95, 0x05, 0x81, 0x01, 0x75, 0x08, 0x95, 0x0e, 0x81, 0x01, 0xc0, 0x05, 0x01,
    0x09, 0x00, 0xa1, 0x01, 0x85, 0x04, 0x09, 0x03, 0x15, 0x00, 0x26, 0xff, 0x00, 0x35, 0x00, 0x46,
    0xff, 0x00, 0x75, 0x08, 0x95, 0x0f, 0x81, 0x00, 0xc0, 0x05, 0x01, 0x09, 0x00, 0xa1, 0x01, 0x85,
    0x05, 0x09, 0x03, 0x15, 0x00, 0x26, 0xff, 0x00, 0x35, 0x00, 0x46, 0xff, 0x00, 0x75, 0x08, 0x95,
    0x0f, 0x81, 0x00, 0xc0, 0x05, 0x01, 0x09, 0x00, 0xa1, 0x01, 0x85, 0x08, 0x09, 0x03, 0x15, 0x00,
    0x26, 0xff, 0x00, 0x35, 0x00, 0x46, 0xff, 0x00, 0x75, 0x08, 0x95, 0x0f, 0x81, 0x00, 0xc0, 0x05,
    0x01, 0x09, 0x00, 0xa1, 0x01, 0x85, 0x09, 0x09, 0x03, 0x15, 0x00, 0x26, 0xff, 0x00, 0x35, 0x00,
    0x46, 0xff, 0x00, 0x75, 0x08, 0x95, 0x0f, 0x81, 0x00, 0xc0,
];

fn config_node(descriptor: &[u8]) -> bool {
    Razer::is_config_node(&ReportDescriptor::parse(descriptor).expect("parses"))
}

// ----------------------------------------------------------------- status ---

#[test]
fn status_bytes_round_trip() {
    let known = [
        (0x00, Status::New),
        (0x01, Status::Busy),
        (0x02, Status::Ok),
        (0x03, Status::Failure),
        (0x04, Status::Timeout),
        (0x05, Status::NotSupported),
        (0x42, Status::Other(0x42)),
    ];
    for (byte, status) in known {
        assert_eq!(Status::from_byte(byte), status, "{byte:#04x}");
        assert_eq!(status.to_byte(), byte, "{status:?}");
    }
}

// ----------------------------------------------------------------- report ---

#[test]
fn a_request_pads_its_args_to_the_declared_size() {
    let request = Report::request(GET_STAGES, 0x26, &[VARSTORE]).unwrap();
    assert_eq!(request, req(GET_STAGES, 0x26, &[VARSTORE]));
    assert_eq!(request.args.len(), 0x26);
}

#[test]
fn a_request_with_more_args_than_its_size_is_an_error() {
    assert!(Report::request(GET_STAGES, 1, &[0x01, 0x02]).is_err());
}

#[test]
fn a_request_over_eighty_args_is_an_error() {
    assert!(Report::request(SET_STAGES, (ARGS_LEN + 1) as u8, &[]).is_err());
}

#[test]
fn requests_encode_as_the_mice_accepted_them() {
    // Captured with tid ff; all three mice answer 1f the same, and the
    // receiver only takes 00..7f. The CRC doesn't cover byte 1.
    let cases: [(&str, Report, [u8; REPORT_LEN]); 6] = [
        (
            "firmware",
            get_firmware().unwrap(),
            wire(&[0x00, 0x1f, 0x00, 0x00, 0x00, 0x02, 0x00, 0x81], 0x83),
        ),
        (
            "poll rate",
            get_poll_rate().unwrap(),
            wire(&[0x00, 0x1f, 0x00, 0x00, 0x00, 0x01, 0x00, 0x85], 0x84),
        ),
        (
            "stages",
            get_stages(VARSTORE).unwrap(),
            wire(
                &[0x00, 0x1f, 0x00, 0x00, 0x00, 0x26, 0x04, 0x86, 0x01],
                0xa5,
            ),
        ),
        (
            "logo brightness",
            get_brightness(0x04).unwrap(),
            wire(
                &[0x00, 0x1f, 0x00, 0x00, 0x00, 0x03, 0x0f, 0x84, 0x01, 0x04],
                0x8d,
            ),
        ),
        (
            "logo effect",
            get_effect(0x04).unwrap(),
            wire(
                &[0x00, 0x1f, 0x00, 0x00, 0x00, 0x0c, 0x0f, 0x82, 0x01, 0x04],
                0x84,
            ),
        ),
        (
            "set 1000 Hz",
            set_poll_rate(1000).unwrap(),
            wire(
                &[0x00, 0x1f, 0x00, 0x00, 0x00, 0x01, 0x00, 0x05, 0x01],
                0x05,
            ),
        ),
    ];
    for (name, request, expected) in cases {
        assert_eq!(request.to_bytes(), expected, "{name}");
    }
}

#[test]
fn the_stage_write_the_basilisk_took_encodes_byte_for_byte() {
    // Sent by razer_stage_write_test.py's restore, and stored, with tid ff.
    // The Basilisk ignores the tid on writes too (2026-12-18-tid-write.txt).
    let mut head = vec![0x00, 0x1f, 0x00, 0x00, 0x00, 0x26, 0x04, 0x06];
    head.extend_from_slice(&BASILISK_STAGES);
    let request = set_stages(VARSTORE, &basilisk_stages()).unwrap();
    assert_eq!(request.to_bytes(), wire(&head, 0x24));
}

#[test]
fn the_transaction_id_has_bit_7_clear() {
    // The Pro Click's receiver times out any id from 80 up, at once; wired
    // mice take all 256. captures/razer-pro-click-v2-vertical/2026-12-21-probe-receiver.txt
    assert_eq!(TRANSACTION_ID & 0x80, 0, "{TRANSACTION_ID:#04x}");
}

#[test]
fn crc_is_the_xor_of_bytes_2_to_87() {
    let stages = wire(
        &[0x00, 0xff, 0x00, 0x00, 0x00, 0x26, 0x04, 0x86, 0x01],
        0x00,
    );
    assert_eq!(crc(&stages), 0xa5);

    // Status, transaction id and the CRC byte itself are outside it.
    let mut other = stages;
    other[0] = 0x02;
    other[1] = 0x1f;
    other[88] = 0x77;
    assert_eq!(crc(&other), 0xa5);
}

/// The Basilisk's firmware answer: ok, 1.2.
fn firmware_answer() -> [u8; REPORT_LEN] {
    wire(
        &[0x02, 0xff, 0x00, 0x00, 0x00, 0x02, 0x00, 0x81, 0x01, 0x02],
        0x80,
    )
}

#[test]
fn parse_reads_an_answer() {
    let report = Report::parse(&firmware_answer()).unwrap();
    assert_eq!(
        report,
        Report {
            status: Status::Ok,
            class: 0x00,
            command: 0x81,
            args: vec![0x01, 0x02],
        }
    );
}

#[test]
fn parse_rejects_a_bad_crc() {
    let mut bytes = firmware_answer();
    bytes[88] ^= 0x01;
    assert!(Report::parse(&bytes).is_err());
}

#[test]
fn parse_rejects_a_short_report() {
    assert!(Report::parse(&firmware_answer()[..REPORT_LEN - 1]).is_err());
}

#[test]
fn parse_rejects_a_data_size_over_eighty() {
    let mut bytes = firmware_answer();
    bytes[5] = (ARGS_LEN + 1) as u8;
    bytes[88] = crc(&bytes);
    assert!(Report::parse(&bytes).is_err());
}

// ---------------------------------------------------------- check_answer ---

#[test]
fn an_ok_answer_that_echoes_the_request_passes() {
    let request = req(GET_FIRMWARE, 0x02, &[]);
    let reply = answer(&request, Status::Ok, &BASILISK_FIRMWARE);
    assert_eq!(check_answer(&request, reply.clone()).unwrap(), reply);
}

#[test]
fn not_supported_is_unsupported() {
    let request = req(GET_BRIGHTNESS, 0x03, &[VARSTORE, 0x04]);
    let reply = answer(&request, Status::NotSupported, &[]);
    assert!(matches!(
        check_answer(&request, reply),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn failure_is_a_commit_error() {
    let request = req(GET_BRIGHTNESS, 0x03, &[VARSTORE, 0x00]);
    let result = check_answer(&request, answer(&request, Status::Failure, &[]));
    assert!(matches!(result, Err(Error::Commit(_))), "{result:?}");
}

#[test]
fn timeout_is_not_linked() {
    // Its own error: a missing link is worth retrying, a failure isn't.
    let request = req(GET_FIRMWARE, 0x02, &[]);
    let result = check_answer(&request, answer(&request, Status::Timeout, &[]));
    assert!(matches!(result, Err(Error::NotLinked(_))), "{result:?}");
}

#[test]
fn an_answer_for_another_command_is_an_error() {
    let request = req(GET_FIRMWARE, 0x02, &[]);
    let mut reply = answer(&request, Status::Ok, &BASILISK_FIRMWARE);
    reply.command = 0x85;
    assert!(check_answer(&request, reply).is_err());
}

// --------------------------------------------------------- wait_out_busy ---

const TEST_NODE: &str = "/dev/hidraw-test";
const SHORT: Duration = Duration::from_millis(20);

fn firmware(status: Status) -> Report {
    answer(&req(GET_FIRMWARE, 0x02, &[]), status, &DEATHADDER_FIRMWARE)
}

#[test]
fn busy_three_times_then_ok_is_the_ok_answer_after_four_gets() {
    // What every read through the Pro Click's receiver looks like.
    let mut calls = 0;
    let got = wait_out_busy(
        Path::new(TEST_NODE),
        || {
            calls += 1;
            Ok(firmware(if calls <= 3 { Status::Busy } else { Status::Ok }))
        },
        REQUEST_TIMEOUT,
        BUSY_POLL,
    )
    .unwrap();
    assert_eq!(got, firmware(Status::Ok));
    assert_eq!(calls, 4);
}

#[test]
fn an_answer_on_the_first_get_is_one_call() {
    // Wired.
    let mut calls = 0;
    let got = wait_out_busy(
        Path::new(TEST_NODE),
        || {
            calls += 1;
            Ok(firmware(Status::Ok))
        },
        REQUEST_TIMEOUT,
        BUSY_POLL,
    )
    .unwrap();
    assert_eq!(got.status, Status::Ok);
    assert_eq!(calls, 1);
}

#[test]
fn it_sleeps_before_the_first_get() {
    let start = Instant::now();
    let mut first = None;
    wait_out_busy(
        Path::new(TEST_NODE),
        || {
            first.get_or_insert_with(|| start.elapsed());
            Ok(firmware(Status::Ok))
        },
        REQUEST_TIMEOUT,
        SHORT,
    )
    .unwrap();
    let first = first.unwrap();
    assert!(first >= SHORT, "first GET after {first:?}");
}

#[test]
fn busy_forever_times_out_on_the_node() {
    let start = Instant::now();
    let result = wait_out_busy(
        Path::new(TEST_NODE),
        || Ok(firmware(Status::Busy)),
        SHORT,
        BUSY_POLL,
    );
    let took = start.elapsed();
    assert!(
        matches!(&result, Err(Error::Timeout { path, .. }) if path == Path::new(TEST_NODE)),
        "{result:?}"
    );
    assert!(took >= SHORT, "gave up after {took:?}");
    // The timeout passed in, not REQUEST_TIMEOUT.
    assert!(took < REQUEST_TIMEOUT, "took {took:?}");
}

#[test]
fn an_answer_is_taken_even_with_no_time_left() {
    // The deadline is checked after each GET, so one always happens.
    let got = wait_out_busy(
        Path::new(TEST_NODE),
        || Ok(firmware(Status::Ok)),
        Duration::ZERO,
        BUSY_POLL,
    );
    assert_eq!(got.unwrap().status, Status::Ok);
}

#[test]
fn a_get_error_is_returned_without_retrying() {
    let mut calls = 0;
    let result = wait_out_busy(
        Path::new(TEST_NODE),
        || {
            calls += 1;
            Err(Error::Other("ioctl failed".to_string()))
        },
        REQUEST_TIMEOUT,
        BUSY_POLL,
    );
    assert!(matches!(result, Err(Error::Other(_))), "{result:?}");
    assert_eq!(calls, 1);
}

#[test]
fn a_failure_comes_back_as_is_for_check_answer() {
    let got = wait_out_busy(
        Path::new(TEST_NODE),
        || Ok(firmware(Status::Failure)),
        REQUEST_TIMEOUT,
        BUSY_POLL,
    );
    assert_eq!(got.unwrap().status, Status::Failure);
}

// ---------------------------------------------------------- poll rate ---

#[test]
fn poll_bytes_are_1000_over_hz() {
    // 01 02 08 are openrazer's. 04 read, written and timed on the Pro Click:
    // captures/razer-pro-click-v2-vertical/2026-12-21-poll-*.txt
    for (hz, byte) in [(1000, 0x01), (500, 0x02), (250, 0x04), (125, 0x08)] {
        assert_eq!(poll_byte(hz).unwrap(), byte, "{hz} Hz");
        assert_eq!(poll_hz(byte), Some(hz), "{byte:#04x}");
    }
}

#[test]
fn every_advertised_rate_has_a_byte() {
    for hz in REPORT_RATES {
        let byte = poll_byte(hz).unwrap();
        assert_eq!(poll_hz(byte), Some(hz), "{hz} Hz");
    }
}

#[test]
fn every_rate_with_a_byte_is_advertised() {
    // A mouse set to a rate Piper can't offer can't be set back to it.
    for byte in 0..=u8::MAX {
        if let Some(hz) = poll_hz(byte) {
            assert!(
                REPORT_RATES.contains(&hz),
                "{hz} Hz ({byte:#04x}) not in {REPORT_RATES:?}"
            );
        }
    }
}

#[test]
fn a_rate_with_no_byte_is_refused() {
    for hz in [0, 333, 2000] {
        assert!(poll_byte(hz).is_err(), "{hz} Hz");
    }
}

#[test]
fn an_unknown_poll_byte_is_none() {
    assert_eq!(poll_hz(0x42), None);
}

// ------------------------------------------------------------- stages ---

#[test]
fn the_deathadders_one_stage_decodes() {
    let stages = decode_stages(&padded(&DEATHADDER_STAGES, 0x26)).unwrap();
    assert_eq!(
        stages,
        Stages {
            active: 1,
            dpis: vec![(1700, 1700)],
        }
    );
}

#[test]
fn the_basilisks_five_stages_decode_with_the_fifth_active() {
    assert_eq!(decode_stages(&BASILISK_STAGES).unwrap(), basilisk_stages());
}

#[test]
fn stages_round_trip_through_the_write() {
    let stages = Stages {
        active: 2,
        dpis: vec![(400, 400), (1200, 800)],
    };
    let request = set_stages(VARSTORE, &stages).unwrap();
    assert_eq!(decode_stages(&request.args).unwrap(), stages);
}

#[test]
fn stage_ids_are_written_one_based() {
    let request = set_stages(VARSTORE, &basilisk_stages()).unwrap();
    let ids: Vec<u8> = (0..5).map(|i| request.args[3 + i * STAGE_LEN]).collect();
    assert_eq!(ids, [1, 2, 3, 4, 5]);
}

#[test]
fn a_stage_table_claiming_more_stages_than_it_holds_is_an_error() {
    let mut args = BASILISK_STAGES;
    args[2] = 12;
    assert!(decode_stages(&args).is_err());
}

#[test]
fn a_table_too_short_for_its_header_is_an_error() {
    assert!(decode_stages(&[0x01, 0x01]).is_err());
}

#[test]
fn writing_no_stages_or_an_active_one_outside_them_is_an_error() {
    let none = Stages {
        active: 1,
        dpis: vec![],
    };
    let zero = Stages {
        active: 0,
        dpis: vec![(800, 800)],
    };
    let past = Stages {
        active: 3,
        dpis: vec![(800, 800), (1600, 1600)],
    };
    for stages in [none, zero, past] {
        assert!(set_stages(VARSTORE, &stages).is_err(), "{stages:?}");
    }
}

// ------------------------------------------------------------- effects ---

#[test]
fn the_deathadders_static_green_decodes_as_on() {
    assert_eq!(
        decode_effect(&DEATHADDER_LOGO_EFFECT).unwrap(),
        (LedMode::On, Color::new(0x00, 0xff, 0x00))
    );
}

#[test]
fn reading_an_active_stage_outside_the_table_is_an_error() {
    // The DeathAdder's one stage, active byte swapped; then an empty table.
    let mut zero = padded(&DEATHADDER_STAGES, 0x26);
    zero[1] = 0;
    let mut past = padded(&DEATHADDER_STAGES, 0x26);
    past[1] = 2;
    let empty = padded(&[VARSTORE, 0x01, 0x00], 0x26);
    for (name, args) in [
        ("active 0", zero),
        ("active 2 of 1", past),
        ("no stages", empty),
    ] {
        assert!(decode_stages(&args).is_err(), "{name}");
    }
}

#[test]
fn the_basilisks_spectrum_decodes_as_cycle() {
    for effect in [BASILISK_LOGO_EFFECT, BASILISK_WHEEL_EFFECT] {
        assert_eq!(decode_effect(&effect).unwrap().0, LedMode::Cycle);
    }
}

#[test]
fn effect_none_decodes_as_off() {
    let none = padded(&[0x00, 0x04, EFFECT_NONE], 0x0c);
    assert_eq!(decode_effect(&none).unwrap().0, LedMode::Off);
}

#[test]
fn each_mode_writes_openrazers_effect() {
    let red = Color::new(0xff, 0x00, 0x00);
    let cases = [
        (
            LedMode::Off,
            req(SET_EFFECT, 0x06, &[VARSTORE, 0x04, EFFECT_NONE]),
        ),
        (
            LedMode::On,
            req(
                SET_EFFECT,
                0x09,
                &[
                    VARSTORE,
                    0x04,
                    EFFECT_STATIC,
                    0x00,
                    0x00,
                    0x01,
                    0xff,
                    0x00,
                    0x00,
                ],
            ),
        ),
        (
            LedMode::Breathing,
            req(
                SET_EFFECT,
                0x09,
                &[
                    VARSTORE,
                    0x04,
                    EFFECT_BREATHING,
                    0x01,
                    0x00,
                    0x01,
                    0xff,
                    0x00,
                    0x00,
                ],
            ),
        ),
        (
            LedMode::Cycle,
            req(SET_EFFECT, 0x06, &[VARSTORE, 0x04, EFFECT_SPECTRUM]),
        ),
    ];
    for (mode, expected) in cases {
        assert_eq!(set_effect(0x04, mode, red).unwrap(), expected, "{mode:?}");
    }
}

#[test]
fn brightness_writes_store_and_led() {
    assert_eq!(
        set_brightness(0x01, 0xb2).unwrap(),
        req(SET_BRIGHTNESS, 0x03, &[VARSTORE, 0x01, 0xb2])
    );
}

/// One step of 2026-12-22-led-commit.txt, Pro Click LED 0a. Each looked
/// right on the mouse.
struct LedWrite {
    mode: LedMode,
    rgb: (u32, u32, u32),
    size: usize,
    written: &'static [u8],
    read: [u8; 12],
}

const PRO_CLICK_LED_WRITES: [LedWrite; 5] = [
    LedWrite {
        mode: LedMode::On,
        rgb: (0xff, 0x00, 0x00),
        size: 0x09,
        written: &[0x01, 0x0a, 0x01, 0x00, 0x00, 0x01, 0xff, 0x00, 0x00],
        read: [
            0x00, 0x0a, 0x01, 0x00, 0x00, 0x01, 0xff, 0x00, 0x00, 0x00, 0x00, 0x00,
        ],
    },
    LedWrite {
        mode: LedMode::On,
        rgb: (0x00, 0x00, 0xff),
        size: 0x09,
        written: &[0x01, 0x0a, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0xff],
        read: [
            0x00, 0x0a, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00,
        ],
    },
    LedWrite {
        mode: LedMode::Breathing,
        rgb: (0x00, 0xff, 0x00),
        size: 0x09,
        written: &[0x01, 0x0a, 0x02, 0x01, 0x00, 0x01, 0x00, 0xff, 0x00],
        read: [
            0x00, 0x0a, 0x02, 0x01, 0x00, 0x01, 0x00, 0xff, 0x00, 0x00, 0x00, 0x00,
        ],
    },
    // Plain effects go out as size 06, the last three bytes zero.
    LedWrite {
        mode: LedMode::Cycle,
        rgb: (0x00, 0x00, 0x00),
        size: 0x06,
        written: &[0x01, 0x0a, 0x03],
        read: [
            0x00, 0x0a, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ],
    },
    LedWrite {
        mode: LedMode::Off,
        rgb: (0x00, 0x00, 0x00),
        size: 0x06,
        written: &[0x01, 0x0a, 0x00],
        read: [
            0x00, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ],
    },
];

#[test]
fn set_effect_writes_what_the_pro_click_took() {
    for step in PRO_CLICK_LED_WRITES {
        let (r, g, b) = step.rgb;
        assert_eq!(
            set_effect(0x0a, step.mode, Color::new(r, g, b)).unwrap(),
            req(SET_EFFECT, step.size, step.written),
            "{:?}",
            step.mode
        );
    }
}

#[test]
fn the_pro_clicks_readbacks_decode_as_written() {
    // So a reload after a commit shows what Piper sent.
    for step in PRO_CLICK_LED_WRITES {
        let (r, g, b) = step.rgb;
        let colour = match step.mode {
            LedMode::On | LedMode::Breathing => Color::new(r, g, b),
            _ => Color::default(),
        };
        assert_eq!(
            decode_effect(&step.read).unwrap(),
            (step.mode, colour),
            "{:?}",
            step.mode
        );
    }
}

#[test]
fn the_pro_clicks_factory_spectrum_decodes_as_cycle() {
    // 11 00 37 37 00 37 after the effect byte; a spectrum write zeroes them.
    let factory = [
        0x00, 0x0a, 0x03, 0x00, 0x00, 0x00, 0x11, 0x00, 0x37, 0x37, 0x00, 0x37,
    ];
    assert_eq!(
        decode_effect(&factory).unwrap(),
        (LedMode::Cycle, Color::default())
    );
}

// ------------------------------------------------------------- buttons ---

const KEY_B: u32 = 48;
const KEY_LEFTCTRL: u32 = 29;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_DELETE: u32 = 111;
const KEY_MUTE: u32 = 113;
const KEY_VOLUMEDOWN: u32 = 114;
const KEY_VOLUMEUP: u32 = 115;
const KEY_PLAYPAUSE: u32 = 164;

type Block = [u8; BUTTON_BLOCK_LEN];

/// The Pro Click's whole table, factory settings, 2026-12-24. The first seven
/// are the DeathAdder's too.
const PRO_CLICK_BUTTONS: [(u8, Block); 9] = [
    (0x01, [0x01, 0x01, 0x01, 0, 0, 0, 0]),
    (0x02, [0x01, 0x01, 0x02, 0, 0, 0, 0]),
    (0x03, [0x01, 0x01, 0x03, 0, 0, 0, 0]),
    (0x04, [0x01, 0x01, 0x04, 0, 0, 0, 0]),
    (0x05, [0x01, 0x01, 0x05, 0, 0, 0, 0]),
    (0x09, [0x01, 0x01, 0x09, 0, 0, 0, 0]),
    (0x0a, [0x01, 0x01, 0x0a, 0, 0, 0, 0]),
    (0x60, [0x06, 0x01, 0x06, 0, 0, 0, 0]),
    (0x80, [0x00, 0x01, 0x00, 0, 0, 0, 0]),
];

/// The Basilisk's, factory settings, 2026-12-25.
const BASILISK_BUTTONS: [(u8, Block); 13] = [
    (0x01, [0x01, 0x01, 0x01, 0, 0, 0, 0]),
    (0x02, [0x01, 0x01, 0x02, 0, 0, 0, 0]),
    (0x03, [0x01, 0x01, 0x03, 0, 0, 0, 0]),
    (0x04, [0x01, 0x01, 0x04, 0, 0, 0, 0]),
    (0x05, [0x01, 0x01, 0x05, 0, 0, 0, 0]),
    (0x09, [0x01, 0x01, 0x09, 0, 0, 0, 0]),
    (0x0a, [0x01, 0x01, 0x0a, 0, 0, 0, 0]),
    (0x0e, [0x07, 0x01, 0x04, 0, 0, 0, 0]),
    (0x0f, [0x06, 0x01, 0x05, 0x01, 0x90, 0x01, 0x90]),
    (0x34, [0x0e, 0x01, 0x68, 0x00, 0x14, 0, 0]),
    (0x35, [0x0e, 0x01, 0x69, 0x00, 0x14, 0, 0]),
    (0x60, [0x06, 0x01, 0x06, 0, 0, 0, 0]),
    (0x6a, [0x12, 0x01, 0x01, 0, 0, 0, 0]),
];

/// Modifiers down, key down and up, modifiers up in reverse.
fn chord(modifiers: &[u32], key: u32) -> ButtonAction {
    let mut events: Vec<_> = modifiers.iter().map(|&k| MacroEvent::press(k)).collect();
    events.push(MacroEvent::press(key));
    events.push(MacroEvent::release(key));
    events.extend(modifiers.iter().rev().map(|&k| MacroEvent::release(k)));
    ButtonAction::Macro(events)
}

/// Written to the front side button on the Pro Click, pressed, and seen to
/// work. Wheel up and back weren't confirmed on the DeathAdder.
fn blocks_that_worked() -> [(Block, ButtonAction); 7] {
    [
        ([0x01, 0x01, 0x04, 0, 0, 0, 0], ButtonAction::Button(4)),
        (
            [0x01, 0x01, 0x09, 0, 0, 0, 0],
            ButtonAction::Special(SpecialAction::WheelUp),
        ),
        ([0x02, 0x02, 0x00, 0x05, 0, 0, 0], ButtonAction::Key(KEY_B)),
        (
            [0x02, 0x02, 0x02, 0x05, 0, 0, 0],
            chord(&[KEY_LEFTSHIFT], KEY_B),
        ),
        (
            [0x0a, 0x02, 0x00, 0xe9, 0, 0, 0],
            ButtonAction::Key(KEY_VOLUMEUP),
        ),
        (
            [0x0b, 0x01, 0x01, 0, 0, 0, 0],
            ButtonAction::Special(SpecialAction::DoubleClick),
        ),
        ([0x00, 0x01, 0x00, 0, 0, 0, 0], ButtonAction::None),
    ]
}

#[test]
fn a_button_read_asks_for_the_stored_profile_and_the_base_layer() {
    // Third arg 00 on every mouse, though the DeathAdder echoes 01.
    let request = get_button(0x05).unwrap();
    assert_eq!(request, req(GET_BUTTON, 0x0a, &[0x01, 0x05, 0x00]));
    assert_eq!(
        request.to_bytes(),
        wire(
            &[0x00, 0x1f, 0, 0, 0, 0x0a, 0x02, 0x8c, 0x01, 0x05, 0x00],
            0x80
        )
    );
}

#[test]
fn a_button_write_is_the_same_three_args_then_the_block() {
    let request = set_button(0x05, [0x02, 0x02, 0x02, 0x05, 0, 0, 0]).unwrap();
    assert_eq!(
        request.to_bytes(),
        wire(
            &[
                0x00, 0x1f, 0, 0, 0, 0x0a, 0x02, 0x0c, 0x01, 0x05, 0x00, 0x02, 0x02, 0x02, 0x05
            ],
            0x07
        )
    );
}

#[test]
fn all_seven_block_bytes_go_out() {
    let request = set_button(0x05, [0x06, 0x05, 0x03, 0x03, 0x20, 0x03, 0x21]).unwrap();
    assert_eq!(
        request.args,
        [0x01, 0x05, 0x00, 0x06, 0x05, 0x03, 0x03, 0x20, 0x03, 0x21]
    );
}

#[test]
fn the_pro_clicks_factory_buttons_decode() {
    let actions = PRO_CLICK_BUTTONS.map(|(_, block)| decode_button(block));
    assert_eq!(
        actions,
        [
            ButtonAction::Button(1),
            ButtonAction::Button(2),
            ButtonAction::Button(3),
            ButtonAction::Button(4),
            ButtonAction::Button(5),
            ButtonAction::Special(SpecialAction::WheelUp),
            ButtonAction::Special(SpecialAction::WheelDown),
            ButtonAction::Special(SpecialAction::ResolutionCycleUp),
            ButtonAction::None,
        ]
    );
}

#[test]
fn the_factory_buttons_encode_back_to_the_same_bytes() {
    for (id, block) in PRO_CLICK_BUTTONS {
        let action = decode_button(block);
        assert_eq!(
            encode_button(&action).unwrap(),
            block,
            "{id:02x}: {action:?}"
        );
    }
}

#[test]
fn what_the_mice_acted_on_decodes() {
    for (block, action) in blocks_that_worked() {
        assert_eq!(decode_button(block), action, "{block:02x?}");
    }
}

#[test]
fn each_action_encodes_as_the_bytes_the_mice_acted_on() {
    for (block, action) in blocks_that_worked() {
        assert_eq!(encode_button(&action).unwrap(), block, "{action:?}");
    }
}

#[test]
fn a_zero_length_disabled_block_is_none_too() {
    // razerqdhid writes it this way; the Pro Click's own is 00 01 00.
    assert_eq!(decode_button([0; 7]), ButtonAction::None);
}

#[test]
fn volume_keys_go_out_on_the_consumer_page() {
    // On the keyboard page as well (7f, 80, 81), which nobody has tried.
    for (key, usage) in [
        (KEY_MUTE, 0xe2),
        (KEY_VOLUMEUP, 0xe9),
        (KEY_VOLUMEDOWN, 0xea),
    ] {
        assert_eq!(
            encode_button(&ButtonAction::Key(key)).unwrap(),
            [0x0a, 0x02, 0x00, usage, 0, 0, 0],
            "key {key}"
        );
    }
}

#[test]
fn other_keys_on_both_pages_stay_on_the_keyboard_one() {
    // Consumer first for everything would send Delete as AC_DELETE, 026a.
    assert_eq!(
        encode_button(&ButtonAction::Key(KEY_DELETE)).unwrap(),
        [0x02, 0x02, 0x00, 0x4c, 0, 0, 0]
    );
}

#[test]
fn a_consumer_only_key_is_two_bytes_big_endian() {
    let play = ButtonAction::Key(KEY_PLAYPAUSE);
    let block = [0x0a, 0x02, 0x00, 0xcd, 0, 0, 0];
    assert_eq!(encode_button(&play).unwrap(), block);
    assert_eq!(decode_button(block), play);
    // AC_HOME, 0223: a high byte that isn't zero. KEY_HOMEPAGE is 172.
    let home = ButtonAction::Key(172);
    let block = [0x0a, 0x02, 0x02, 0x23, 0, 0, 0];
    assert_eq!(encode_button(&home).unwrap(), block);
    assert_eq!(decode_button(block), home);
}

#[test]
fn two_modifiers_share_one_byte() {
    let action = chord(&[KEY_LEFTCTRL, KEY_LEFTSHIFT], KEY_B);
    let block = [0x02, 0x02, 0x03, 0x05, 0, 0, 0];
    assert_eq!(encode_button(&action).unwrap(), block);
    assert_eq!(decode_button(block), action);
}

#[test]
fn a_block_with_no_action_for_it_is_unknown() {
    let blocks: [(&str, Block); 11] = [
        ("macro, n times", [0x03, 0x03, 0x12, 0x34, 0x01, 0, 0]),
        ("macro, while held", [0x04, 0x02, 0x12, 0x34, 0, 0, 0]),
        ("DPI stage 2", [0x06, 0x02, 0x03, 0x02, 0, 0, 0]),
        ("DPI while held", [0x06, 0x05, 0x03, 0x03, 0x20, 0x03, 0x20]),
        ("double right click", [0x0b, 0x01, 0x02, 0, 0, 0, 0]),
        ("mouse turbo", [0x0e, 0x03, 0x01, 0x00, 0x32, 0, 0]),
        ("key turbo", [0x0d, 0x04, 0x00, 0x05, 0x00, 0x32, 0]),
        ("mouse button 0", [0x01, 0x01, 0x00, 0, 0, 0, 0]),
        ("mouse button 6", [0x01, 0x01, 0x06, 0, 0, 0, 0]),
        ("a usage with no key", [0x02, 0x02, 0x00, 0x01, 0, 0, 0]),
        (
            "a consumer usage with no key",
            [0x0a, 0x02, 0xff, 0xff, 0, 0, 0],
        ),
    ];
    for (what, block) in blocks {
        assert_eq!(decode_button(block), ButtonAction::Unknown, "{what}");
    }
}

#[test]
fn an_action_with_no_block_is_refused() {
    let actions = [
        ButtonAction::Button(0),
        ButtonAction::Button(6),
        // 256 + 1: cut to a byte it would be left click.
        ButtonAction::Button(257),
        ButtonAction::Special(SpecialAction::RatchetModeSwitch),
        ButtonAction::Special(SpecialAction::BatteryLevel),
        ButtonAction::Special(SpecialAction::Unknown),
        ButtonAction::Key(0xffff),
        ButtonAction::Unknown,
    ];
    for action in actions {
        let result = encode_button(&action);
        assert!(result.is_err(), "{action:?}: {result:02x?}");
    }
}

#[test]
fn a_macro_that_isnt_a_key_with_modifiers_is_unsupported() {
    type E = MacroEvent;
    let macros = [
        vec![],
        vec![
            E::press(KEY_B),
            E::release(KEY_B),
            E::press(KEY_DELETE),
            E::release(KEY_DELETE),
        ],
        // Shift never let go.
        vec![E::press(KEY_LEFTSHIFT), E::press(KEY_B), E::release(KEY_B)],
    ];
    for events in macros {
        let result = encode_button(&ButtonAction::Macro(events.clone()));
        assert!(
            matches!(result, Err(Error::Unsupported(_))),
            "{events:?}: {result:02x?}"
        );
    }
}

// --------------------------------------------------------------- model ---

#[test]
fn the_shipped_deathadder_file_describes_one_rgb_logo() {
    let model = Model::from_entry(&shipped(0x0098)).unwrap();
    assert_eq!(
        model,
        Model {
            leds: vec![LedSpec {
                id: 0x04,
                name: "logo".to_string(),
            }],
            buttons: vec![0x01, 0x02, 0x03, 0x04, 0x05],
            color_depth: ColorDepth::Rgb888,
            dpi_max: 6400,
            stages: 5,
            writable: true,
        }
    );
}

#[test]
fn the_shipped_basilisk_file_describes_logo_then_wheel() {
    let model = Model::from_entry(&shipped(0x0099)).unwrap();
    let leds: Vec<(u8, &str)> = model.leds.iter().map(|l| (l.id, l.name.as_str())).collect();
    assert_eq!(leds, [(0x04, "logo"), (0x01, "wheel")]);
    assert_eq!(model.dpi_max, 26000);
    assert!(model.writable);
}

#[test]
fn an_entry_with_no_driver_section_is_the_unlisted_model() {
    let entry = DeviceEntry::unlisted(
        BusType::Usb,
        VENDOR_RAZER,
        0x00ff,
        Unlisted {
            name: "Razer Something".to_string(),
            device_type: DeviceType::Mouse,
        },
        "razer",
    );
    let model = Model::from_entry(&entry).unwrap();
    assert_eq!(model, Model::unlisted());
    assert!(!model.writable);
    assert!(model.leds.is_empty());
}

fn entry_from(name: &str, section: &str) -> Result<Model> {
    let dir = scratch(name);
    let path = dir.join("test.device");
    fs::write(
        &path,
        format!(
            "[Device]\nName=Test\nDeviceMatch=usb:1532:00ff\nDeviceType=mouse\nDriver=razer\n\n\
             [Driver/razer]\n{section}"
        ),
    )
    .unwrap();
    let entry = DeviceDb::parse_file(&path).expect("parses as a .device file");
    let _ = fs::remove_dir_all(&dir);
    Model::from_entry(&entry)
}

#[test]
fn a_missing_key_is_a_probe_failure_that_names_it() {
    let result = entry_from("missing-key", "Leds=04:logo\nColorDepth=rgb\nStages=5\n");
    match result {
        Err(Error::ProbeFailed { message, .. }) => assert!(message.contains("DpiMax"), "{message}"),
        other => panic!("expected ProbeFailed naming DpiMax, got {other:?}"),
    }
}

#[test]
fn an_led_without_an_id_is_a_probe_failure() {
    let result = entry_from(
        "bad-leds",
        "Leds=logo\nColorDepth=rgb\nDpiMax=6400\nStages=5\n",
    );
    assert!(
        matches!(result, Err(Error::ProbeFailed { .. })),
        "{result:?}"
    );
}

#[test]
fn the_shipped_pro_click_file_covers_cable_and_receiver() {
    // 00c7 on the cable, 00c8 the receiver: one mouse, one file.
    for product in [0x00c7, 0x00c8] {
        let model = Model::from_entry(&shipped(product)).unwrap();
        let leds: Vec<(u8, &str)> = model.leds.iter().map(|l| (l.id, l.name.as_str())).collect();
        assert_eq!(leds, [(0x0a, "underglow")], "{product:#06x}");
        assert_eq!((model.dpi_max, model.stages), (30000, 5), "{product:#06x}");
        // 80 is a long hold of 60, and has no spot on the drawing yet.
        assert_eq!(
            model.buttons,
            [0x01, 0x02, 0x03, 0x04, 0x05, 0x60],
            "{product:#06x}"
        );
        assert!(model.writable, "{product:#06x}");
    }
}

#[test]
fn a_bad_button_list_is_a_probe_failure_that_names_the_item() {
    // Twice would give two Piper buttons that write the same entry.
    for (name, list, item) in [("word", "01;left", "left"), ("twice", "01;60;60", "60")] {
        let result = entry_from(
            &format!("buttons-{name}"),
            &format!("Leds=04:logo\nButtons={list}\nColorDepth=rgb\nDpiMax=6400\nStages=5\n"),
        );
        match result {
            Err(Error::ProbeFailed { message, .. }) => assert!(
                message.contains("Buttons") && message.contains(item),
                "{message}"
            ),
            other => panic!("Buttons={list}: expected ProbeFailed, got {other:?}"),
        }
    }
}

#[test]
fn button_ids_are_hex_and_spaces_are_fine() {
    let model = entry_from(
        "buttons-hex",
        "Leds=04:logo\nButtons=01; 0a ;60;\nColorDepth=rgb\nDpiMax=6400\nStages=5\n",
    )
    .unwrap();
    assert_eq!(model.buttons, [0x01, 0x0a, 0x60]);
}

#[test]
fn a_bad_color_depth_names_the_value() {
    let result = entry_from(
        "bad-depth",
        "Leds=04:logo\nColorDepth=rgbw\nDpiMax=6400\nStages=5\n",
    );
    match result {
        Err(Error::ProbeFailed { message, .. }) => {
            assert!(
                message.contains("rgbw") && !message.contains("Ok("),
                "{message}"
            )
        }
        other => panic!("expected ProbeFailed, got {other:?}"),
    }
}

#[test]
fn a_missing_color_depth_says_missing() {
    let result = entry_from("no-depth", "Leds=04:logo\nDpiMax=6400\nStages=5\n");
    match result {
        Err(Error::ProbeFailed { message, .. }) => {
            assert!(
                message.contains("ColorDepth") && !message.contains("Err("),
                "{message}"
            )
        }
        other => panic!("expected ProbeFailed, got {other:?}"),
    }
}

#[test]
fn stages_outside_one_to_the_table_size_are_a_probe_failure() {
    // set_stages refuses more than MAX_STAGES, so a file can't promise them.
    for stages in [0, MAX_STAGES + 1] {
        let result = entry_from(
            &format!("stages-{stages}"),
            &format!("Leds=04:logo\nColorDepth=rgb\nDpiMax=6400\nStages={stages}\n"),
        );
        assert!(
            matches!(result, Err(Error::ProbeFailed { .. })),
            "Stages={stages}: {result:?}"
        );
    }
}

#[test]
fn a_dpi_max_the_wire_cant_carry_is_a_probe_failure() {
    // Below DPI_MIN, or past the u16 a stage holds.
    for dpi_max in [0, DPI_MIN - 1, u32::from(u16::MAX) + 1] {
        let result = entry_from(
            &format!("dpi-{dpi_max}"),
            &format!("Leds=04:logo\nColorDepth=rgb\nDpiMax={dpi_max}\nStages=5\n"),
        );
        assert!(
            matches!(result, Err(Error::ProbeFailed { .. })),
            "DpiMax={dpi_max}: {result:?}"
        );
    }
}

// --------------------------------------------------------- read_device ---

fn deathadder() -> Fake {
    Fake::new()
        .on(
            req(GET_FIRMWARE, 0x02, &[]),
            Reply::Args(DEATHADDER_FIRMWARE.to_vec()),
        )
        .on(
            req(GET_POLL_RATE, 0x01, &[]),
            Reply::Args(POLL_1000.to_vec()),
        )
        .on(
            req(GET_STAGES, 0x26, &[VARSTORE]),
            Reply::Args(padded(&DEATHADDER_STAGES, 0x26)),
        )
        .on(
            req(GET_BRIGHTNESS, 0x03, &[VARSTORE, 0x04]),
            Reply::Args(DEATHADDER_LOGO_BRIGHTNESS.to_vec()),
        )
        .on(
            req(GET_EFFECT, 0x0c, &[VARSTORE, 0x04]),
            Reply::Args(DEATHADDER_LOGO_EFFECT.to_vec()),
        )
        .with_buttons(0x01, &PRO_CLICK_BUTTONS[..7])
}

/// No LED or button answers unless asked for: an unlisted read must not
/// send either.
fn basilisk(listed: bool) -> Fake {
    let fake = Fake::new()
        .on(
            req(GET_FIRMWARE, 0x02, &[]),
            Reply::Args(BASILISK_FIRMWARE.to_vec()),
        )
        .on(
            req(GET_POLL_RATE, 0x01, &[]),
            Reply::Args(POLL_1000.to_vec()),
        )
        .on(
            req(GET_STAGES, 0x26, &[VARSTORE]),
            Reply::Args(BASILISK_STAGES.to_vec()),
        );
    if !listed {
        return fake;
    }
    fake.on(
        req(GET_BRIGHTNESS, 0x03, &[VARSTORE, 0x04]),
        Reply::Args(BASILISK_LOGO_BRIGHTNESS.to_vec()),
    )
    .on(
        req(GET_EFFECT, 0x0c, &[VARSTORE, 0x04]),
        Reply::Args(BASILISK_LOGO_EFFECT.to_vec()),
    )
    .on(
        req(GET_BRIGHTNESS, 0x03, &[VARSTORE, 0x01]),
        Reply::Args(BASILISK_WHEEL_BRIGHTNESS.to_vec()),
    )
    .on(
        req(GET_EFFECT, 0x0c, &[VARSTORE, 0x01]),
        Reply::Args(BASILISK_WHEEL_EFFECT.to_vec()),
    )
    .with_buttons(0x00, &BASILISK_BUTTONS)
}

fn read_deathadder() -> Device {
    let model = Model::from_entry(&shipped(0x0098)).unwrap();
    read_device(
        &mut deathadder(),
        &model,
        "Razer DeathAdder Essential",
        &info(0x0098, "Razer Razer DeathAdder Essential"),
        PathBuf::from("/dev/hidraw-razer-fake"),
    )
    .unwrap()
}

fn read_basilisk(model: &Model) -> Device {
    read_device(
        &mut basilisk(model.writable),
        model,
        "Razer Basilisk V3",
        &info(0x0099, "Razer Razer Basilisk V3"),
        PathBuf::from("/dev/hidraw-razer-fake"),
    )
    .unwrap()
}

#[test]
fn the_deathadder_reads_as_one_profile_named_and_driven_by_razer() {
    let device = read_deathadder();
    assert_eq!(device.name, "Razer DeathAdder Essential");
    assert_eq!(device.driver, "razer");
    assert_eq!(
        device.devnode.as_deref(),
        Some(std::path::Path::new("/dev/hidraw-razer-fake"))
    );
    assert_eq!(device.profiles.len(), 1);
    assert!(device.profiles[0].is_active);
}

#[test]
fn the_deathadders_one_stage_is_padded_to_five_with_the_rest_disabled() {
    let profile = &read_deathadder().profiles[0];
    assert_eq!(profile.resolutions.len(), 5);

    let first = &profile.resolutions[0];
    assert_eq!(first.dpi, Dpi::Single(1700));
    assert!(first.is_active && first.is_default && !first.is_disabled);
    assert!(first.caps.disable);
    assert_eq!(
        first.dpis,
        (DPI_MIN..=6400)
            .step_by(DPI_STEP as usize)
            .collect::<Vec<_>>()
    );

    for res in &profile.resolutions[1..] {
        assert!(
            res.is_disabled && !res.is_active,
            "resolution {}",
            res.index
        );
    }
}

#[test]
fn the_deathadders_rate_and_logo_come_back_as_read() {
    let profile = &read_deathadder().profiles[0];
    assert_eq!(profile.report_rate, 1000);
    assert_eq!(profile.report_rates, REPORT_RATES);
    let actions: Vec<_> = profile.buttons.iter().map(|b| b.action.clone()).collect();
    assert_eq!(actions, [1, 2, 3, 4, 5].map(ButtonAction::Button));

    assert_eq!(profile.leds.len(), 1);
    let logo = &profile.leds[0];
    assert_eq!(logo.mode, LedMode::On);
    assert_eq!(logo.color, Color::new(0x00, 0xff, 0x00));
    assert_eq!(logo.brightness, 255);
    assert_eq!(logo.color_depth, ColorDepth::Rgb888);
    for mode in [
        LedMode::Off,
        LedMode::On,
        LedMode::Cycle,
        LedMode::Breathing,
    ] {
        assert!(logo.modes.contains(&(mode as u32)), "{mode:?}");
    }
}

#[test]
fn the_basilisk_reads_five_stages_with_the_fifth_active() {
    let model = Model::from_entry(&shipped(0x0099)).unwrap();
    let profile = &read_basilisk(&model).profiles[0];
    let dpis: Vec<Dpi> = profile.resolutions.iter().map(|r| r.dpi).collect();
    assert_eq!(dpis, [400, 800, 1600, 3200, 6400].map(Dpi::Single).to_vec());
    let active: Vec<u32> = profile
        .resolutions
        .iter()
        .filter(|r| r.is_active)
        .map(|r| r.index)
        .collect();
    assert_eq!(active, [4]);
    assert!(profile.resolutions.iter().all(|r| !r.is_disabled));
}

#[test]
fn the_basilisks_leds_come_back_in_the_files_order() {
    let model = Model::from_entry(&shipped(0x0099)).unwrap();
    let leds = &read_basilisk(&model).profiles[0].leds;
    assert_eq!(leds.len(), 2);
    for led in leds {
        assert_eq!(led.mode, LedMode::Cycle, "led {}", led.index);
        assert_eq!(led.brightness, 0xb2, "led {}", led.index);
    }
    assert_eq!(
        leds.iter().map(|l| l.index).collect::<Vec<_>>(),
        [0, 1],
        "logo, then wheel"
    );
}

#[test]
fn an_unlisted_basilisk_has_no_leds_and_only_its_own_dpis() {
    // basilisk(false) answers no LED or button read, so asking for one panics.
    let profile = &read_basilisk(&Model::unlisted()).profiles[0];
    assert!(profile.leds.is_empty());
    assert!(profile.buttons.is_empty());
    assert_eq!(profile.resolutions.len(), 5, "as many as it reports");
    for res in &profile.resolutions {
        let Dpi::Single(dpi) = res.dpi else {
            panic!("separate x/y on resolution {}", res.index)
        };
        assert_eq!(res.dpis, [dpi], "resolution {}", res.index);
    }
    assert_eq!(profile.report_rates, [1000], "only the current rate");
}

/// The DeathAdder, but with this poll-rate answer.
fn deathadder_answering_poll(args: &[u8]) -> Fake {
    Fake::new()
        .on(
            req(GET_FIRMWARE, 0x02, &[]),
            Reply::Args(DEATHADDER_FIRMWARE.to_vec()),
        )
        .on(req(GET_POLL_RATE, 0x01, &[]), Reply::Args(args.to_vec()))
        .on(
            req(GET_STAGES, 0x26, &[VARSTORE]),
            Reply::Args(padded(&DEATHADDER_STAGES, 0x26)),
        )
        .on(
            req(GET_BRIGHTNESS, 0x03, &[VARSTORE, 0x04]),
            Reply::Args(DEATHADDER_LOGO_BRIGHTNESS.to_vec()),
        )
        .on(
            req(GET_EFFECT, 0x0c, &[VARSTORE, 0x04]),
            Reply::Args(DEATHADDER_LOGO_EFFECT.to_vec()),
        )
        .with_buttons(0x01, &PRO_CLICK_BUTTONS[..7])
}

fn read_deathadder_answering_poll(args: &[u8]) -> Result<Device> {
    read_device(
        &mut deathadder_answering_poll(args),
        &Model::from_entry(&shipped(0x0098)).unwrap(),
        "Razer DeathAdder Essential",
        &info(0x0098, "Razer Razer DeathAdder Essential"),
        PathBuf::from("/dev/hidraw-razer-fake"),
    )
}

#[test]
fn an_unknown_poll_byte_reads_as_rate_zero_not_an_error() {
    // The Pro Click came set to 04 before 250 Hz was known; it must still probe.
    let device = read_deathadder_answering_poll(&[0x10]).unwrap();
    let profile = &device.profiles[0];
    assert_eq!(profile.report_rate, 0);
    assert_eq!(
        profile.report_rates, REPORT_RATES,
        "still settable to a known rate"
    );
}

#[test]
fn an_empty_poll_answer_is_an_error_not_a_panic() {
    let result = read_deathadder_answering_poll(&[]);
    assert!(result.is_err(), "{result:?}");
}

#[test]
fn buttons_come_back_in_the_files_order_not_the_ids() {
    let mut model = Model::from_entry(&shipped(0x0099)).unwrap();
    model.buttons = vec![0x60, 0x05, 0x34];
    let profile = &read_basilisk(&model).profiles[0];
    let buttons: Vec<_> = profile
        .buttons
        .iter()
        .map(|b| (b.index, b.action.clone()))
        .collect();
    assert_eq!(
        buttons,
        [
            (0, ButtonAction::Special(SpecialAction::ResolutionCycleUp)),
            (1, ButtonAction::Button(5)),
            // Tilt is a kind of turbo, which has no action.
            (2, ButtonAction::Unknown),
        ]
    );
    assert!(profile.buttons.iter().all(|b| !b.is_dirty));
}

#[test]
fn a_button_takes_every_kind_of_action_the_codec_writes() {
    let mut device = read_deathadder();
    for action in [
        ButtonAction::None,
        ButtonAction::Button(4),
        ButtonAction::Special(SpecialAction::DoubleClick),
        ButtonAction::Key(KEY_B),
        chord(&[KEY_LEFTSHIFT], KEY_B),
    ] {
        let result = device.profiles[0].buttons[3].set_action(action.clone());
        assert!(result.is_ok(), "{action:?}: {result:?}");
    }
}

/// The DeathAdder with one listed button, and this answer to its read.
fn read_button_answered(id: u8, args: &[u8]) -> Result<Device> {
    let mut fake = deathadder();
    let request = req(GET_BUTTON, 0x0a, &[VARSTORE, id, 0x00]);
    fake.table.retain(|(known, _)| *known != request);
    let mut model = deathadder_model();
    model.buttons = vec![id];
    read_device(
        &mut fake.on(request, Reply::Args(args.to_vec())),
        &model,
        "Razer DeathAdder Essential",
        &info(0x0098, "Razer Razer DeathAdder Essential"),
        PathBuf::from("/dev/hidraw-razer-fake"),
    )
}

#[test]
fn an_answer_for_another_button_is_an_error() {
    // Same class and command for every button, so check_answer lets a late
    // one through; only args[1] says whose it is.
    let back = [0x01, 0x04, 0x01, 0x01, 0x01, 0x04, 0, 0, 0, 0];
    assert!(read_button_answered(0x04, &back).is_ok());
    let result = read_button_answered(0x05, &back);
    assert!(result.is_err(), "{result:?}");
}

#[test]
fn a_short_button_answer_is_an_error_not_a_panic() {
    for args in [&[][..], &[0x01, 0x05], &[0x01, 0x05, 0x01, 0x01, 0x01]] {
        let result = read_button_answered(0x05, args);
        assert!(result.is_err(), "{args:02x?}: {result:?}");
    }
}

// ----------------------------------------------------- commit_requests ---

fn deathadder_model() -> Model {
    Model::from_entry(&shipped(0x0098)).unwrap()
}

#[test]
fn nothing_dirty_commits_nothing() {
    let device = read_deathadder();
    assert!(
        commit_requests(&device.profiles[0], &deathadder_model())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_report_rate_change_writes_the_rate_then_the_table() {
    // profile.is_dirty covers the rate and the active stage alike, so both
    // go, as on the Aerox.
    let mut device = read_deathadder();
    device.profiles[0].set_report_rate(500).unwrap();
    let table = set_stages(
        VARSTORE,
        &Stages {
            active: 1,
            dpis: vec![(1700, 1700)],
        },
    )
    .unwrap();
    assert_eq!(
        commit_requests(&device.profiles[0], &deathadder_model()).unwrap(),
        [req(SET_POLL_RATE, 0x01, &[0x02]), table]
    );
}

#[test]
fn an_unknown_rate_is_not_written_back() {
    // Read as 0 (byte not known), so nobody set it: moving a stage mustn't
    // try to write 0 Hz.
    let model = Model::from_entry(&shipped(0x0099)).unwrap();
    let mut device = read_basilisk(&model);
    device.profiles[0].report_rate = 0;
    device.profiles[0].set_active_resolution(3).unwrap();
    let mut stages = basilisk_stages();
    stages.active = 4;
    assert_eq!(
        commit_requests(&device.profiles[0], &model).unwrap(),
        [set_stages(VARSTORE, &stages).unwrap()]
    );
}

#[test]
fn a_dpi_change_is_one_stage_write_of_the_enabled_stages() {
    let mut device = read_deathadder();
    device.profiles[0].resolutions[0]
        .set_dpi(Dpi::Single(800))
        .unwrap();
    let expected = set_stages(
        VARSTORE,
        &Stages {
            active: 1,
            dpis: vec![(800, 800)],
        },
    )
    .unwrap();
    assert_eq!(
        commit_requests(&device.profiles[0], &deathadder_model()).unwrap(),
        [expected]
    );
}

#[test]
fn enabling_a_stage_writes_it_too() {
    let mut device = read_deathadder();
    let second = &mut device.profiles[0].resolutions[1];
    second.is_disabled = false;
    second.set_dpi(Dpi::Single(3200)).unwrap();
    let expected = set_stages(
        VARSTORE,
        &Stages {
            active: 1,
            dpis: vec![(1700, 1700), (3200, 3200)],
        },
    )
    .unwrap();
    assert_eq!(
        commit_requests(&device.profiles[0], &deathadder_model()).unwrap(),
        [expected]
    );
}

#[test]
fn moving_the_active_stage_writes_the_rate_and_the_table() {
    let model = Model::from_entry(&shipped(0x0099)).unwrap();
    let mut device = read_basilisk(&model);
    device.profiles[0].set_active_resolution(3).unwrap();
    let mut stages = basilisk_stages();
    stages.active = 4;
    assert_eq!(
        commit_requests(&device.profiles[0], &model).unwrap(),
        [
            req(SET_POLL_RATE, 0x01, &[0x01]),
            set_stages(VARSTORE, &stages).unwrap()
        ]
    );
}

#[test]
fn an_led_change_writes_effect_then_brightness() {
    let mut device = read_deathadder();
    let logo = &mut device.profiles[0].leds[0];
    logo.set_mode(LedMode::Cycle).unwrap();
    logo.set_brightness(128).unwrap();
    assert_eq!(
        commit_requests(&device.profiles[0], &deathadder_model()).unwrap(),
        [
            req(SET_EFFECT, 0x06, &[VARSTORE, 0x04, EFFECT_SPECTRUM]),
            req(SET_BRIGHTNESS, 0x03, &[VARSTORE, 0x04, 128]),
        ]
    );
}

#[test]
fn a_button_change_writes_that_buttons_id_and_no_other() {
    // Ids in an order where the index can't pass for the id.
    let mut model = Model::from_entry(&shipped(0x0099)).unwrap();
    model.buttons = vec![0x34, 0x60, 0x05];
    let mut device = read_basilisk(&model);
    // 34 reads as Unknown, which can't be written: left alone it must not matter.
    device.profiles[0].buttons[1]
        .set_action(ButtonAction::Key(KEY_B))
        .unwrap();
    assert_eq!(
        commit_requests(&device.profiles[0], &model).unwrap(),
        [req(
            SET_BUTTON,
            0x0a,
            &[VARSTORE, 0x60, 0x00, 0x02, 0x02, 0x00, 0x05]
        )]
    );
}

#[test]
fn a_button_action_with_no_block_refuses_the_whole_commit() {
    let mut device = read_deathadder();
    let profile = &mut device.profiles[0];
    profile.set_report_rate(500).unwrap();
    profile.buttons[3]
        .set_action(ButtonAction::Button(6))
        .unwrap();
    let result = commit_requests(&device.profiles[0], &deathadder_model());
    assert!(result.is_err(), "{result:?}");
}

#[test]
fn separate_axes_go_out_as_a_pair() {
    let mut device = read_deathadder();
    let first = &mut device.profiles[0].resolutions[0];
    // set_dpi won't change shape, so by hand.
    first.dpi = Dpi::Separate { x: 800, y: 1600 };
    first.is_dirty = true;
    let expected = set_stages(
        VARSTORE,
        &Stages {
            active: 1,
            dpis: vec![(800, 1600)],
        },
    )
    .unwrap();
    assert_eq!(
        commit_requests(&device.profiles[0], &deathadder_model()).unwrap(),
        [expected]
    );
}

#[test]
fn a_disabled_active_stage_is_refused() {
    let mut device = read_deathadder();
    let resolutions = &mut device.profiles[0].resolutions;
    resolutions[1].is_disabled = false;
    resolutions[0].is_disabled = true;
    resolutions[0].is_dirty = true;
    assert!(resolutions[0].is_active);
    let result = commit_requests(&device.profiles[0], &deathadder_model());
    assert!(result.is_err(), "{result:?}");
}

#[test]
fn every_stage_disabled_is_refused() {
    let mut device = read_deathadder();
    let first = &mut device.profiles[0].resolutions[0];
    first.is_disabled = true;
    first.is_dirty = true;
    let result = commit_requests(&device.profiles[0], &deathadder_model());
    assert!(result.is_err(), "{result:?}");
}

#[test]
fn a_dpi_past_u16_is_refused_not_cut() {
    // 70000 as u16 is 4464, which the mouse would take.
    let mut device = read_deathadder();
    let first = &mut device.profiles[0].resolutions[0];
    first.dpi = Dpi::Single(70_000);
    first.is_dirty = true;
    let result = commit_requests(&device.profiles[0], &deathadder_model());
    assert!(result.is_err(), "{result:?}");
}

#[test]
fn brightness_past_255_is_refused_not_cut() {
    // set_brightness guards this; the field is pub, so commit checks too.
    let mut device = read_deathadder();
    let logo = &mut device.profiles[0].leds[0];
    logo.brightness = 256;
    logo.is_dirty = true;
    let result = commit_requests(&device.profiles[0], &deathadder_model());
    assert!(result.is_err(), "{result:?}");
}

#[test]
fn an_unlisted_mouse_refuses_to_commit_before_touching_the_node() {
    let mut device = read_basilisk(&Model::unlisted());
    // Its dpis and rates hold only what's set, so mark it dirty by hand.
    device.profiles[0].is_dirty = true;
    let mut backend = RazerBackend {
        model: Model::unlisted(),
    };
    // /dev/null fails any ioctl, so a send would be some other error.
    let result = backend.commit(&mut device, &mut dev_null(VENDOR_RAZER));
    assert!(matches!(result, Err(Error::Unsupported(_))), "{result:?}");
}

#[test]
fn nothing_dirty_commits_without_touching_the_node() {
    let mut device = read_deathadder();
    let mut backend = RazerBackend {
        model: deathadder_model(),
    };
    // A send to /dev/null fails, so Ok means nothing went.
    let result = backend.commit(&mut device, &mut dev_null(VENDOR_RAZER));
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn every_kind_of_change_is_sent_not_dropped() {
    // Each sets a different dirty flag: the profile's, a resolution's, an
    // LED's, a button's.
    type Change = fn(&mut Profile);
    let changes: [(&str, Change); 4] = [
        ("report rate", |p| p.set_report_rate(500).unwrap()),
        ("dpi", |p| {
            p.resolutions[0].set_dpi(Dpi::Single(800)).unwrap()
        }),
        ("led", |p| p.leds[0].set_mode(LedMode::Cycle).unwrap()),
        ("button", |p| {
            p.buttons[3].set_action(ButtonAction::Key(KEY_B)).unwrap()
        }),
    ];
    for (name, change) in changes {
        let mut device = read_deathadder();
        change(&mut device.profiles[0]);
        let mut backend = RazerBackend {
            model: deathadder_model(),
        };
        // A send to /dev/null fails, so Ok means nothing went.
        let result = backend.commit(&mut device, &mut dev_null(VENDOR_RAZER));
        assert!(result.is_err(), "{name}: Ok means it never tried to send");
        assert!(
            device.profiles[0].has_changes(),
            "{name}: a failed commit keeps the change staged"
        );
    }
}

// --------------------------------------------------------- config node ---

#[test]
fn both_config_nodes_are_config_nodes() {
    assert!(config_node(&DEATHADDER_IFACE0), "DeathAdder iface 0");
    assert!(config_node(&BASILISK_IFACE3), "Basilisk iface 3");
    assert!(config_node(&PRO_CLICK_IFACE0), "Pro Click iface 0");
    assert!(
        config_node(&PRO_CLICK_RECEIVER_IFACE0),
        "Pro Click receiver iface 0"
    );
}

#[test]
fn the_other_interfaces_are_not() {
    assert!(!config_node(&DEATHADDER_IFACE1), "numbered");
    assert!(!config_node(&BASILISK_IFACE0), "no vendor page");
}

#[test]
fn a_numbered_vendor_page_is_not_the_config_node() {
    // The receiver's iface 1 has 0xFF00 too; only the report IDs rule it out.
    let descriptor = ReportDescriptor::parse(&PRO_CLICK_RECEIVER_IFACE1).unwrap();
    assert!(descriptor.has_usage_page(0xff00));
    assert!(!Razer::is_config_node(&descriptor));
}

#[test]
fn the_c18s_config_node_is_not_a_razer_one() {
    // Page 0xFF00 and unnumbered like ours; only the 8-byte Feature tells it
    // apart.
    assert!(!config_node(&C18_IFACE2));
}

// ---------------------------------------------------------- unlisted claim ---

#[test]
fn claim_refuses_another_vendors_node_without_asking_it() {
    // /dev/null can't answer a descriptor ioctl, so any ask is an error.
    assert_eq!(claim(&mut dev_null(0x046d)).unwrap(), None);
}

#[test]
fn claims_unlisted_passes_on_a_receiver_slot() {
    let found = RazerDriver
        .claims_unlisted(&mut dev_null(VENDOR_RAZER), Some(1))
        .unwrap();
    assert_eq!(found, None);
}

#[test]
fn a_mouse_answers_the_stage_read() {
    let mut fake = Fake::new().on(
        req(GET_STAGES, 0x26, &[VARSTORE]),
        Reply::Args(BASILISK_STAGES.to_vec()),
    );
    assert!(answers_like_a_mouse(&mut fake).unwrap());
}

#[test]
fn a_not_supported_stage_read_is_not_a_mouse() {
    let mut fake = Fake::new().on(req(GET_STAGES, 0x26, &[VARSTORE]), Reply::NotSupported);
    assert!(!answers_like_a_mouse(&mut fake).unwrap());
}

#[test]
fn a_failed_stage_read_is_an_error_not_a_no() {
    let mut fake = Fake::new().on(req(GET_STAGES, 0x26, &[VARSTORE]), Reply::Failure);
    assert!(answers_like_a_mouse(&mut fake).is_err());
}

/// A USB device directory with one interface per protocol, as sysfs names
/// them (`1-10:1.0`, ...).
fn usb_device(name: &str, protocols: &[&str]) -> PathBuf {
    let dir = scratch(name);
    for (i, protocol) in protocols.iter().enumerate() {
        let iface = dir.join(format!("1-10:1.{i}"));
        fs::create_dir_all(&iface).unwrap();
        fs::write(iface.join("bInterfaceProtocol"), format!("{protocol}\n")).unwrap();
    }
    dir
}

#[test]
fn a_boot_mouse_interface_is_found() {
    let dir = usb_device("boot-mouse", &["02", "01", "01"]);
    assert!(has_boot_mouse_interface(&dir));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn keyboards_alone_are_not_a_mouse() {
    let dir = usb_device("keyboards", &["01", "01"]);
    assert!(!has_boot_mouse_interface(&dir));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_directory_is_not_a_mouse() {
    assert!(!has_boot_mouse_interface(
        &std::env::temp_dir().join("pipsqueak-razer-does-not-exist")
    ));
}

#[test]
fn the_doubled_vendor_is_dropped_from_the_name() {
    assert_eq!(
        unlisted_name("Razer Razer DeathAdder Essential"),
        "Razer DeathAdder Essential"
    );
    assert_eq!(unlisted_name("Razer Basilisk V3"), "Razer Basilisk V3");
    assert_eq!(unlisted_name("Logitech G502"), "Logitech G502");
}

// --------------------------------------------------------------- driver ---

#[test]
fn the_driver_is_called_razer() {
    assert_eq!(RazerDriver.id(), "razer");
}
