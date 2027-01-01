//! Bytes are from a Dark Core RGB Pro, fw 5.0.41, read 2026-12-29, unless a
//! test says otherwise.

use std::collections::HashMap;
use std::fs::File;
use std::os::unix::net::UnixDatagram;
use std::thread;
use std::time::Instant;

use super::*;
use crate::hid::HidInfo;
use crate::types::{BusType, Dpi, ModelId};

fn padded(start: &[u8]) -> Report {
    let mut report = [0; REPORT_LEN];
    report[..start.len()].copy_from_slice(start);
    report
}

// ---------------------------------------------------------------- captured ---

const INTERFACE_0: [u8; 76] = [
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x20,
    0x15, 0x00, 0x25, 0x01, 0x95, 0x20, 0x75, 0x01, 0x81, 0x02, 0x75, 0x10, 0x95, 0x02, 0x05, 0x01,
    0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, 0x81, 0x06, 0x75, 0x08, 0x95, 0x01,
    0x05, 0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x81, 0x06, 0x06, 0x00, 0xff, 0x09, 0xf1, 0x75,
    0x08, 0x95, 0x05, 0x15, 0x00, 0x26, 0xff, 0x00, 0x81, 0x00, 0xc0, 0xc0,
];
const INTERFACE_1: [u8; 27] = [
    0x06, 0x42, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x40,
    0x09, 0x01, 0x81, 0x02, 0x95, 0x40, 0x09, 0x01, 0x91, 0x02, 0xc0,
];
const INTERFACE_2: [u8; 21] = [
    0x06, 0x42, 0xff, 0x09, 0x02, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x40,
    0x09, 0x02, 0x81, 0x02, 0xc0,
];

const HW1_DIRECTORY: [u8; 54] = [
    0x1e, 0xf1, 0x00, 0x00, 0x00, 0x00, 0x61, 0x6d, 0x63, 0x6d, 0x00, 0x00, 0x62, 0x6d, 0x60, 0x6d,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x15, 0x00,
    0x44, 0x41, 0x52, 0x4b, 0x20, 0x43, 0x4f, 0x52, 0x45, 0x20, 0x52, 0x47, 0x42, 0x20, 0x50, 0x52,
    0x4f, 0x20, 0x48, 0x57, 0x31, 0x00,
];
const HW1_SETTINGS: [u8; 100] = [
    0x3d, 0xd4, 0x10, 0x00, 0x1f, 0x00, 0x07, 0x00, 0x00, 0x80, 0x23, 0x00, 0x20, 0x03, 0x00, 0x00,
    0x24, 0x00, 0x20, 0x03, 0x00, 0x00, 0x25, 0x00, 0xdc, 0x05, 0x00, 0x00, 0x26, 0x00, 0xdc, 0x05,
    0x00, 0x00, 0x27, 0x00, 0xb8, 0x0b, 0x00, 0x00, 0x28, 0x00, 0xb8, 0x0b, 0x00, 0x00, 0x2d, 0x00,
    0x90, 0x01, 0x00, 0x00, 0x2e, 0x00, 0x90, 0x01, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x06, 0x00, 0x04, 0x00, 0x00, 0x00, 0x2f, 0x00, 0xff, 0xbf, 0x00, 0x00, 0x30, 0x00, 0xff, 0xbf,
    0x00, 0x00, 0x31, 0x00, 0xff, 0xbf, 0x00, 0x00, 0x34, 0x00, 0x00, 0xff, 0xff, 0x00, 0x49, 0x00,
    0x00, 0x00, 0xff, 0x00,
];

/// Settings file of each slot, in slot order.
const SETTINGS_FILES: [FileId; 3] = [FileId(0x6d63), FileId(0x6d6b), FileId(0x6d75)];
const STAGES: [[u16; 3]; 3] = [[800, 1500, 3000], [400, 800, 1500], [1500, 3000, 6000]];

/// The three directories differ in the IDs and the last digit of the name.
fn directory(slot: usize) -> Vec<u8> {
    let mut file = HW1_DIRECTORY.to_vec();
    let ids = [
        [0x6d61, 0x6d63, 0, 0x6d62, 0x6d60],
        [0x6d69, 0x6d6b, 0, 0x6d6a, 0x6d68],
        [0x6d73, 0x6d75, 0, 0x6d74, 0x6d72],
    ][slot];
    for (i, id) in ids.iter().enumerate() {
        let id: u16 = *id;
        file[6 + 2 * i..8 + 2 * i].copy_from_slice(&id.to_le_bytes());
    }
    file[52] = b'1' + slot as u8;
    file
}

/// HW1's, with that slot's stages.
fn settings(slot: usize) -> Vec<u8> {
    let mut file = HW1_SETTINGS.to_vec();
    for (n, dpi) in STAGES[slot].iter().enumerate() {
        for axis in 0..2 {
            let at = 12 + 6 * (2 * n + axis);
            file[at..at + 2].copy_from_slice(&dpi.to_le_bytes());
        }
    }
    file
}

/// A settings file made up from `entries`.
fn settings_with(entries: &[(u16, u32)]) -> Settings {
    let mut file = vec![0x3d, 0xd4];
    file.extend((entries.len() as u16).to_le_bytes());
    for (property, value) in entries {
        file.extend(property.to_le_bytes());
        file.extend(value.to_le_bytes());
    }
    Settings::parse(&file).unwrap()
}

// -------------------------------------------------------------------- node ---

#[test]
fn only_interface_1_is_the_config_node() {
    assert!(CorsairBragi::is_config_node(&INTERFACE_1));
    assert!(!CorsairBragi::is_config_node(&INTERFACE_0));
    assert!(!CorsairBragi::is_config_node(&INTERFACE_2));
    assert!(!CorsairBragi::is_config_node(&[]));
}

// ------------------------------------------------------------------ values ---

#[test]
fn modes_are_1_and_2() {
    assert_eq!(Mode::from_wire(1).unwrap(), Mode::Hardware);
    assert_eq!(Mode::from_wire(2).unwrap(), Mode::Software);
    for value in [0, 3, 0xff] {
        assert!(Mode::from_wire(value).is_err(), "{value}");
    }
}

/// The mouse read 4 at 1000 Hz, and 5 as its fastest.
#[test]
fn report_rates_double_from_125() {
    for (code, hz) in [(1, 125), (2, 250), (3, 500), (4, 1000), (5, 2000)] {
        assert_eq!(report_rate(code).unwrap(), hz);
    }
}

/// 0 underflows and 255 overflows a careless shift.
#[test]
fn a_report_rate_code_of_0_or_255_is_an_error() {
    assert!(report_rate(0).is_err());
    assert!(report_rate(0xff).is_err());
}

// ----------------------------------------------------------------- packets ---

/// `set`, `open`, `stat`, `read` and `close` as iCUE sent them to an Ironclaw.
#[test]
fn packets_match_the_captures() {
    let file = FileId(0x6d6c);
    assert_eq!(get(property::FIRMWARE), padded(&[0x08, 0x02, 0x13]));
    assert_eq!(set(property::MODE, 2), padded(&[0x08, 0x01, 0x03, 0, 2]));
    assert_eq!(
        set(property::DPI_X, 1800),
        padded(&[0x08, 0x01, 0x21, 0x00, 0x08, 0x07])
    );
    assert_eq!(open(1, file), padded(&[0x08, 0x0d, 0x01, 0x6c, 0x6d]));
    assert_eq!(open(0, SLOTS[0]), padded(&[0x08, 0x0d, 0x00, 0x07]));
    assert_eq!(stat(1), padded(&[0x08, 0x09, 0x01]));
    assert_eq!(read(1), padded(&[0x08, 0x08, 0x01]));
    assert_eq!(close(1), padded(&[0x08, 0x05, 0x01, 0x01]));
    assert_eq!(close(0), padded(&[0x08, 0x05, 0x01, 0x00]));
}

#[test]
fn a_reply_answers_the_same_command_only() {
    let request = get(property::DPI_X);
    assert!(is_reply_to(&padded(&[0x00, 0x02, 0x00, 0x20]), &request));
    // A refusal is an answer.
    assert!(is_reply_to(&padded(&[0x00, 0x02, 0x05]), &request));
    assert!(!is_reply_to(&padded(&[0x00, 0x01]), &request));
    assert!(!is_reply_to(&[], &request));
    assert!(!is_reply_to(&[0x00], &request));
}

#[test]
fn a_reply_is_split_after_its_status() {
    let mut report = padded(&[0x00, 0x02, 0x00, 0x05, 0x00, 0x29]);
    report[63] = 0xaa;
    let reply = Reply::parse(&report).unwrap();
    assert_eq!((reply.command, reply.status), (CMD_GET, STATUS_OK));
    let data = reply.data().unwrap();
    assert_eq!(data[..3], [5, 0, 41]);
    assert_eq!(data[DATA_LEN - 1], 0xaa);
}

/// This came back for property 26.
#[test]
fn a_refusal_hides_the_junk_behind_it() {
    let report = padded(&[0x00, 0x02, 0x05, 0xa0, 0x63, 0x00, 0x20]);
    let reply = Reply::parse(&report).unwrap();
    assert_eq!(reply.status, STATUS_NOT_SUPPORTED);
    assert!(reply.data().is_err());
}

#[test]
fn a_short_reply_is_an_error_not_a_panic() {
    let report = padded(&[0x00, 0x02]);
    for len in 0..REPORT_LEN {
        assert!(Reply::parse(&report[..len]).is_err(), "{len} bytes");
    }
}

// --------------------------------------------------------------- directory ---

#[test]
fn directories_parse() {
    for (slot, bindings) in [0x6d61, 0x6d69, 0x6d73].into_iter().enumerate() {
        let got = Directory::parse(&directory(slot)).unwrap();
        assert_eq!(got.bindings, Some(FileId(bindings)));
        assert_eq!(got.settings, Some(SETTINGS_FILES[slot]));
        assert_eq!(got.name, format!("DARK CORE RGB PRO HW{}", slot + 1));
    }
}

/// The places are fixed, so a missing file doesn't move the next one up.
#[test]
fn file_0_is_no_file() {
    let mut file = directory(0);
    file[6..8].fill(0);
    let got = Directory::parse(&file).unwrap();
    assert_eq!(got.bindings, None);
    assert_eq!(got.settings, Some(SETTINGS_FILES[0]));
}

#[test]
fn a_directory_with_the_wrong_marker_is_an_error() {
    assert!(Directory::parse(&HW1_SETTINGS).is_err());
}

/// Up to the last letter of the name; the 0 after it isn't counted.
#[test]
fn a_truncated_directory_is_an_error_not_a_panic() {
    for len in 0..53 {
        assert!(
            Directory::parse(&HW1_DIRECTORY[..len]).is_err(),
            "{len} bytes"
        );
    }
}

#[test]
fn a_name_longer_than_the_file_is_an_error_not_a_panic() {
    let mut file = directory(0);
    file[30..32].fill(0xff);
    assert!(Directory::parse(&file).is_err());
}

// ---------------------------------------------------------------- settings ---

fn stage(dpi: u16) -> Stage {
    Stage {
        x: dpi.into(),
        y: dpi.into(),
        color: Color::new(0x00, 0xbf, 0xff),
        enabled: true,
    }
}

#[test]
fn stages_parse() {
    for (slot, stages) in STAGES.iter().enumerate() {
        let settings = Settings::parse(&settings(slot)).unwrap();
        for (n, dpi) in stages.iter().enumerate() {
            assert_eq!(settings.stage(n as u8), Some(stage(*dpi)), "{slot}/{n}");
        }
    }
}

#[test]
fn settings_are_looked_up_by_property() {
    let settings = Settings::parse(&HW1_SETTINGS).unwrap();
    assert_eq!(settings.get(property::STAGE_MASK), Some(0x8000_0007));
    assert_eq!(settings.get(0x49), Some(0x00ff_0000));
    assert_eq!(settings.get(property::ANGLE_SNAP), Some(0));
    assert_eq!(settings.get(property::DPI_X), None);
}

#[test]
fn there_is_no_stage_3() {
    let settings = Settings::parse(&HW1_SETTINGS).unwrap();
    for n in [NUM_STAGES, NUM_STAGES + 1, u8::MAX] {
        assert_eq!(settings.stage(n), None, "stage {n}");
    }
}

/// Made up: X and Y never differ on the mouse.
#[test]
fn x_and_y_are_not_swapped() {
    let settings = settings_with(&[
        (0x28, 6),
        (0x27, 5),
        (0x26, 4),
        (0x25, 3),
        (0x24, 2),
        (0x23, 1),
        (0x2f, 0x0011_2233),
        (0x30, 0),
        (0x31, 0),
        (0x1f, 7),
    ]);
    let xy = |n| settings.stage(n).map(|stage| (stage.x, stage.y));
    assert_eq!(
        [xy(0), xy(1), xy(2)],
        [Some((1, 2)), Some((3, 4)), Some((5, 6))]
    );
    assert_eq!(settings.stage(0).unwrap().color, Color::new(17, 34, 51));
}

/// The mask an Ironclaw had with only its middle stage on.
#[test]
fn each_stage_has_its_own_enable_bit() {
    let mut file = settings(0);
    file[6..10].copy_from_slice(&0x8000_0002_u32.to_le_bytes());
    let settings = Settings::parse(&file).unwrap();
    let enabled = [0, 1, 2].map(|n| settings.stage(n).unwrap().enabled);
    assert_eq!(enabled, [false, true, false]);
}

#[test]
fn a_stage_missing_a_property_is_none() {
    let all = [(0x23, 1), (0x24, 1), (0x2f, 1), (0x1f, 7)];
    assert!(settings_with(&all).stage(0).is_some());
    for skip in 0..all.len() {
        let mut some = all.to_vec();
        some.remove(skip);
        assert_eq!(settings_with(&some).stage(0), None, "{some:x?}");
    }
}

#[test]
fn a_settings_file_of_the_wrong_length_is_an_error_not_a_panic() {
    for len in 0..HW1_SETTINGS.len() {
        assert!(Settings::parse(&HW1_SETTINGS[..len]).is_err(), "{len}");
    }
    let mut long = settings(0);
    long.push(0);
    assert!(Settings::parse(&long).is_err());
}

#[test]
fn a_settings_file_with_the_wrong_marker_is_an_error() {
    let mut file = settings(0);
    file[0] = 0x1e;
    assert!(Settings::parse(&file).is_err());
}

// ------------------------------------------------------------ guess_active ---

fn stored(slot: usize) -> Option<StoredProfile> {
    Some(StoredProfile {
        name: format!("HW{}", slot + 1),
        settings: Settings::parse(&settings(slot)).unwrap(),
    })
}

fn live(stage: u8, dpi: u32) -> Live {
    Live {
        stage,
        x: dpi,
        y: dpi,
        report_rate: 1000,
    }
}

#[test]
fn a_stage_is_found_by_its_dpi() {
    let settings = Settings::parse(&settings(1)).unwrap();
    assert_eq!(settings.stage_at(400, 400), Some(0));
    assert_eq!(settings.stage_at(1500, 1500), Some(2));
    assert_eq!(settings.stage_at(800, 400), None);
    assert_eq!(settings.stage_at(3000, 3000), None);
}

/// The DPI button skips them, so the mouse can't be on one.
#[test]
fn a_stage_switched_off_is_not_found_by_its_dpi() {
    let mut file = settings(0);
    file[6..10].copy_from_slice(&0x8000_0005_u32.to_le_bytes());
    let settings = Settings::parse(&file).unwrap();
    assert_eq!(settings.stage_at(1500, 1500), None);
    assert_eq!(settings.stage_at(3000, 3000), Some(2));
}

/// Each of these was seen on the mouse with property 1e at 1.
#[test]
fn the_active_profile_is_the_first_with_the_live_dpi() {
    let all = [stored(0), stored(1), stored(2)];
    for (dpi, slot) in [(800, 0), (1500, 0), (3000, 0), (400, 1)] {
        assert_eq!(guess_active(&all, &live(1, dpi)), Some(slot), "{dpi}");
    }
    assert_eq!(guess_active(&all, &live(1, 6000)), Some(2));
    assert_eq!(guess_active(&[None, stored(1)], &live(1, 800)), Some(1));
}

#[test]
fn both_axes_have_to_match() {
    let all = [stored(0), stored(1), stored(2)];
    // Only HW2 has 400, so a match on one axis would be Some(1).
    for (x, y) in [(400, 900), (900, 400)] {
        let mut live = live(1, x);
        live.y = y;
        assert_eq!(guess_active(&all, &live), Some(0), "{x} by {y}");
    }
}

#[test]
fn with_no_match_the_first_stored_profile_is_active() {
    assert_eq!(
        guess_active(&[None, stored(1), stored(2)], &live(1, 1234)),
        Some(1)
    );
    assert_eq!(guess_active(&[None, None, None], &live(1, 800)), None);
    assert_eq!(guess_active(&[stored(0)], &live(9, 800)), Some(0));
}

// -------------------------------------------------------------- fake mouse ---
//
// A datagram socketpair, one datagram a report.

struct FakeMouse {
    mode: u8,
    /// The file handle 1 has open.
    open: Option<u16>,
    files: HashMap<u16, Vec<u8>>,
    properties: HashMap<u8, Vec<u8>>,
    /// Says yes to a mode change but stays put, when asked for this one.
    ignores_mode: Option<u8>,
    refuses_reads: bool,
    /// Never answers this command.
    mute: Option<u8>,
    /// What stat says, instead of the real size.
    claims: Option<u32>,
}

impl FakeMouse {
    fn captured() -> Self {
        let mut files = HashMap::new();
        for slot in 0..NUM_PROFILES {
            files.insert(SLOTS[slot].0, directory(slot));
            files.insert(SETTINGS_FILES[slot].0, settings(slot));
        }
        let properties = HashMap::from([
            (0x01, vec![4]),
            (0x13, vec![5, 0, 0x29]),
            (0x1e, vec![1]),
            (0x21, vec![0x20, 0x03]),
            (0x22, vec![0x20, 0x03]),
        ]);
        Self {
            mode: 1,
            open: None,
            files,
            properties,
            ignores_mode: None,
            refuses_reads: false,
            mute: None,
            claims: None,
        }
    }

    /// In software mode, with one more file.
    fn with_file(id: u16, file: Vec<u8>) -> Self {
        let mut mouse = Self::captured();
        mouse.mode = 2;
        mouse.files.insert(id, file);
        mouse
    }

    /// Status and data.
    fn answer(&mut self, request: &[u8], at: &mut usize) -> (u8, Vec<u8>) {
        let word = |i| u16::from_le_bytes([request[i], request[i + 1]]);
        let open = self.open.and_then(|id| self.files.get(&id));
        match request[1] {
            CMD_GET if request[2] == 0x03 => (0, vec![self.mode]),
            CMD_GET => match self.properties.get(&request[2]) {
                Some(value) => (0, value.clone()),
                None => (STATUS_NOT_SUPPORTED, vec![0x40]),
            },
            CMD_SET => {
                assert_eq!(word(2), property::MODE, "only the mode may be set");
                if self.ignores_mode != Some(request[4]) {
                    self.mode = request[4];
                }
                (0, vec![])
            }
            CMD_OPEN => {
                assert_eq!(request[2], HANDLE_FILES);
                let known = self.files.contains_key(&word(3));
                if self.mode != 2 || self.open.is_some() || !known {
                    return (STATUS_NOT_OPENED, vec![]);
                }
                self.open = Some(word(3));
                *at = 0;
                (0, vec![])
            }
            CMD_STAT => {
                let len = open.expect("stat with nothing open").len() as u32;
                let mut data = vec![len as u8 & 0x0f, 0x0e];
                data.extend(self.claims.unwrap_or(len).to_le_bytes());
                (0, data)
            }
            CMD_READ if self.refuses_reads => (0x01, vec![]),
            CMD_READ => {
                let file = open.expect("read with nothing open");
                let end = file.len().min(*at + DATA_LEN);
                let data = file[*at..end].to_vec();
                *at = end;
                (0, data)
            }
            CMD_CLOSE => {
                assert_eq!(request[2..4], [0x01, HANDLE_FILES]);
                self.open = None;
                (0, vec![])
            }
            command => panic!("command {command:#04x} is not one we send"),
        }
    }

    fn serve(mut self, node: &UnixDatagram) -> (Self, Vec<Report>) {
        let mut requests = Vec::new();
        let mut at = 0;
        let mut buf = [0; 128];
        loop {
            let n = node.recv(&mut buf).expect("the test never hung up");
            if n == HANG_UP.len() {
                return (self, requests);
            }
            assert_eq!(n, REPORT_LEN + 1);
            assert_eq!(buf[0], 0x00, "the dummy report ID");
            let request: Report = buf[1..n].try_into().unwrap();
            assert_eq!(request[0], MAGIC);
            requests.push(request);
            let (status, data) = self.answer(&request, &mut at);
            if self.mute == Some(request[1]) {
                continue;
            }
            let mut reply = padded(&[0x00, request[1], status]);
            reply[HEADER_LEN..HEADER_LEN + data.len()].copy_from_slice(&data);
            node.send(&reply).unwrap();
        }
    }
}

const HANG_UP: [u8; 1] = [0xff];

fn fake_node() -> (HidrawDevice, UnixDatagram, UnixDatagram) {
    let (ours, mouse) = UnixDatagram::pair().expect("socketpair");
    mouse
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let hang_up = ours.try_clone().unwrap();
    let info = HidInfo {
        bus: BusType::Usb,
        vendor: 0x1b1c,
        product: 0x1b80,
        name: "not a real Dark Core".to_string(),
        phys: "test".to_string(),
    };
    let ours = File::from(std::os::fd::OwnedFd::from(ours));
    let node = HidrawDevice::from_parts(ours, "/dev/hidraw-fake", info);
    (node, mouse, hang_up)
}

struct Ran<T> {
    got: T,
    /// As `call` left it.
    mouse: FakeMouse,
    requests: Vec<Report>,
}

impl<T> Ran<T> {
    fn commands(&self) -> Vec<u8> {
        self.requests.iter().map(|request| request[1]).collect()
    }

    /// Every mode asked for, in order.
    fn modes_set(&self) -> Vec<u8> {
        let sets = self.requests.iter().filter(|r| r[1] == CMD_SET);
        sets.map(|request| request[4]).collect()
    }
}

fn with_mouse<T>(mouse: FakeMouse, call: impl FnOnce(&mut CorsairBragi<'_>) -> T) -> Ran<T> {
    let (mut node, theirs, hang_up) = fake_node();
    let thread = thread::spawn(move || mouse.serve(&theirs));
    let got = call(&mut CorsairBragi::new(&mut node));
    hang_up.send(&HANG_UP).expect("the fake mouse is gone");
    let (mouse, requests) = thread.join().expect("the fake mouse panicked");
    Ran {
        got,
        mouse,
        requests,
    }
}

// ----------------------------------------------------------------- request ---

/// Asks for the DPI with `queued` already waiting, and `answers` sent once
/// the request is in.
fn ask_dpi(queued: &[Report], answers: Vec<Report>) -> Result<Reply> {
    let (mut node, theirs, _ours) = fake_node();
    for report in queued {
        theirs.send(report).unwrap();
    }
    let thread = thread::spawn(move || {
        theirs.recv(&mut [0; 128]).expect("no request came");
        for answer in answers {
            theirs.send(&answer).unwrap();
        }
        theirs
    });
    let got = CorsairBragi::new(&mut node).request(&get(property::DPI_X));
    thread.join().unwrap();
    got
}

const DPI_800: [u8; 5] = [0x00, 0x02, 0x00, 0x20, 0x03];

#[test]
fn a_request_returns_its_reply() {
    let got = ask_dpi(&[], vec![padded(&DPI_800)]).unwrap();
    assert_eq!(got, Reply::parse(&padded(&DPI_800)).unwrap());
}

/// Same command, so only draining first tells them apart.
#[test]
fn a_late_reply_to_an_earlier_request_is_dropped() {
    let late = padded(&[0x00, 0x02, 0x00, 0x99, 0x99]);
    let got = ask_dpi(&[late, late], vec![padded(&DPI_800)]).unwrap();
    assert_eq!(got.data().unwrap()[..2], [0x20, 0x03]);
}

#[test]
fn a_request_skips_replies_to_other_commands() {
    let other = padded(&[0x00, 0x09, 0x00, 0x99]);
    let got = ask_dpi(&[], vec![other, padded(&DPI_800)]).unwrap();
    assert_eq!(got.data().unwrap()[..2], [0x20, 0x03]);
}

#[test]
fn a_refused_request_is_still_a_reply() {
    let got = ask_dpi(&[], vec![padded(&[0x00, 0x02, 0x05, 0x40])]).unwrap();
    assert_eq!(got.status, STATUS_NOT_SUPPORTED);
}

/// Zeros after a cut-off reply would read as status 0, no data.
#[test]
fn a_cut_off_reply_is_an_error() {
    let (mut node, theirs, _ours) = fake_node();
    let thread = thread::spawn(move || {
        theirs.recv(&mut [0; 128]).expect("no request came");
        theirs.send(&[0x00, CMD_GET]).unwrap();
        theirs
    });
    let got = CorsairBragi::new(&mut node).request(&get(property::DPI_X));
    thread.join().unwrap();
    assert!(got.is_err(), "{got:?}");
}

#[test]
fn no_reply_is_a_timeout() {
    let started = Instant::now();
    let got = ask_dpi(&[], vec![]);
    let elapsed = started.elapsed();
    assert!(matches!(got, Err(Error::Timeout { .. })), "{got:?}");
    assert!(elapsed >= REQUEST_TIMEOUT, "gave up after {elapsed:?}");
    assert!(elapsed < REQUEST_TIMEOUT * 3, "took {elapsed:?}");
}

#[test]
fn a_failed_write_is_an_error_not_a_timeout() {
    let (mut node, theirs, _ours) = fake_node();
    drop(theirs);
    let got = CorsairBragi::new(&mut node).request(&get(property::DPI_X));
    assert!(matches!(got, Err(Error::Io { .. })), "{got:?}");
}

// -------------------------------------------------------------- properties ---

#[test]
fn a_refused_property_is_an_error() {
    let ran = with_mouse(FakeMouse::captured(), |mouse| mouse.property(0x26));
    assert!(ran.got.is_err());
}

#[test]
fn firmware_is_three_plain_numbers() {
    let ran = with_mouse(FakeMouse::captured(), |mouse| mouse.firmware());
    assert_eq!(ran.got.unwrap(), "5.0.41");
}

/// Hardware mode is enough.
#[test]
fn live_settings_need_no_mode_change() {
    let ran = with_mouse(FakeMouse::captured(), |mouse| mouse.live());
    assert_eq!(ran.modes_set(), []);
    assert_eq!(ran.got.unwrap(), live(1, 800));
}

/// Made up, to tell X from Y.
#[test]
fn live_x_and_y_are_not_swapped() {
    let mut mouse = FakeMouse::captured();
    mouse.properties.insert(0x22, vec![0x50, 0x46]);
    let got = with_mouse(mouse, |mouse| mouse.live()).got.unwrap();
    assert_eq!((got.x, got.y), (800, 18000));
}

// -------------------------------------------------------------------- mode ---

#[test]
fn set_mode_changes_the_mode() {
    let ran = with_mouse(FakeMouse::captured(), |mouse| {
        mouse.set_mode(Mode::Software)?;
        mouse.mode()
    });
    assert_eq!(ran.modes_set(), [2]);
    assert_eq!(ran.got.unwrap(), Mode::Software);
}

#[test]
fn a_mode_that_doesnt_take_is_an_error() {
    let mut mouse = FakeMouse::captured();
    mouse.ignores_mode = Some(2);
    let ran = with_mouse(mouse, |mouse| mouse.set_mode(Mode::Software));
    assert!(ran.got.is_err());
}

/// The refusal itself, not what a read-back makes of it.
#[test]
fn a_refused_mode_is_an_error_without_a_read_back() {
    let (mut node, theirs, _ours) = fake_node();
    let thread = thread::spawn(move || {
        theirs.recv(&mut [0; 128]).expect("no request came");
        let refusal = padded(&[0x00, CMD_SET, STATUS_NOT_SUPPORTED]);
        theirs.send(&refusal).unwrap();
        theirs
    });
    let got = CorsairBragi::new(&mut node).set_mode(Mode::Software);
    let theirs = thread.join().unwrap();
    let err = got.unwrap_err().to_string();
    assert!(err.contains("refused"), "{err}");
    theirs.set_nonblocking(true).unwrap();
    assert!(theirs.recv(&mut [0; 128]).is_err(), "sent something else");
}

#[test]
fn software_mode_lasts_as_long_as_the_closure() {
    let ran = with_mouse(FakeMouse::captured(), |mouse| {
        mouse.in_software_mode(|mouse| mouse.mode())
    });
    assert_eq!(ran.got.as_ref().unwrap(), &Mode::Software);
    assert_eq!(ran.modes_set(), [2, 1]);
    assert_eq!(ran.mouse.mode, 1);
}

/// ckb-next leaves it there while it runs.
#[test]
fn a_mouse_found_in_software_mode_stays_in_it() {
    let mut mouse = FakeMouse::captured();
    mouse.mode = 2;
    let ran = with_mouse(mouse, |mouse| mouse.in_software_mode(|_| Ok(())));
    assert!(ran.got.is_ok());
    assert_eq!(ran.mouse.mode, 2);
}

#[test]
fn an_error_in_software_mode_still_restores_the_mode() {
    let ran = with_mouse(FakeMouse::captured(), |mouse| {
        mouse.in_software_mode(|_| Err::<(), _>(Error::Other("ours".to_owned())))
    });
    assert_eq!(ran.got.unwrap_err().to_string(), "ours");
    assert_eq!(ran.mouse.mode, 1);
}

#[test]
fn a_failed_restore_is_an_error() {
    let mut mouse = FakeMouse::captured();
    mouse.ignores_mode = Some(1);
    let ran = with_mouse(mouse, |mouse| mouse.in_software_mode(|_| Ok(())));
    assert!(ran.got.is_err());
}

#[test]
fn a_failed_restore_doesnt_hide_the_first_error() {
    let mut mouse = FakeMouse::captured();
    mouse.ignores_mode = Some(1);
    let ran = with_mouse(mouse, |mouse| {
        mouse.in_software_mode(|_| Err::<(), _>(Error::Other("ours".to_owned())))
    });
    assert_eq!(ran.got.unwrap_err().to_string(), "ours");
}

#[test]
fn nothing_runs_if_software_mode_is_refused() {
    let mut mouse = FakeMouse::captured();
    mouse.ignores_mode = Some(2);
    let mut called = false;
    let ran = with_mouse(mouse, |mouse| {
        mouse.in_software_mode(|_| {
            called = true;
            Ok(())
        })
    });
    assert!(ran.got.is_err());
    assert!(!called);
}

// ------------------------------------------------------------------- files ---

#[test]
fn a_file_is_opened_sized_read_and_closed() {
    let mouse = FakeMouse::with_file(0x6d63, settings(0));
    let ran = with_mouse(mouse, |mouse| mouse.read_file(FileId(0x6d63)));
    // 100 bytes is two reads.
    let expected = [CMD_OPEN, CMD_STAT, CMD_READ, CMD_READ, CMD_CLOSE];
    assert_eq!(ran.commands(), expected);
    assert_eq!(ran.got.unwrap(), HW1_SETTINGS);
}

/// Around one and two whole reads. Made up.
#[test]
fn files_of_any_length_come_back_whole() {
    for len in [0, 1, 60, 61, 62, 121, 122, 123, 2677] {
        let file: Vec<u8> = (0..len).map(|i| i as u8 | 1).collect();
        let mouse = FakeMouse::with_file(0x1234, file.clone());
        let ran = with_mouse(mouse, |mouse| mouse.read_file(FileId(0x1234)));
        assert_eq!(ran.got.unwrap(), file, "{len} bytes");
        assert_eq!(ran.mouse.open, None);
    }
}

#[test]
fn a_handle_left_open_is_closed_first() {
    let mut mouse = FakeMouse::with_file(0x6d63, settings(0));
    mouse.open = Some(0x07);
    let ran = with_mouse(mouse, |mouse| mouse.read_file(FileId(0x6d63)));
    assert_eq!(ran.commands()[..3], [CMD_OPEN, CMD_CLOSE, CMD_OPEN]);
    assert_eq!(ran.got.unwrap(), HW1_SETTINGS);
}

/// What the mouse does with every file in hardware mode.
#[test]
fn a_file_that_wont_open_is_tried_twice() {
    let ran = with_mouse(FakeMouse::captured(), |mouse| mouse.read_file(SLOTS[0]));
    assert!(ran.got.is_err());
    let opens = ran.commands().iter().filter(|&&c| c == CMD_OPEN).count();
    assert_eq!(opens, 2);
}

#[test]
fn a_file_too_big_to_be_real_is_closed_unread() {
    let mut mouse = FakeMouse::with_file(0x6d63, settings(0));
    mouse.claims = Some(MAX_FILE_LEN as u32 + 1);
    let ran = with_mouse(mouse, |mouse| mouse.read_file(FileId(0x6d63)));
    assert!(ran.got.is_err());
    assert!(!ran.commands().contains(&CMD_READ));
    assert_eq!(ran.mouse.open, None);
}

#[test]
fn a_refused_read_still_closes_the_file() {
    let mut mouse = FakeMouse::with_file(0x6d63, settings(0));
    mouse.refuses_reads = true;
    let ran = with_mouse(mouse, |mouse| mouse.read_file(FileId(0x6d63)));
    assert!(ran.got.is_err());
    assert_eq!(ran.mouse.open, None);
}

#[test]
fn a_stored_profile_is_its_name_and_settings() {
    let mut mouse = FakeMouse::captured();
    mouse.mode = 2;
    let ran = with_mouse(mouse, |mouse| mouse.stored_profile(SLOTS[2]));
    let got = ran.got.unwrap().expect("slot 9 isn't empty");
    assert_eq!(got.name, "DARK CORE RGB PRO HW3");
    assert_eq!(got.settings.stage(2), Some(stage(6000)));
}

/// How an Ironclaw answers for a slot with nothing saved.
#[test]
fn an_empty_slot_is_none() {
    let mouse = FakeMouse::with_file(0x08, vec![]);
    let ran = with_mouse(mouse, |mouse| mouse.stored_profile(SLOTS[1]));
    assert_eq!(ran.got.unwrap(), None);
}

#[test]
fn a_profile_with_no_settings_file_is_an_error() {
    let mut file = directory(1);
    file[8..10].fill(0);
    let mouse = FakeMouse::with_file(0x08, file);
    let ran = with_mouse(mouse, |mouse| mouse.stored_profile(SLOTS[1]));
    assert!(ran.got.is_err());
}

// --------------------------------------------------------------- read_into ---

fn device() -> Device {
    let model = ModelId::new(BusType::Usb, 0x1b1c, 0x1b80);
    Device::new(model, "Corsair Dark Core RGB Pro", "corsair_bragi")
}

fn read_device(mouse: FakeMouse) -> Ran<Result<Device>> {
    with_mouse(mouse, |mouse| {
        let mut device = device();
        mouse.read_into(&mut device)?;
        Ok(device)
    })
}

#[test]
fn the_whole_mouse_reads() {
    let ran = read_device(FakeMouse::captured());
    assert_eq!((ran.mouse.mode, ran.mouse.open), (1, None));
    assert_eq!(ran.modes_set(), [2, 1]);

    let device = ran.got.unwrap();
    assert_eq!(device.firmware_version, "5.0.41");
    assert_eq!(device.profiles.len(), NUM_PROFILES);
    assert!(!device.is_dirty());
    for (slot, profile) in device.profiles.iter().enumerate() {
        assert_eq!(profile.index as usize, slot);
        assert_eq!(profile.name, format!("DARK CORE RGB PRO HW{}", slot + 1));
        assert!(!profile.disabled);
        assert_eq!(profile.report_rate, 1000);
        assert!(profile.report_rates.contains(&1000));
        let dpis: Vec<_> = profile.resolutions.iter().map(|res| res.dpi).collect();
        assert_eq!(dpis, STAGES[slot].map(|dpi| Dpi::Single(dpi.into())));
        for (n, resolution) in profile.resolutions.iter().enumerate() {
            assert_eq!(resolution.index as usize, n);
            assert!(!resolution.is_disabled);
        }
    }
}

/// The captured mouse, moved to `dpi` with the DPI button.
fn captured_at(dpi: u16) -> FakeMouse {
    let mut mouse = FakeMouse::captured();
    for axis in [0x21, 0x22] {
        mouse.properties.insert(axis, dpi.to_le_bytes().to_vec());
    }
    mouse
}

/// Property 1e is 1 throughout, as on the mouse.
#[test]
fn the_stage_with_the_live_dpi_is_active_in_the_active_profile() {
    for (dpi, slot, stage) in [
        (800, 0, 0),
        (1500, 0, 1),
        (3000, 0, 2),
        (400, 1, 0),
        (6000, 2, 2),
    ] {
        let device = read_device(captured_at(dpi)).got.unwrap();
        let active = device.profiles.iter().position(|p| p.is_active);
        assert_eq!(active, Some(slot), "{dpi}");
        let stages = &device.profiles[slot].resolutions;
        let active = stages.iter().position(|res| res.is_active);
        assert_eq!(active, Some(stage), "{dpi}");
    }
}

/// Also with a DPI that no profile has.
#[test]
fn every_saved_profile_has_one_active_stage() {
    for dpi in [400, 1234, 6000] {
        let device = read_device(captured_at(dpi)).got.unwrap();
        for profile in &device.profiles {
            let active = profile.resolutions.iter().filter(|res| res.is_active);
            assert_eq!(active.count(), 1, "{} at {dpi}", profile.name);
        }
    }
}

#[test]
fn a_stage_switched_off_is_disabled() {
    let mut mouse = FakeMouse::captured();
    mouse.files.get_mut(&0x6d75).unwrap()[6] = 0x05;
    let device = read_device(mouse).got.unwrap();
    let stages = &device.profiles[2].resolutions;
    let disabled: Vec<_> = stages.iter().map(|res| res.is_disabled).collect();
    assert_eq!(disabled, [false, true, false]);
}

/// Made up.
#[test]
fn different_axes_read_as_a_pair() {
    let mut mouse = FakeMouse::captured();
    // Stage 0's Y, from 1500.
    mouse.files.get_mut(&0x6d75).unwrap()[18..20].copy_from_slice(&[0x20, 0x03]);
    let device = read_device(mouse).got.unwrap();
    assert_eq!(
        device.profiles[2].resolutions[0].dpi,
        Dpi::Separate { x: 1500, y: 800 }
    );
}

/// Dropping it would renumber the ones after.
#[test]
fn an_empty_slot_is_a_disabled_profile() {
    let mut mouse = FakeMouse::captured();
    mouse.files.insert(0x07, vec![]);
    let device = read_device(mouse).got.unwrap();
    let disabled: Vec<_> = device.profiles.iter().map(|p| p.disabled).collect();
    assert_eq!(disabled, [true, false, false]);
    assert!(device.profiles[1].is_active);
}

/// `Device` wants exactly one.
#[test]
fn a_mouse_with_nothing_saved_still_has_an_active_profile() {
    let mut mouse = FakeMouse::captured();
    for slot in SLOTS {
        mouse.files.insert(slot.0, vec![]);
    }
    let device = read_device(mouse).got.unwrap();
    assert_eq!(device.profiles.len(), NUM_PROFILES);
    let active = device.profiles.iter().filter(|p| p.is_active).count();
    assert_eq!(active, 1);
}

#[test]
fn a_corrupt_profile_is_an_error_and_restores_the_mode() {
    let mut mouse = FakeMouse::captured();
    mouse.files.get_mut(&0x6d6b).unwrap()[0] = 0x00;
    let ran = read_device(mouse);
    assert!(ran.got.is_err());
    assert_eq!((ran.mouse.mode, ran.mouse.open), (1, None));
}

#[test]
fn a_mouse_that_stops_answering_reads_still_gets_its_mode_back() {
    let mut mouse = FakeMouse::captured();
    mouse.mute = Some(CMD_READ);
    let ran = read_device(mouse);
    assert!(matches!(ran.got, Err(Error::Timeout { .. })));
    assert_eq!((ran.mouse.mode, ran.mouse.open), (1, None));
}

// ----------------------------------------------------------------- backend ---

#[test]
fn a_reload_replaces_the_profiles() {
    let (mut node, theirs, hang_up) = fake_node();
    let thread = thread::spawn(move || FakeMouse::captured().serve(&theirs));
    let mut device = device();
    for _ in 0..2 {
        CorsairBragiBackend.reload(&mut device, &mut node).unwrap();
    }
    hang_up.send(&HANG_UP).unwrap();
    thread.join().unwrap();
    assert_eq!(device.profiles.len(), NUM_PROFILES);
}

#[test]
fn a_commit_is_refused_and_sends_nothing() {
    let (mut node, theirs, _ours) = fake_node();
    let got = CorsairBragiBackend.commit(&mut device(), &mut node);
    assert!(matches!(got, Err(Error::Unsupported(_))), "{got:?}");
    theirs.set_nonblocking(true).unwrap();
    assert!(theirs.recv(&mut [0; 128]).is_err());
}
