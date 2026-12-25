//! HID usage to evdev keycode tables, for the Keyboard (`0x07`) and Consumer
//! (`0x0c`) pages. Usage `0x04` is "A"; keycode 30 is `KEY_A`.
//!
//! Ported from libratbag's `src/libratbag-hidraw.c` (MIT, © 2015 Red Hat, Inc.).
//! The numbers came from compiling those tables against `<linux/input.h>`, not
//! from copying by hand. Usages with no keycode are left out.
//!
//! A few keycodes have two usages (`KEY_BACKSLASH`, `KEY_SYSRQ`, `KEY_KPEQUAL`,
//! `KEY_STOP`, `KEY_HELP`, `KEY_FILE`). Reverse lookups return the lowest, like
//! libratbag, which works because the tables are sorted by usage.

use crate::ButtonAction;
use crate::MacroEvent;

pub const MODIFIER_USAGE_BASE: u8 = 0xe0;


/// Keyboard/Keypad page (`0x07`): `(usage, keycode)`, ascending by usage.
pub const KEYBOARD: [(u8, u32); 138] = [
    (0x04, 30),  // A -> KEY_A
    (0x05, 48),  // B -> KEY_B
    (0x06, 46),  // C -> KEY_C
    (0x07, 32),  // D -> KEY_D
    (0x08, 18),  // E -> KEY_E
    (0x09, 33),  // F -> KEY_F
    (0x0a, 34),  // G -> KEY_G
    (0x0b, 35),  // H -> KEY_H
    (0x0c, 23),  // I -> KEY_I
    (0x0d, 36),  // J -> KEY_J
    (0x0e, 37),  // K -> KEY_K
    (0x0f, 38),  // L -> KEY_L
    (0x10, 50),  // M -> KEY_M
    (0x11, 49),  // N -> KEY_N
    (0x12, 24),  // O -> KEY_O
    (0x13, 25),  // P -> KEY_P
    (0x14, 16),  // Q -> KEY_Q
    (0x15, 19),  // R -> KEY_R
    (0x16, 31),  // S -> KEY_S
    (0x17, 20),  // T -> KEY_T
    (0x18, 22),  // U -> KEY_U
    (0x19, 47),  // V -> KEY_V
    (0x1a, 17),  // W -> KEY_W
    (0x1b, 45),  // X -> KEY_X
    (0x1c, 21),  // Y -> KEY_Y
    (0x1d, 44),  // Z -> KEY_Z
    (0x1e, 2),   // 1 -> KEY_1
    (0x1f, 3),   // 2 -> KEY_2
    (0x20, 4),   // 3 -> KEY_3
    (0x21, 5),   // 4 -> KEY_4
    (0x22, 6),   // 5 -> KEY_5
    (0x23, 7),   // 6 -> KEY_6
    (0x24, 8),   // 7 -> KEY_7
    (0x25, 9),   // 8 -> KEY_8
    (0x26, 10),  // 9 -> KEY_9
    (0x27, 11),  // 0 -> KEY_0
    (0x28, 28),  // RETURN_ENTER -> KEY_ENTER
    (0x29, 1),   // ESCAPE -> KEY_ESC
    (0x2a, 14),  // DELETE_BACKSPACE -> KEY_BACKSPACE
    (0x2b, 15),  // TAB -> KEY_TAB
    (0x2c, 57),  // SPACEBAR -> KEY_SPACE
    (0x2d, 12),  // MINUS_AND_UNDERSCORE -> KEY_MINUS
    (0x2e, 13),  // EQUAL_AND_PLUS -> KEY_EQUAL
    (0x2f, 26),  // CLOSE_BRACKET -> KEY_LEFTBRACE
    (0x30, 27),  // OPEN_BRACKET -> KEY_RIGHTBRACE
    (0x31, 43),  // BACK_SLASH_AND_PIPE -> KEY_BACKSLASH
    (0x32, 43),  // NON_US_HASH_AND_TILDE -> KEY_BACKSLASH
    (0x33, 39),  // SEMICOLON_AND_COLON -> KEY_SEMICOLON
    (0x34, 40),  // QUOTE_AND_DOUBLEQUOTE -> KEY_APOSTROPHE
    (0x35, 41),  // GRAVE_ACCENT_AND_TILDE -> KEY_GRAVE
    (0x36, 51),  // COMMA_AND_LESSER_THAN -> KEY_COMMA
    (0x37, 52),  // PERIOD_AND_GREATER_THAN -> KEY_DOT
    (0x38, 53),  // SLASH_AND_QUESTION_MARK -> KEY_SLASH
    (0x39, 58),  // CAPS_LOCK -> KEY_CAPSLOCK
    (0x3a, 59),  // F1 -> KEY_F1
    (0x3b, 60),  // F2 -> KEY_F2
    (0x3c, 61),  // F3 -> KEY_F3
    (0x3d, 62),  // F4 -> KEY_F4
    (0x3e, 63),  // F5 -> KEY_F5
    (0x3f, 64),  // F6 -> KEY_F6
    (0x40, 65),  // F7 -> KEY_F7
    (0x41, 66),  // F8 -> KEY_F8
    (0x42, 67),  // F9 -> KEY_F9
    (0x43, 68),  // F10 -> KEY_F10
    (0x44, 87),  // F11 -> KEY_F11
    (0x45, 88),  // F12 -> KEY_F12
    (0x46, 99),  // PRINTSCREEN -> KEY_SYSRQ
    (0x47, 70),  // SCROLL_LOCK -> KEY_SCROLLLOCK
    (0x48, 119), // PAUSE -> KEY_PAUSE
    (0x49, 110), // INSERT -> KEY_INSERT
    (0x4a, 102), // HOME -> KEY_HOME
    (0x4b, 104), // PAGEUP -> KEY_PAGEUP
    (0x4c, 111), // DELETE_FORWARD -> KEY_DELETE
    (0x4d, 107), // END -> KEY_END
    (0x4e, 109), // PAGEDOWN -> KEY_PAGEDOWN
    (0x4f, 106), // RIGHTARROW -> KEY_RIGHT
    (0x50, 105), // LEFTARROW -> KEY_LEFT
    (0x51, 108), // DOWNARROW -> KEY_DOWN
    (0x52, 103), // UPARROW -> KEY_UP
    (0x53, 69),  // KEYPAD_NUM_LOCK_AND_CLEAR -> KEY_NUMLOCK
    (0x54, 98),  // KEYPAD_SLASH -> KEY_KPSLASH
    (0x55, 55),  // KEYPAD_ASTERISK -> KEY_KPASTERISK
    (0x56, 74),  // KEYPAD_MINUS -> KEY_KPMINUS
    (0x57, 78),  // KEYPAD_PLUS -> KEY_KPPLUS
    (0x58, 96),  // KEYPAD_ENTER -> KEY_KPENTER
    (0x59, 79),  // KEYPAD_1_AND_END -> KEY_KP1
    (0x5a, 80),  // KEYPAD_2_AND_DOWN_ARROW -> KEY_KP2
    (0x5b, 81),  // KEYPAD_3_AND_PAGEDN -> KEY_KP3
    (0x5c, 75),  // KEYPAD_4_AND_LEFT_ARROW -> KEY_KP4
    (0x5d, 76),  // KEYPAD_5 -> KEY_KP5
    (0x5e, 77),  // KEYPAD_6_AND_RIGHT_ARROW -> KEY_KP6
    (0x5f, 71),  // KEYPAD_7_AND_HOME -> KEY_KP7
    (0x60, 72),  // KEYPAD_8_AND_UP_ARROW -> KEY_KP8
    (0x61, 73),  // KEYPAD_9_AND_PAGEUP -> KEY_KP9
    (0x62, 82),  // KEYPAD_0_AND_INSERT -> KEY_KP0
    (0x63, 83),  // KEYPAD_PERIOD_AND_DELETE -> KEY_KPDOT
    (0x64, 86),  // NON_US_BACKSLASH_AND_PIPE -> KEY_102ND
    (0x65, 127), // APPLICATION -> KEY_COMPOSE
    (0x66, 116), // POWER -> KEY_POWER
    (0x67, 117), // KEYPAD_EQUAL -> KEY_KPEQUAL
    (0x68, 183), // F13 -> KEY_F13
    (0x69, 184), // F14 -> KEY_F14
    (0x6a, 185), // F15 -> KEY_F15
    (0x6b, 186), // F16 -> KEY_F16
    (0x6c, 187), // F17 -> KEY_F17
    (0x6d, 188), // F18 -> KEY_F18
    (0x6e, 189), // F19 -> KEY_F19
    (0x6f, 190), // F20 -> KEY_F20
    (0x70, 191), // F21 -> KEY_F21
    (0x71, 192), // F22 -> KEY_F22
    (0x72, 193), // F23 -> KEY_F23
    (0x73, 194), // F24 -> KEY_F24
    (0x75, 138), // HELP -> KEY_HELP
    (0x76, 139), // MENU -> KEY_MENU
    (0x77, 353), // SELECT -> KEY_SELECT
    (0x78, 128), // STOP -> KEY_STOP
    (0x79, 129), // AGAIN -> KEY_AGAIN
    (0x7a, 131), // UNDO -> KEY_UNDO
    (0x7b, 137), // CUT -> KEY_CUT
    (0x7c, 133), // COPY -> KEY_COPY
    (0x7d, 135), // PASTE -> KEY_PASTE
    (0x7e, 136), // FIND -> KEY_FIND
    (0x7f, 113), // MUTE -> KEY_MUTE
    (0x80, 115), // VOLUME_UP -> KEY_VOLUMEUP
    (0x81, 114), // VOLUME_DOWN -> KEY_VOLUMEDOWN
    (0x85, 121), // KEYPAD_COMMA -> KEY_KPCOMMA
    (0x86, 117), // KEYPAD_EQUAL_SIGN -> KEY_KPEQUAL
    (0x9a, 99),  // SYSREQ_ATTENTION -> KEY_SYSRQ
    (0x9b, 223), // CANCEL -> KEY_CANCEL
    (0x9c, 355), // CLEAR -> KEY_CLEAR
    (0xe0, 29),  // LEFTCONTROL -> KEY_LEFTCTRL
    (0xe1, 42),  // LEFTSHIFT -> KEY_LEFTSHIFT
    (0xe2, 56),  // LEFTALT -> KEY_LEFTALT
    (0xe3, 125), // LEFT_GUI -> KEY_LEFTMETA
    (0xe4, 97),  // RIGHTCONTROL -> KEY_RIGHTCTRL
    (0xe5, 54),  // RIGHTSHIFT -> KEY_RIGHTSHIFT
    (0xe6, 100), // RIGHTALT -> KEY_RIGHTALT
    (0xe7, 126), // RIGHT_GUI -> KEY_RIGHTMETA
];

/// Consumer page (`0x0c`): `(usage, keycode)`, ascending by usage.
pub const CONSUMER: [(u16, u32); 80] = [
    (0x030, 116), // POWER -> KEY_POWER
    (0x032, 142), // SLEEP -> KEY_SLEEP
    (0x040, 139), // MENU -> KEY_MENU
    (0x095, 138), // HELP -> KEY_HELP
    (0x0b0, 207), // PLAY -> KEY_PLAY
    (0x0b1, 119), // PAUSE -> KEY_PAUSE
    (0x0b2, 167), // RECORD -> KEY_RECORD
    (0x0b3, 208), // FAST_FORWARD -> KEY_FASTFORWARD
    (0x0b4, 168), // REWIND -> KEY_REWIND
    (0x0b5, 163), // SCAN_NEXT_TRACK -> KEY_NEXTSONG
    (0x0b6, 165), // SCAN_PREVIOUS_TRACK -> KEY_PREVIOUSSONG
    (0x0b7, 128), // STOP -> KEY_STOP
    (0x0b8, 161), // EJECT -> KEY_EJECTCD
    (0x0cd, 164), // PLAY_PAUSE -> KEY_PLAYPAUSE
    (0x0cf, 582), // VOICE_COMMAND -> KEY_VOICECOMMAND
    (0x0e2, 113), // MUTE -> KEY_MUTE
    (0x0e5, 209), // BASS_BOOST -> KEY_BASSBOOST
    (0x0e9, 115), // VOLUME_UP -> KEY_VOLUMEUP
    (0x0ea, 114), // VOLUME_DOWN -> KEY_VOLUMEDOWN
    (0x0f5, 409), // SLOW -> KEY_SLOW
    (0x183, 171), // AL_CONSUMER_CONTROL_CONFIG -> KEY_CONFIG
    (0x184, 421), // AL_WORD_PROCESSOR -> KEY_WORDPROCESSOR
    (0x185, 422), // AL_TEXT_EDITOR -> KEY_EDITOR
    (0x186, 423), // AL_SPREADSHEET -> KEY_SPREADSHEET
    (0x187, 424), // AL_GRAPHICS_EDITOR -> KEY_GRAPHICSEDITOR
    (0x188, 425), // AL_PRESENTATION_APP -> KEY_PRESENTATION
    (0x189, 426), // AL_DATABASE_APP -> KEY_DATABASE
    (0x18a, 215), // AL_EMAIL_READER -> KEY_EMAIL
    (0x18b, 427), // AL_NEWSREADER -> KEY_NEWS
    (0x18c, 428), // AL_VOICEMAIL -> KEY_VOICEMAIL
    (0x18d, 429), // AL_CONTACTS_ADDRESS_BOOK -> KEY_ADDRESSBOOK
    (0x191, 219), // AL_CHECKBOOK_FINANCE -> KEY_FINANCE
    (0x192, 140), // AL_CALCULATOR -> KEY_CALC
    (0x194, 144), // AL_LOCAL_MACHINE_BROWSER -> KEY_FILE
    (0x196, 150), // AL_INTERNET_BROWSER -> KEY_WWW
    (0x19a, 169), // AL_TELEPHONY_DIALER -> KEY_PHONE
    (0x19e, 152), // AL_TERMINAL_LOCK_SCREENSAVER -> KEY_COFFEE
    (0x1a6, 138), // AL_INTEGRATED_HELP_CENTER -> KEY_HELP
    (0x1b1, 581), // AL_SCREEN_SAVER -> KEY_SCREENSAVER
    (0x1b4, 144), // AL_FILE_BROWSER -> KEY_FILE
    (0x1b6, 442), // AL_IMAGE_BROWSER -> KEY_IMAGES
    (0x1b7, 392), // AL_AUDIO_BROWSER -> KEY_AUDIO
    (0x1b8, 393), // AL_MOVIE_BROWSER -> KEY_VIDEO
    (0x1bc, 430), // AL_INSTANT_MESSAGING -> KEY_MESSENGER
    (0x1bd, 358), // AL_OEMFEATURES_TIPS_TUTO_BROWSER -> KEY_INFO
    (0x201, 181), // AC_NEW -> KEY_NEW
    (0x202, 134), // AC_OPEN -> KEY_OPEN
    (0x203, 206), // AC_CLOSE -> KEY_CLOSE
    (0x204, 174), // AC_EXIT -> KEY_EXIT
    (0x207, 234), // AC_SAVE -> KEY_SAVE
    (0x208, 210), // AC_PRINT -> KEY_PRINT
    (0x209, 130), // AC_PROPERTIES -> KEY_PROPS
    (0x21a, 131), // AC_UNDO -> KEY_UNDO
    (0x21b, 133), // AC_COPY -> KEY_COPY
    (0x21c, 137), // AC_CUT -> KEY_CUT
    (0x21d, 135), // AC_PASTE -> KEY_PASTE
    (0x21e, 353), // AC_SELECT_ALL -> KEY_SELECT
    (0x21f, 136), // AC_FIND -> KEY_FIND
    (0x221, 217), // AC_SEARCH -> KEY_SEARCH
    (0x222, 354), // AC_GO_TO -> KEY_GOTO
    (0x223, 172), // AC_HOME -> KEY_HOMEPAGE
    (0x224, 158), // AC_BACK -> KEY_BACK
    (0x225, 159), // AC_FORWARD -> KEY_FORWARD
    (0x226, 128), // AC_STOP -> KEY_STOP
    (0x227, 173), // AC_REFRESH -> KEY_REFRESH
    (0x228, 412), // AC_PREVIOUS_LINK -> KEY_PREVIOUS
    (0x229, 407), // AC_NEXT_LINK -> KEY_NEXT
    (0x22a, 156), // AC_BOOKMARKS -> KEY_BOOKMARKS
    (0x22d, 418), // AC_ZOOM_IN -> KEY_ZOOMIN
    (0x22e, 419), // AC_ZOOM_OUT -> KEY_ZOOMOUT
    (0x22f, 420), // AC_ZOOM -> KEY_ZOOMRESET
    (0x233, 177), // AC_SCROLL_UP -> KEY_SCROLLUP
    (0x234, 178), // AC_SCROLL_DOWN -> KEY_SCROLLDOWN
    (0x23d, 176), // AC_EDIT -> KEY_EDIT
    (0x25f, 223), // AC_CANCEL -> KEY_CANCEL
    (0x26a, 111), // AC_DELETE -> KEY_DELETE
    (0x279, 182), // AC_REDO_REPEAT -> KEY_REDO
    (0x289, 232), // AC_REPLY -> KEY_REPLY
    (0x28b, 233), // AC_FORWARD_MSG -> KEY_FORWARDMAIL
    (0x28c, 231), // AC_SEND -> KEY_SEND
];

/// `None` for reserved or unassigned usages. libratbag uses 0, which is also `KEY_RESERVED`.
pub fn keycode_from_keyboard(usage: u8) -> Option<u32> {
    KEYBOARD
        .binary_search_by_key(&usage, |&(entry_usage, _)| entry_usage)
        .ok()
        .map(|i| KEYBOARD[i].1)
}

/// Lowest usage wins when two map to the same keycode.
pub fn keyboard_from_keycode(keycode: u32) -> Option<u8> {
    KEYBOARD
        .iter()
        .find_map(|&(usage, kc)| (kc == keycode).then_some(usage))
}

/// The evdev keycode for a Consumer-page usage, or `None`.
pub fn keycode_from_consumer(usage: u16) -> Option<u32> {
    CONSUMER
        .binary_search_by_key(&usage, |&(entry_usage, _)| entry_usage)
        .ok()
        .map(|i| CONSUMER[i].1)
}

/// Lowest usage wins when two map to the same keycode.
pub fn consumer_from_keycode(keycode: u32) -> Option<u16> {
    CONSUMER
        .iter()
        .find_map(|&(usage, kc)| (kc == keycode).then_some(usage))
}

pub fn keyboard_action(modifiers: u8, usage: u8) -> ButtonAction {
    let Some(key) = keycode_from_keyboard(usage) else {
        return ButtonAction::Unknown;
    };
    if modifiers == 0 {
        return ButtonAction::Key(key);
    }
    let held: Vec<u32> = (0..8u8)
        .filter(|bit| modifiers & (1 << bit) != 0)
        .filter_map(|bit| keycode_from_keyboard(MODIFIER_USAGE_BASE + bit))
        .collect();
    let mut events: Vec<MacroEvent> = held.iter().map(|&k| MacroEvent::press(k)).collect();
    events.push(MacroEvent::press(key));
    events.push(MacroEvent::release(key));
    events.extend(held.iter().rev().map(|&k| MacroEvent::release(k)));
    ButtonAction::Macro(events)
}

pub fn modified_key(events: &[MacroEvent]) -> Option<(u8, u8)> {
    let mut modifiers = 0u8;
    let mut key = None;
    for event in events.iter().take_while(|event| event.pressed) {
        let usage = keyboard_from_keycode(event.keycode)?;
        match usage.checked_sub(MODIFIER_USAGE_BASE) {
            Some(bit @ 0..8) => modifiers |= 1 << bit,
            _ => {
                key = Some(usage);
                break;
            }
        }
    }
    let usage = key?;
    match keyboard_action(modifiers, usage) {
        ButtonAction::Macro(built) if built == events => Some((modifiers, usage)),
        _ => None,
    }
}

/// Unit tests live in `tests/unit/`.
#[cfg(test)]
#[path = "../tests/unit/hid_usage.rs"]
mod tests;
