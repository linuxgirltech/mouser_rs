//! Unit tests for `driver::aerox`, compiled into it via `#[path]`.
//!
//! Every command is an output report, so the pipe posing as the node
//! ([`FakeNode`]) sees the whole commit and the sequences are checked end to end.
//!
//! Expected bytes come from rivalcfg itself: its `FakeDevice` driven through
//! `devices/aerox5.py` (rivalcfg ccf1970). Descriptors were read from a real
//! Aerox 5 (fw bcdDevice 1.00) through sysfs.

use std::fs::File;
use std::io::Read;
use std::os::fd::FromRawFd;

use super::*;
use crate::hid::HidInfo;
use crate::types::BusType;

// ------------------------------------------------------------------ oracle ---

/// rivalcfg's byte for 100, 200, ... 18000 dpi.
const RIVALCFG_DPI_BYTES: [u8; 180] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x0f, 0x10, 0x11,
    0x13, 0x14, 0x15, 0x16, 0x17, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1f, 0x20, 0x21, 0x22, 0x24, 0x25,
    0x26, 0x27, 0x28, 0x2a, 0x2b, 0x2c, 0x2d, 0x2e, 0x30, 0x31, 0x32, 0x33, 0x34, 0x36, 0x37, 0x38,
    0x39, 0x3a, 0x3c, 0x3d, 0x3e, 0x3f, 0x40, 0x42, 0x43, 0x44, 0x45, 0x46, 0x48, 0x49, 0x4a, 0x4b,
    0x4c, 0x4e, 0x4f, 0x50, 0x51, 0x52, 0x54, 0x55, 0x56, 0x57, 0x58, 0x5a, 0x5b, 0x5c, 0x5d, 0x5e,
    0x60, 0x61, 0x62, 0x63, 0x64, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x6c, 0x6d, 0x6e, 0x6f, 0x70, 0x72,
    0x73, 0x74, 0x75, 0x76, 0x78, 0x79, 0x7a, 0x7b, 0x7c, 0x7e, 0x7f, 0x80, 0x81, 0x82, 0x84, 0x85,
    0x86, 0x87, 0x88, 0x8a, 0x8b, 0x8c, 0x8d, 0x8e, 0x90, 0x91, 0x92, 0x93, 0x94, 0x96, 0x97, 0x98,
    0x99, 0x9a, 0x9b, 0x9d, 0x9e, 0x9f, 0xa0, 0xa1, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa9, 0xaa, 0xab,
    0xac, 0xad, 0xaf, 0xb0, 0xb1, 0xb2, 0xb3, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xbb, 0xbc, 0xbd, 0xbe,
    0xbf, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc7, 0xc8, 0xc9, 0xca, 0xcb, 0xcd, 0xce, 0xcf, 0xd0, 0xd1,
    0xd3, 0xd4, 0xd5, 0xd6,
];

/// `--buttons default`.
const RIVALCFG_DEFAULT_BUTTONS: [u8; 56] = [
    0x2a, 0x01, 0, 0, 0, 0, 0x02, 0, 0, 0, 0, 0x03, 0, 0, 0, 0, 0x04, 0, 0, 0, 0, 0x05, 0, 0, 0, 0,
    0x30, 0, 0, 0, 0, 0x00, 0, 0, 0, 0, 0x00, 0, 0, 0, 0, 0x00, 0, 0, 0, 0, 0x31, 0, 0, 0, 0, 0x32,
    0, 0, 0, 0,
];

/// `buttons(button1=a; button2=PlayPause; button6=button5; button7=scrollup)`.
const RIVALCFG_CUSTOM_BUTTONS: [u8; 56] = [
    0x2a, 0x51, 0x04, 0, 0, 0, 0x61, 0xcd, 0, 0, 0, 0x03, 0, 0, 0, 0, 0x04, 0, 0, 0, 0, 0x05, 0, 0,
    0, 0, 0x05, 0, 0, 0, 0, 0x31, 0, 0, 0, 0, 0x00, 0, 0, 0, 0, 0x00, 0, 0, 0, 0, 0x31, 0, 0, 0, 0,
    0x32, 0, 0, 0, 0,
];

const KEY_A: u32 = 30;
const KEY_PLAYPAUSE: u32 = 164;
/// AL Email Reader, consumer 0x18a: doesn't fit the one-byte slot.
const KEY_MAIL: u32 = 155;

// ------------------------------------------------------------- descriptors ---

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

const IFACE0: &str = "05010902a1010901a100a1020509190129081500250195087501810205010930093116018026ff7f75109502810609381581257f750895018106c0a102050c0a38021581257f750895018106c0a10206c1ff150026ff00750809f095058102c0c0c0";
const IFACE1: &str = "05010906a1018501050719e029e715002501750195088102750895018101050719002aff00150026ff00750895068100050819012903250175019503910295059101c0050c0901a1018502050c19002aff0f150026ff0f751095028100c0";
const IFACE2: &str = "0600ff0901a1010601ff150026ff00750809f09540810209f195409102c0";
const IFACE3: &str = "06c0ff0901a10106c1ff150026ff00750809f09540810209f19540910209f2960202b102c0";

fn config_node(hex: &str) -> bool {
    Aerox::is_config_node(&ReportDescriptor::parse(&unhex(hex)).unwrap())
}

#[test]
fn only_interface_3_is_the_config_node() {
    assert!(config_node(IFACE3));
    assert!(
        !config_node(IFACE0),
        "boot mouse, but it declares 0xffc1 too"
    );
    assert!(!config_node(IFACE1), "keyboard and consumer");
    assert!(!config_node(IFACE2), "the other vendor page");
}

// -------------------------------------------------------------- constants ---

#[test]
fn the_capabilities_are_the_ones_rivalcfg_lists() {
    // Literals on purpose: these describe the hardware.
    assert_eq!(NUM_RESOLUTIONS, 5);
    assert_eq!(NUM_BUTTONS, 9);
    assert_eq!(NUM_LEDS, 3);
    assert_eq!(REPORT_RATES, [125, 250, 500, 1000]);
    assert_eq!((DPI_MIN, DPI_MAX, DPI_STEP), (100, 18_000, 100));
}

#[test]
fn the_button_packet_is_rivalcfgs_length() {
    assert_eq!(BUTTON_PACKET_LEN, RIVALCFG_DEFAULT_BUTTONS.len());
}

// --------------------------------------------------------------------- dpi ---

#[test]
fn every_dpi_byte_matches_rivalcfg() {
    for (i, &want) in RIVALCFG_DPI_BYTES.iter().enumerate() {
        let dpi = DPI_MIN + DPI_STEP * i as u32;
        assert_eq!(dpi_to_byte(dpi).unwrap(), want, "{dpi} dpi");
    }
}

#[test]
fn dpi_keeps_rivalcfgs_float_drift() {
    // 15 * 1.2 is 18, but summing 1.2 fifteen times lands under it.
    assert_eq!(dpi_to_byte(1600).unwrap(), 0x11);
    assert_eq!(dpi_to_byte(600).unwrap(), 0x06);
}

#[test]
fn dpi_off_the_grid_is_rejected() {
    for dpi in [0, 50, 150, 18_100, u32::MAX] {
        assert!(
            matches!(dpi_to_byte(dpi), Err(Error::InvalidValue { .. })),
            "{dpi}"
        );
    }
}

fn factory() -> Device {
    factory_device(
        "SteelSeries Aerox 5",
        DeviceType::Mouse,
        &HidInfo {
            bus: BusType::Usb,
            vendor: 0x1038,
            product: 0x1850,
            name: "not a real Aerox".to_string(),
            phys: "test".to_string(),
        },
        "/dev/hidraw-aerox-fake".into(),
    )
}

fn profile(device: &mut Device) -> &mut Profile {
    &mut device.profiles[0]
}

#[test]
fn the_factory_presets_are_rivalcfgs_default_sensitivity() {
    let mut device = factory();
    assert_eq!(
        dpi_packet(&profile(&mut device).resolutions).unwrap(),
        [0x2d, 0x05, 0x00, 0x03, 0x08, 0x0d, 0x1b, 0x25]
    );
}

#[test]
fn disabled_presets_drop_out_and_the_selection_follows() {
    let mut device = factory();
    let p = profile(&mut device);
    p.resolutions[3].is_disabled = true;
    p.resolutions[4].is_disabled = true;
    p.set_active_resolution(2).unwrap();
    // rivalcfg: set_sensitivity("400, 800, 1200", 2)
    assert_eq!(
        dpi_packet(&p.resolutions).unwrap(),
        [0x2d, 0x03, 0x02, 0x03, 0x08, 0x0d]
    );
}

#[test]
fn a_disabled_preset_before_the_active_one_shifts_the_selection() {
    let mut device = factory();
    let p = profile(&mut device);
    p.resolutions[0].is_disabled = true;
    p.set_active_resolution(2).unwrap();
    assert_eq!(
        dpi_packet(&p.resolutions).unwrap(),
        [0x2d, 0x04, 0x01, 0x08, 0x0d, 0x1b, 0x25]
    );
}

#[test]
fn the_active_preset_cannot_be_disabled() {
    let mut device = factory();
    let p = profile(&mut device);
    p.resolutions[0].is_disabled = true;
    assert!(matches!(
        dpi_packet(&p.resolutions),
        Err(Error::InvalidValue { .. })
    ));
}

#[test]
fn at_least_one_preset_stays_enabled() {
    let mut device = factory();
    let p = profile(&mut device);
    for res in &mut p.resolutions {
        res.is_disabled = true;
    }
    assert!(matches!(
        dpi_packet(&p.resolutions),
        Err(Error::InvalidValue { .. })
    ));
}

// ----------------------------------------------------------------- polling ---

#[test]
fn polling_bytes_run_backwards() {
    // 125 and 1000 from rivalcfg; the middle two from its profile table.
    assert_eq!(polling_byte(125).unwrap(), 0x04);
    assert_eq!(polling_byte(250).unwrap(), 0x03);
    assert_eq!(polling_byte(500).unwrap(), 0x02);
    assert_eq!(polling_byte(1000).unwrap(), 0x01);
}

#[test]
fn an_unlisted_rate_is_rejected() {
    for hz in [0, 2000, 333] {
        assert!(
            matches!(polling_byte(hz), Err(Error::InvalidValue { .. })),
            "{hz}"
        );
    }
}

// ----------------------------------------------------------------- buttons ---

#[test]
fn the_factory_buttons_are_rivalcfgs_default_mapping() {
    let mut device = factory();
    assert_eq!(
        button_packet(&profile(&mut device).buttons).unwrap(),
        RIVALCFG_DEFAULT_BUTTONS
    );
}

#[test]
fn keys_media_remaps_and_the_wheel_match_rivalcfg() {
    assert_eq!(hid_usage::keyboard_from_keycode(KEY_A), Some(0x04));
    assert_eq!(hid_usage::consumer_from_keycode(KEY_PLAYPAUSE), Some(0xcd));

    let mut device = factory();
    let p = profile(&mut device);
    p.buttons[0].set_action(ButtonAction::Key(KEY_A)).unwrap();
    p.buttons[1]
        .set_action(ButtonAction::Key(KEY_PLAYPAUSE))
        .unwrap();
    p.buttons[5].set_action(ButtonAction::Button(5)).unwrap();
    p.buttons[6]
        .set_action(ButtonAction::Special(SpecialAction::WheelUp))
        .unwrap();
    assert_eq!(button_packet(&p.buttons).unwrap(), RIVALCFG_CUSTOM_BUTTONS);
}

#[test]
fn the_factory_actions_survive_a_round_trip() {
    for slot in DEFAULT_BUTTONS {
        assert_eq!(encode_action(&decode_action(slot)).unwrap(), slot);
    }
}

#[test]
fn every_supported_action_survives_a_round_trip() {
    let actions = [
        ButtonAction::None,
        ButtonAction::Button(1),
        ButtonAction::Button(6),
        ButtonAction::Special(SpecialAction::ResolutionCycleUp),
        ButtonAction::Special(SpecialAction::WheelUp),
        ButtonAction::Special(SpecialAction::WheelDown),
        ButtonAction::Key(KEY_A),
        ButtonAction::Key(KEY_PLAYPAUSE),
    ];
    for action in actions {
        assert_eq!(
            decode_action(encode_action(&action).unwrap()),
            action,
            "{action:?}"
        );
    }
}

#[test]
fn buttons_7_to_9_cannot_be_targets() {
    for n in [0, 7, 9] {
        assert!(
            matches!(
                encode_action(&ButtonAction::Button(n)),
                Err(Error::InvalidValue { .. })
            ),
            "{n}"
        );
    }
}

#[test]
fn what_the_slot_cannot_hold_is_unsupported() {
    let unsupported = [
        ButtonAction::Key(KEY_MAIL),
        ButtonAction::Special(SpecialAction::ProfileCycleUp),
        ButtonAction::Macro(Vec::new()),
    ];
    for action in unsupported {
        assert!(
            matches!(encode_action(&action), Err(Error::Unsupported(_))),
            "{action:?}"
        );
    }
    assert!(matches!(
        encode_action(&ButtonAction::Unknown),
        Err(Error::InvalidValue { .. })
    ));
}

#[test]
fn a_button_past_the_ninth_is_rejected() {
    let mut device = factory();
    let p = profile(&mut device);
    let mut extra = p.buttons[0].clone();
    extra.index = 9;
    p.buttons.push(extra);
    assert!(matches!(
        button_packet(&p.buttons),
        Err(Error::NoSuchIndex {
            kind: "button",
            index: 9
        })
    ));
}

// -------------------------------------------------------------------- leds ---

#[test]
fn zone_colours_match_rivalcfg() {
    let rgb = [0x11, 0x22, 0x33];
    assert_eq!(color_packet(0, rgb), [0x21, 0x01, 0x11, 0x22, 0x33]);
    assert_eq!(
        color_packet(1, rgb),
        [0x21, 0x02, 0, 0, 0, 0x11, 0x22, 0x33]
    );
    assert_eq!(
        color_packet(2, rgb),
        [0x21, 0x04, 0, 0, 0, 0, 0, 0, 0x11, 0x22, 0x33]
    );
}

#[test]
fn brightness_maps_onto_0_to_100() {
    assert_eq!(brightness_percent(0), 0);
    assert_eq!(brightness_percent(255), 100);
    // The hardware test: rivalcfg's 30 dimmed it.
    assert_eq!(brightness_percent(77), 30);
    assert_eq!(brightness_percent(10_000), 100);
}

#[test]
fn the_factory_leds_are_a_full_rainbow() {
    let mut device = factory();
    assert_eq!(
        led_packets(&profile(&mut device).leds),
        [vec![0x23, 100], vec![0x22, 0x07]]
    );
}

#[test]
fn static_off_and_rainbow_zones_mix() {
    let mut device = factory();
    let leds = &mut profile(&mut device).leds;
    leds[0].set_mode(LedMode::On).unwrap();
    leds[1].set_mode(LedMode::Off).unwrap();
    leds[2].set_brightness(128).unwrap();
    assert_eq!(
        led_packets(leds),
        [
            vec![0x23, 100],
            vec![0x22, 0x04],
            vec![0x21, 0x01, 0xff, 0x00, 0x00],
            vec![0x21, 0x02, 0, 0, 0, 0, 0, 0],
        ]
    );
}

#[test]
fn brightness_follows_led_0() {
    let mut device = factory();
    let leds = &mut profile(&mut device).leds;
    leds[0].set_brightness(77).unwrap();
    leds[2].set_brightness(0).unwrap();
    assert_eq!(led_packets(leds)[0], [0x23, 30]);
}

#[test]
fn static_colours_go_out_as_set() {
    let mut device = factory();
    let leds = &mut profile(&mut device).leds;
    for led in leds.iter_mut() {
        led.set_mode(LedMode::On).unwrap();
    }
    leds[1].set_color(Color::new(0x11, 0x22, 0x33)).unwrap();
    assert_eq!(
        led_packets(leds),
        [
            vec![0x23, 100],
            vec![0x21, 0x01, 0xff, 0x00, 0x00],
            vec![0x21, 0x02, 0, 0, 0, 0x11, 0x22, 0x33],
            vec![0x21, 0x04, 0, 0, 0, 0, 0, 0, 0x00, 0x00, 0xff],
        ]
    );
}

#[test]
fn off_zones_are_blacked_out() {
    let mut device = factory();
    let leds = &mut profile(&mut device).leds;
    for led in leds.iter_mut() {
        led.set_mode(LedMode::Off).unwrap();
    }
    assert_eq!(
        led_packets(leds),
        [
            vec![0x23, 100],
            color_packet(0, [0; 3]),
            color_packet(1, [0; 3]),
            color_packet(2, [0; 3]),
        ]
    );
}

#[test]
fn breathing_is_not_offered() {
    let mut device = factory();
    assert!(
        profile(&mut device).leds[0]
            .set_mode(LedMode::Breathing)
            .is_err()
    );
}

// ------------------------------------------------------------------ device ---

#[test]
fn the_factory_device_has_one_profile_of_everything() {
    let device = factory();
    assert_eq!(device.driver, "aerox");
    assert_eq!(device.profiles.len(), 1);

    let p = &device.profiles[0];
    assert!(p.is_active);
    assert!(!p.has_changes());
    assert_eq!(p.report_rate, 1000);
    assert_eq!(p.resolutions.len(), NUM_RESOLUTIONS);
    assert_eq!(p.buttons.len(), NUM_BUTTONS);
    assert_eq!(p.leds.len(), NUM_LEDS);

    assert!(
        p.resolutions
            .iter()
            .all(|r| r.caps.disable && !r.caps.separate_xy)
    );
    assert!(p.resolutions[0].is_active && p.resolutions[0].is_default);
    assert_eq!(p.resolutions[0].dpis.first(), Some(&DPI_MIN));
    assert_eq!(p.resolutions[0].dpis.last(), Some(&DPI_MAX));
}

// ------------------------------------------------------------------ commit ---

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
            "/dev/hidraw-aerox-fake",
            HidInfo {
                bus: BusType::Usb,
                vendor: 0x1038,
                product: 0x1850,
                name: "not a real Aerox".to_string(),
                phys: "test".to_string(),
            },
        );
        Self {
            hidraw,
            wire: read_end,
        }
    }

    /// Each report minus its dummy byte, so 64 bytes with the padding.
    fn sent(self) -> Vec<Vec<u8>> {
        let Self { hidraw, mut wire } = self;
        drop(hidraw);
        let mut bytes = Vec::new();
        wire.read_to_end(&mut bytes)
            .expect("read back the fake node");
        assert_eq!(bytes.len() % (REPORT_LEN + 1), 0, "a short report");
        bytes
            .chunks(REPORT_LEN + 1)
            .map(|report| {
                assert_eq!(report[0], 0x00, "no dummy report id");
                report[1..].to_vec()
            })
            .collect()
    }
}

/// What `sent` should see for these commands.
fn padded(commands: &[&[u8]]) -> Vec<Vec<u8>> {
    commands
        .iter()
        .map(|command| {
            let mut report = command.to_vec();
            report.resize(REPORT_LEN, 0);
            report
        })
        .collect()
}

fn commit(device: &mut Device, node: &mut FakeNode) -> Result<()> {
    AeroxBackend {
        delay: Duration::ZERO,
    }
    .commit(device, &mut node.hidraw)
}

const SAVE: [u8; 2] = [0x11, 0x00];

#[test]
fn nothing_staged_sends_nothing() {
    let mut device = factory();
    let mut node = FakeNode::new();
    commit(&mut device, &mut node).unwrap();
    assert!(node.sent().is_empty());
}

#[test]
fn a_rate_change_resends_the_presets_and_saves() {
    let mut device = factory();
    profile(&mut device).set_report_rate(125).unwrap();

    let mut node = FakeNode::new();
    commit(&mut device, &mut node).unwrap();
    assert_eq!(
        node.sent(),
        padded(&[
            &[0x2d, 0x05, 0x00, 0x03, 0x08, 0x0d, 0x1b, 0x25],
            &[0x2b, 0x04],
            &SAVE,
        ])
    );
    assert!(!device.is_dirty());
}

#[test]
fn a_dpi_change_sends_only_the_presets() {
    let mut device = factory();
    profile(&mut device).resolutions[1]
        .set_dpi(Dpi::Single(1600))
        .unwrap();

    let mut node = FakeNode::new();
    commit(&mut device, &mut node).unwrap();
    assert_eq!(
        node.sent(),
        padded(&[&[0x2d, 0x05, 0x00, 0x03, 0x11, 0x0d, 0x1b, 0x25], &SAVE])
    );
}

#[test]
fn a_button_change_sends_the_whole_table() {
    let mut device = factory();
    profile(&mut device).buttons[0]
        .set_action(ButtonAction::Key(KEY_A))
        .unwrap();

    let mut node = FakeNode::new();
    commit(&mut device, &mut node).unwrap();
    let mut table = RIVALCFG_DEFAULT_BUTTONS;
    table[1..3].copy_from_slice(&[0x51, 0x04]);
    assert_eq!(node.sent(), padded(&[&table, &SAVE]));
}

#[test]
fn an_led_change_sends_every_zone() {
    let mut device = factory();
    profile(&mut device).leds[1].set_mode(LedMode::On).unwrap();

    let mut node = FakeNode::new();
    commit(&mut device, &mut node).unwrap();
    assert_eq!(
        node.sent(),
        padded(&[
            &[0x23, 100],
            &[0x22, 0x05],
            &[0x21, 0x02, 0, 0, 0, 0x00, 0xff, 0x00],
            &SAVE,
        ])
    );
}

#[test]
fn a_bad_value_sends_nothing_and_stays_staged() {
    let mut device = factory();
    let p = profile(&mut device);
    p.set_report_rate(500).unwrap();
    p.resolutions[0].is_disabled = true;

    let mut node = FakeNode::new();
    assert!(matches!(
        commit(&mut device, &mut node),
        Err(Error::InvalidValue { .. })
    ));
    assert!(device.is_dirty());
    assert!(node.sent().is_empty(), "validated before writing");
}

#[test]
fn an_oversized_command_is_refused_before_the_write() {
    let mut node = FakeNode::new();
    let mut aerox = Aerox::new(&mut node.hidraw, Duration::ZERO);
    assert!(matches!(
        aerox.send(&[0x2a; REPORT_LEN + 1]),
        Err(Error::Commit(_))
    ));
    assert!(matches!(aerox.send(&[]), Err(Error::Commit(_))));
    assert!(node.sent().is_empty());
}
