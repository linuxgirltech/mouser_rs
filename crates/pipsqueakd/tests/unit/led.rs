//! Unit tests for `dbus::led`, compiled into it via `#[path]`.

use super::*;
use crate::dbus::fixture::{self, invalid_args};

fn iface(device: &SharedDevice, index: u32) -> LedIface {
    LedIface {
        device: device.clone(),
        profile: 0,
        index,
    }
}

#[tokio::test]
async fn getters_read_the_led_as_wire_values() {
    let device = fixture::shared();
    let rgb = iface(&device, 0);
    assert_eq!(rgb.index().await, 0);
    assert_eq!(rgb.mode().await.unwrap(), 1, "On");
    assert_eq!(rgb.modes().await.unwrap(), [0, 1, 3]);
    assert_eq!(rgb.color().await.unwrap(), (255, 0, 128));
    assert_eq!(rgb.color_depth().await.unwrap(), 1, "8 bits a channel");
    assert_eq!(rgb.effect_duration().await.unwrap(), 1000);
    assert_eq!(rgb.brightness().await.unwrap(), 200);
    assert_eq!(iface(&device, 1).color_depth().await.unwrap(), 2, "1 bit");
}

#[tokio::test]
async fn a_mode_the_led_has_is_staged() {
    let device = fixture::shared();
    let mut rgb = iface(&device, 0);
    rgb.set_mode(3).await.unwrap();
    assert_eq!(rgb.mode().await.unwrap(), 3);
    assert!(device.read().await.device().is_dirty());
}

#[tokio::test]
async fn a_mode_the_led_lacks_is_invalid() {
    let device = fixture::shared();
    assert!(invalid_args(iface(&device, 0).set_mode(2).await), "cycle");
}

#[tokio::test]
async fn a_mode_no_led_has_is_invalid() {
    let device = fixture::shared();
    assert!(invalid_args(iface(&device, 0).set_mode(9).await));
}

#[tokio::test]
async fn a_colour_within_the_depth_is_staged() {
    let device = fixture::shared();
    let mut one_bit = iface(&device, 1);
    one_bit.set_color((1, 0, 1)).await.unwrap();
    assert_eq!(one_bit.color().await.unwrap(), (1, 0, 1));
}

#[tokio::test]
async fn a_channel_past_the_depth_is_invalid() {
    let device = fixture::shared();
    assert!(invalid_args(iface(&device, 0).set_color((256, 0, 0)).await));
    assert!(invalid_args(iface(&device, 1).set_color((2, 0, 0)).await));
    assert_eq!(iface(&device, 0).color().await.unwrap(), (255, 0, 128));
}

#[tokio::test]
async fn effect_duration_stops_at_ten_seconds() {
    let device = fixture::shared();
    let mut rgb = iface(&device, 0);
    rgb.set_effect_duration(10_000).await.unwrap();
    assert!(invalid_args(rgb.set_effect_duration(10_001).await));
    assert_eq!(rgb.effect_duration().await.unwrap(), 10_000);
}

#[tokio::test]
async fn brightness_stops_at_255() {
    let device = fixture::shared();
    let mut rgb = iface(&device, 0);
    rgb.set_brightness(0).await.unwrap();
    assert!(invalid_args(rgb.set_brightness(256).await));
    assert_eq!(rgb.brightness().await.unwrap(), 0);
}

#[tokio::test]
async fn an_led_that_has_gone_is_an_error() {
    let device = fixture::shared();
    assert!(invalid_args(iface(&device, 9).mode().await));
    assert!(invalid_args(iface(&device, 9).set_brightness(1).await));
}
