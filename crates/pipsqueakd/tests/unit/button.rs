//! Unit tests for `dbus::button`, compiled into it via `#[path]`.

use libpipsqueak::{ButtonAction, MacroEvent, SpecialAction};
use zbus::{Str, Variant};

use super::*;
use crate::dbus::fixture::{self, invalid_args};

const KEY_A: u32 = 30;
const KEY_LEFTSHIFT: u32 = 42;

fn iface(device: &SharedDevice, index: u32) -> ButtonIface {
    ButtonIface {
        device: device.clone(),
        profile: 0,
        index,
    }
}

async fn stage(device: &SharedDevice, index: u32, action: ButtonAction) {
    device
        .write()
        .await
        .device_mut()
        .profile_mut(0)
        .unwrap()
        .button_mut(index)
        .unwrap()
        .action = action;
}

async fn staged(device: &SharedDevice, index: u32) -> ButtonAction {
    let device = device.read().await;
    device
        .device()
        .profile(0)
        .unwrap()
        .button(index)
        .unwrap()
        .action
        .clone()
}

fn u(n: u32) -> OwnedVariant {
    OwnedVariant::from(n)
}

fn events(list: &[(u32, u32)]) -> OwnedVariant {
    OwnedVariant::try_from(Variant::from(list.to_vec())).unwrap()
}

/// The mapping as `(type, u)`; panics if the variant isn't a `u`.
async fn mapping_u(button: &ButtonIface) -> (u32, u32) {
    let (kind, value) = button.mapping().await.unwrap();
    (kind, u32::try_from(&value).unwrap())
}

// --- getters ---

#[tokio::test]
async fn index_is_the_buttons_own() {
    let device = fixture::shared();
    assert_eq!(iface(&device, 1).index().await, 1);
}

#[tokio::test]
async fn action_types_are_the_buttons_list() {
    let device = fixture::shared();
    assert_eq!(
        iface(&device, 0).action_types().await.unwrap(),
        [0, 1, 2, 3, 4]
    );
    assert_eq!(iface(&device, 1).action_types().await.unwrap(), [1]);
}

#[tokio::test]
async fn a_button_mapping_is_type_1_with_the_number() {
    let device = fixture::shared();
    assert_eq!(mapping_u(&iface(&device, 0)).await, (1, 1));
}

#[tokio::test]
async fn none_is_type_0_with_a_zero() {
    let device = fixture::shared();
    stage(&device, 0, ButtonAction::None).await;
    assert_eq!(mapping_u(&iface(&device, 0)).await, (0, 0));
}

#[tokio::test]
async fn a_special_is_type_2_with_its_wire_value() {
    let device = fixture::shared();
    stage(&device, 0, ButtonAction::Special(SpecialAction::WheelUp)).await;
    assert_eq!(mapping_u(&iface(&device, 0)).await, (2, 0x4000_0004));
}

#[tokio::test]
async fn a_key_is_type_3_with_the_keycode() {
    let device = fixture::shared();
    stage(&device, 0, ButtonAction::Key(KEY_A)).await;
    assert_eq!(mapping_u(&iface(&device, 0)).await, (3, KEY_A));
}

#[tokio::test]
async fn a_macro_is_type_4_with_press_release_pairs() {
    let device = fixture::shared();
    let shift_a = vec![
        MacroEvent::press(KEY_LEFTSHIFT),
        MacroEvent::press(KEY_A),
        MacroEvent::release(KEY_A),
        MacroEvent::release(KEY_LEFTSHIFT),
    ];
    stage(&device, 0, ButtonAction::Macro(shift_a)).await;

    let (kind, value) = iface(&device, 0).mapping().await.unwrap();
    assert_eq!(kind, 4);
    assert_eq!(
        <Vec<(u32, u32)>>::try_from(value).unwrap(),
        [
            (1, KEY_LEFTSHIFT),
            (1, KEY_A),
            (0, KEY_A),
            (0, KEY_LEFTSHIFT)
        ]
    );
}

#[tokio::test]
async fn unknown_is_type_1000_with_a_zero() {
    let device = fixture::shared();
    stage(&device, 0, ButtonAction::Unknown).await;
    assert_eq!(mapping_u(&iface(&device, 0)).await, (1000, 0));
}

#[tokio::test]
async fn a_button_that_has_gone_is_an_error() {
    let device = fixture::shared();
    let gone = iface(&device, 9);
    assert!(invalid_args(gone.mapping().await));
    assert!(invalid_args(gone.action_types().await));
}

// --- set_mapping: accepted ---

#[tokio::test]
async fn a_button_number_is_staged() {
    let device = fixture::shared();
    let mut button = iface(&device, 0);
    button.set_mapping((1, u(3))).await.unwrap();
    assert_eq!(staged(&device, 0).await, ButtonAction::Button(3));
    assert_eq!(mapping_u(&button).await, (1, 3));
}

#[tokio::test]
async fn a_special_value_is_staged() {
    let device = fixture::shared();
    iface(&device, 0)
        .set_mapping((2, u(0x4000_0009)))
        .await
        .unwrap();
    assert_eq!(
        staged(&device, 0).await,
        ButtonAction::Special(SpecialAction::ResolutionUp)
    );
}

#[tokio::test]
async fn a_key_is_staged() {
    let device = fixture::shared();
    iface(&device, 0).set_mapping((3, u(KEY_A))).await.unwrap();
    assert_eq!(staged(&device, 0).await, ButtonAction::Key(KEY_A));
}

#[tokio::test]
async fn none_is_staged() {
    let device = fixture::shared();
    iface(&device, 0).set_mapping((0, u(0))).await.unwrap();
    assert_eq!(staged(&device, 0).await, ButtonAction::None);
}

#[tokio::test]
async fn a_macro_is_staged_in_order() {
    let device = fixture::shared();
    iface(&device, 0)
        .set_mapping((4, events(&[(1, KEY_A), (0, KEY_A)])))
        .await
        .unwrap();
    assert_eq!(
        staged(&device, 0).await,
        ButtonAction::Macro(vec![MacroEvent::press(KEY_A), MacroEvent::release(KEY_A)])
    );
}

#[tokio::test]
async fn a_staged_mapping_marks_the_button_dirty() {
    let device = fixture::shared();
    iface(&device, 0).set_mapping((3, u(KEY_A))).await.unwrap();
    let device = device.read().await;
    assert!(
        device
            .device()
            .profile(0)
            .unwrap()
            .button(0)
            .unwrap()
            .is_dirty
    );
}

// --- set_mapping: refused, and nothing staged ---

/// Every refusal below leaves button 0 as the fixture has it.
async fn unchanged(device: &SharedDevice) -> bool {
    staged(device, 0).await == ButtonAction::Button(1)
}

#[tokio::test]
async fn writing_unknown_is_invalid() {
    let device = fixture::shared();
    assert!(invalid_args(
        iface(&device, 0).set_mapping((1000, u(0))).await
    ));
    assert!(unchanged(&device).await);
}

#[tokio::test]
async fn a_type_number_nobody_knows_is_invalid_and_named() {
    let device = fixture::shared();
    match iface(&device, 0).set_mapping((77, u(0))).await {
        Err(fdo::Error::InvalidArgs(message)) => {
            assert!(message.contains("77"), "message was {message:?}")
        }
        other => panic!("expected InvalidArgs, got {other:?}"),
    }
    assert!(unchanged(&device).await);
}

#[tokio::test]
async fn a_special_value_nobody_knows_is_invalid() {
    let device = fixture::shared();
    let mut button = iface(&device, 0);
    assert!(invalid_args(button.set_mapping((2, u(0x4000_00ff))).await));
    assert!(invalid_args(button.set_mapping((2, u(5))).await));
    assert!(unchanged(&device).await);
}

#[tokio::test]
async fn a_variant_of_the_wrong_shape_is_invalid() {
    let device = fixture::shared();
    let mut button = iface(&device, 0);
    let text = OwnedVariant::from(Str::from("3"));
    assert!(invalid_args(button.set_mapping((1, events(&[]))).await));
    assert!(invalid_args(button.set_mapping((2, text)).await));
    assert!(invalid_args(
        button.set_mapping((3, events(&[(1, 30)]))).await
    ));
    assert!(invalid_args(button.set_mapping((4, u(KEY_A))).await));
    assert!(invalid_args(button.set_mapping((0, events(&[]))).await));
    assert!(unchanged(&device).await);
}

#[tokio::test]
async fn a_macro_event_that_is_neither_press_nor_release_is_invalid() {
    let device = fixture::shared();
    let bad = events(&[(1, KEY_A), (2, KEY_A)]);
    assert!(invalid_args(iface(&device, 0).set_mapping((4, bad)).await));
    assert!(unchanged(&device).await);
}

#[tokio::test]
async fn a_type_the_button_does_not_take_is_invalid() {
    let device = fixture::shared();
    assert!(invalid_args(
        iface(&device, 1).set_mapping((3, u(KEY_A))).await
    ));
    assert_eq!(staged(&device, 1).await, ButtonAction::Button(2));
}

#[tokio::test]
async fn a_macro_past_the_limit_is_invalid() {
    let device = fixture::shared();
    let five = events(&[(1, 30), (0, 30), (1, 48), (0, 48), (1, 46)]);
    assert!(invalid_args(iface(&device, 0).set_mapping((4, five)).await));
    assert!(unchanged(&device).await);
}

#[tokio::test]
async fn setting_a_button_that_has_gone_is_invalid() {
    let device = fixture::shared();
    assert!(invalid_args(iface(&device, 9).set_mapping((1, u(3))).await));
}
