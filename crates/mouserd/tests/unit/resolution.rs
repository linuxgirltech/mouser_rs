//! Unit tests for `dbus::resolution`, compiled into it via `#[path]`.

use zbus::Str;

use super::*;
use crate::dbus::fixture::{self, invalid_args, not_supported};

fn iface(device: &SharedDevice, index: u32) -> ResolutionIface {
    ResolutionIface {
        device: device.clone(),
        profile: 0,
        index,
    }
}

#[tokio::test]
async fn capabilities_are_the_wire_numbers() {
    let device = fixture::shared();
    assert!(iface(&device, 0).capabilities().await.unwrap().is_empty());
    assert_eq!(iface(&device, 1).capabilities().await.unwrap(), [2]);
    assert_eq!(iface(&device, 2).capabilities().await.unwrap(), [1]);
}

#[tokio::test]
async fn flags_and_list_read_through() {
    let device = fixture::shared();
    let plain = iface(&device, 0);
    assert_eq!(plain.index().await, 0);
    assert!(plain.is_active().await.unwrap());
    assert!(plain.is_default().await.unwrap());
    assert!(!plain.is_disabled().await.unwrap());
    assert_eq!(plain.resolutions().await.unwrap(), [400, 800, 1600]);
}

#[tokio::test]
async fn a_single_dpi_is_a_u() {
    let device = fixture::shared();
    let value = iface(&device, 0).resolution().await.unwrap();
    assert_eq!(u32::try_from(&value).unwrap(), 800);
}

#[tokio::test]
async fn a_per_axis_dpi_is_a_uu() {
    let device = fixture::shared();
    let value = iface(&device, 2).resolution().await.unwrap();
    assert_eq!(<(u32, u32)>::try_from(value).unwrap(), (800, 400));
}

#[tokio::test]
async fn a_u_on_the_list_is_staged() {
    let device = fixture::shared();
    let mut plain = iface(&device, 0);
    plain
        .set_resolution(OwnedVariant::from(1600u32))
        .await
        .unwrap();
    let value = plain.resolution().await.unwrap();
    assert_eq!(u32::try_from(&value).unwrap(), 1600);
    assert!(device.read().await.device().is_dirty());
}

#[tokio::test]
async fn a_uu_is_staged_on_a_per_axis_resolution() {
    let device = fixture::shared();
    let mut per_axis = iface(&device, 2);
    let pair = OwnedVariant::try_from(Variant::from((400u32, 800u32))).unwrap();
    per_axis.set_resolution(pair).await.unwrap();
    let value = per_axis.resolution().await.unwrap();
    assert_eq!(<(u32, u32)>::try_from(value).unwrap(), (400, 800));
}

#[tokio::test]
async fn a_dpi_off_the_list_is_invalid() {
    let device = fixture::shared();
    let result = iface(&device, 0)
        .set_resolution(OwnedVariant::from(1200u32))
        .await;
    assert!(invalid_args(result));
    assert!(!device.read().await.device().is_dirty());
}

#[tokio::test]
async fn the_shape_cannot_change() {
    let device = fixture::shared();
    let pair = OwnedVariant::try_from(Variant::from((800u32, 800u32))).unwrap();
    assert!(invalid_args(iface(&device, 0).set_resolution(pair).await));
    let single = OwnedVariant::from(800u32);
    assert!(invalid_args(iface(&device, 2).set_resolution(single).await));
}

#[tokio::test]
async fn neither_shape_is_invalid() {
    let device = fixture::shared();
    let text = OwnedVariant::from(Str::from("800"));
    assert!(invalid_args(iface(&device, 0).set_resolution(text).await));
}

#[tokio::test]
async fn disabling_needs_the_capability() {
    let device = fixture::shared();
    assert!(not_supported(iface(&device, 2).set_is_disabled(true).await));
}

#[tokio::test]
async fn a_resolution_that_can_be_disabled_is() {
    let device = fixture::shared();
    let mut can_disable = iface(&device, 1);
    can_disable.set_is_disabled(true).await.unwrap();
    assert!(can_disable.is_disabled().await.unwrap());
}

#[tokio::test]
async fn the_active_resolution_cannot_be_disabled() {
    let device = fixture::shared();
    iface(&device, 1).set_active().await.unwrap();
    assert!(invalid_args(iface(&device, 1).set_is_disabled(true).await));
}

#[tokio::test]
async fn set_active_and_set_default_move_their_flags() {
    let device = fixture::shared();
    iface(&device, 1).set_active().await.unwrap();
    assert!(!iface(&device, 0).is_active().await.unwrap());
    assert!(iface(&device, 1).is_active().await.unwrap());
    assert!(
        iface(&device, 0).is_default().await.unwrap(),
        "default stays"
    );

    iface(&device, 2).set_default().await.unwrap();
    assert!(!iface(&device, 0).is_default().await.unwrap());
    assert!(iface(&device, 2).is_default().await.unwrap());
}

#[tokio::test]
async fn a_resolution_that_has_gone_is_an_error() {
    let device = fixture::shared();
    assert!(invalid_args(iface(&device, 9).is_active().await));
    assert!(invalid_args(iface(&device, 9).set_active().await));
}
