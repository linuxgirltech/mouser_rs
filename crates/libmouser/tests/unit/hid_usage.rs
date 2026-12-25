//! Unit tests for `hid_usage`, compiled into it via `#[path]`.
//!
//! Expected values are literals from `<linux/input-event-codes.h>` and the HID
//! Usage Tables, never read from `KEYBOARD` or `CONSUMER`.

use super::*;

// ------------------------------------------------------------- structure ---

#[test]
fn both_tables_are_sorted_by_usage_with_no_usage_listed_twice() {
    // Sorted order is what makes the first match the lowest usage.
    for pair in KEYBOARD.windows(2) {
        assert!(
            pair[0].0 < pair[1].0,
            "keyboard: {:#04x} then {:#04x}",
            pair[0].0,
            pair[1].0
        );
    }
    for pair in CONSUMER.windows(2) {
        assert!(
            pair[0].0 < pair[1].0,
            "consumer: {:#05x} then {:#05x}",
            pair[0].0,
            pair[1].0
        );
    }
}

#[test]
fn no_entry_maps_to_keycode_zero() {
    // 0 is KEY_RESERVED. "No key" means no entry, never a 0.
    assert!(KEYBOARD.iter().all(|&(_, keycode)| keycode != 0));
    assert!(CONSUMER.iter().all(|&(_, keycode)| keycode != 0));
}

// ------------------------------------------------------ keyboard → keycode ---

#[test]
fn keyboard_usages_map_to_their_kernel_keycodes() {
    for (usage, keycode, name) in [
        (0x04, 30, "A"),
        (0x1d, 44, "Z"),
        (0x1e, 2, "1"),
        (0x27, 11, "0"),
        (0x28, 28, "Enter"),
        (0x29, 1, "Escape"),
        (0x3a, 59, "F1"),
        (0x45, 88, "F12"),
        (0x7f, 113, "Mute"),
        (0xe0, 29, "Left Ctrl"),
        (0xe1, 42, "Left Shift"),
        (0xe2, 56, "Left Alt"),
        (0xe3, 125, "Left Meta"),
        (0xe7, 126, "Right Meta"),
    ] {
        assert_eq!(
            keycode_from_keyboard(usage),
            Some(keycode),
            "{name} ({usage:#04x})"
        );
    }
}

#[test]
fn the_c18_factory_side_buttons_decode_to_w_s_a_d_and_space() {
    // The usages in `BUTTON_DEFAULT` slots 7-11, in slot order.
    for (usage, keycode, name) in [
        (0x1a, 17, "W"),
        (0x16, 31, "S"),
        (0x04, 30, "A"),
        (0x07, 32, "D"),
        (0x2c, 57, "Space"),
    ] {
        assert_eq!(
            keycode_from_keyboard(usage),
            Some(keycode),
            "{name} ({usage:#04x})"
        );
    }
}

#[test]
fn reserved_error_and_unassigned_keyboard_usages_have_no_keycode() {
    // 0x00 reserved, 0x01-0x03 error codes, 0xe8-0xff unassigned.
    for usage in [0x00, 0x01, 0x02, 0x03, 0xe8, 0xff] {
        assert_eq!(keycode_from_keyboard(usage), None, "{usage:#04x}");
    }
}

// ------------------------------------------------------ keycode → keyboard ---

#[test]
fn keycodes_map_back_to_their_keyboard_usages() {
    for (keycode, usage, name) in [
        (30, 0x04, "KEY_A"),
        (57, 0x2c, "KEY_SPACE"),
        (29, 0xe0, "KEY_LEFTCTRL"),
        (88, 0x45, "KEY_F12"),
    ] {
        assert_eq!(
            keyboard_from_keycode(keycode),
            Some(usage),
            "{name} ({keycode})"
        );
    }
}

#[test]
fn a_keycode_with_two_keyboard_usages_gets_the_lower_one() {
    // libratbag's behaviour: the first match in a usage-ordered table.
    for (keycode, usage, name) in [
        (43, 0x31, "KEY_BACKSLASH"),
        (99, 0x46, "KEY_SYSRQ"),
        (117, 0x67, "KEY_KPEQUAL"),
    ] {
        assert_eq!(
            keyboard_from_keycode(keycode),
            Some(usage),
            "{name} ({keycode})"
        );
    }
}

#[test]
fn keycodes_without_a_keyboard_usage_have_none() {
    // KEY_RESERVED, BTN_LEFT, and nonsense.
    for keycode in [0, 0x110, u32::MAX] {
        assert_eq!(keyboard_from_keycode(keycode), None, "{keycode:#x}");
    }
}

// ------------------------------------------------------ consumer → keycode ---

#[test]
fn consumer_usages_map_to_their_kernel_keycodes() {
    for (usage, keycode, name) in [
        (0x0b5, 163, "Next Track"),
        (0x0b6, 165, "Previous Track"),
        (0x0cd, 164, "Play/Pause"),
        (0x0e2, 113, "Mute"),
        (0x0e9, 115, "Volume Up"),
        (0x0ea, 114, "Volume Down"),
    ] {
        assert_eq!(
            keycode_from_consumer(usage),
            Some(keycode),
            "{name} ({usage:#05x})"
        );
    }
}

#[test]
fn unassigned_and_out_of_range_consumer_usages_have_no_keycode() {
    // The consumer page ends at 0xfff; anything past it is not a usage.
    for usage in [0x000, 0x001, 0xfff, 0x1000, u16::MAX] {
        assert_eq!(keycode_from_consumer(usage), None, "{usage:#05x}");
    }
}

// ------------------------------------------------------ keycode → consumer ---

#[test]
fn a_keycode_with_two_consumer_usages_gets_the_lower_one() {
    for (keycode, usage, name) in [
        (128, 0x0b7, "KEY_STOP"),
        (138, 0x095, "KEY_HELP"),
        (144, 0x194, "KEY_FILE"),
    ] {
        assert_eq!(
            consumer_from_keycode(keycode),
            Some(usage),
            "{name} ({keycode})"
        );
    }
}

#[test]
fn keycodes_without_a_consumer_usage_have_none() {
    // KEY_A is keyboard-only.
    for keycode in [0, 30, 0x110, u32::MAX] {
        assert_eq!(consumer_from_keycode(keycode), None, "{keycode:#x}");
    }
}

#[test]
fn a_key_on_both_pages_has_a_usage_on_each() {
    // Mute: keyboard 0x7f, consumer 0xe2. The driver picks which to write.
    assert_eq!(keyboard_from_keycode(113), Some(0x7f));
    assert_eq!(consumer_from_keycode(113), Some(0x0e2));
}

// ------------------------------------------------------- key with modifiers ---

const KEY_A: u32 = 30;
const KEY_C: u32 = 46;
/// Left ctrl, shift, alt, meta, then right: bit order, usages e0 to e7.
const MODIFIER_KEYS: [u32; 8] = [29, 42, 56, 125, 97, 54, 100, 126];

fn chord(modifiers: &[u32], key: u32) -> Vec<MacroEvent> {
    let mut events: Vec<_> = modifiers.iter().map(|&k| MacroEvent::press(k)).collect();
    events.push(MacroEvent::press(key));
    events.push(MacroEvent::release(key));
    events.extend(modifiers.iter().rev().map(|&k| MacroEvent::release(k)));
    events
}

#[test]
fn a_key_with_no_modifiers_is_a_key() {
    assert_eq!(keyboard_action(0x00, 0x04), ButtonAction::Key(KEY_A));
}

#[test]
fn each_modifier_bit_is_its_own_key() {
    for (bit, &modifier) in MODIFIER_KEYS.iter().enumerate() {
        let events = chord(&[modifier], KEY_A);
        assert_eq!(
            keyboard_action(1 << bit, 0x04),
            ButtonAction::Macro(events.clone()),
            "bit {bit}"
        );
        assert_eq!(modified_key(&events), Some((1 << bit, 0x04)), "bit {bit}");
    }
}

#[test]
fn all_eight_modifiers_go_down_in_bit_order_and_up_in_reverse() {
    let events = chord(&MODIFIER_KEYS, KEY_A);
    assert_eq!(
        keyboard_action(0xff, 0x04),
        ButtonAction::Macro(events.clone())
    );
    assert_eq!(modified_key(&events), Some((0xff, 0x04)));
}

#[test]
fn a_usage_with_no_keycode_is_unknown_with_or_without_modifiers() {
    assert_eq!(keyboard_action(0x00, 0x01), ButtonAction::Unknown);
    assert_eq!(keyboard_action(0x02, 0x01), ButtonAction::Unknown);
}

#[test]
fn any_other_macro_is_not_a_modified_key() {
    type E = MacroEvent;
    let (ctrl, alt) = (MODIFIER_KEYS[0], MODIFIER_KEYS[2]);
    let macros = [
        ("nothing", vec![]),
        ("a key alone", chord(&[], KEY_A)),
        ("a modifier alone", vec![E::press(ctrl), E::release(ctrl)]),
        (
            "two keys",
            [chord(&[ctrl], KEY_A), chord(&[ctrl], KEY_C)].concat(),
        ),
        (
            "ctrl never let go",
            vec![E::press(ctrl), E::press(KEY_A), E::release(KEY_A)],
        ),
        ("modifiers out of bit order", chord(&[alt, ctrl], KEY_A)),
        ("a key with no usage", chord(&[ctrl], 0xffff)),
    ];
    for (what, events) in macros {
        assert_eq!(modified_key(&events), None, "{what}");
    }
}
