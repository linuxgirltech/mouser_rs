//! Unit tests for `dbus::profile`, compiled into it via `#[path]`.

use super::*;
use crate::dbus::fixture::{self, invalid_args, not_supported};

fn iface(device: &SharedDevice, index: u32) -> ProfileIface {
    ProfileIface {
        device: device.clone(),
        index,
        resolution_paths: vec![OwnedObjectPath::try_from("/test/r0").unwrap()],
        button_paths: Vec::new(),
        led_paths: vec![OwnedObjectPath::try_from("/test/l0").unwrap()],
    }
}

async fn staged(device: &SharedDevice, index: u32) -> libpipsqueak::Profile {
    device.read().await.device().profiles[index as usize].clone()
}

#[tokio::test]
async fn getters_read_the_profile() {
    let device = fixture::shared();
    let first = iface(&device, 0);
    assert_eq!(first.index().await, 0);
    assert_eq!(first.name().await.unwrap(), "");
    assert!(!first.disabled().await.unwrap());
    assert!(first.is_active().await.unwrap());
    assert!(!first.is_dirty().await.unwrap());
    assert_eq!(first.angle_snapping().await.unwrap(), -1);
    assert_eq!(first.report_rate().await.unwrap(), 1000);
    assert_eq!(first.report_rates().await.unwrap(), [500, 1000]);
    assert!(first.debounces().await.unwrap().is_empty());
    assert_eq!(iface(&device, 1).name().await.unwrap(), "Work");
}

#[tokio::test]
async fn child_paths_are_the_ones_it_was_given() {
    let device = fixture::shared();
    let first = iface(&device, 0);
    assert_eq!(first.resolutions().await[0].to_string(), "/test/r0");
    assert!(first.buttons().await.is_empty());
    assert_eq!(first.leds().await[0].to_string(), "/test/l0");
}

#[tokio::test]
async fn a_profile_that_has_gone_is_an_error_not_a_panic() {
    // A reload can rebuild the profiles smaller than the tree exported.
    let device = fixture::shared();
    assert!(invalid_args(iface(&device, 9).report_rate().await));
    assert!(invalid_args(iface(&device, 9).set_report_rate(500).await));
}

#[tokio::test]
async fn an_unnamed_profile_refuses_a_name() {
    let device = fixture::shared();
    let result = iface(&device, 0).set_name("x".to_owned()).await;
    assert!(
        matches!(result, Err(fdo::Error::PropertyReadOnly(_))),
        "{result:?}"
    );
    assert!(!staged(&device, 0).await.is_dirty);
}

#[tokio::test]
async fn a_named_profile_takes_a_new_name_and_is_dirty() {
    let device = fixture::shared();
    let mut second = iface(&device, 1);
    second.set_name("Games".to_owned()).await.unwrap();
    assert_eq!(second.name().await.unwrap(), "Games");
    assert!(second.is_dirty().await.unwrap());
}

#[tokio::test]
async fn an_inactive_profile_can_be_disabled() {
    let device = fixture::shared();
    let mut second = iface(&device, 1);
    second.set_disabled(true).await.unwrap();
    assert!(second.disabled().await.unwrap());
    assert!(second.is_dirty().await.unwrap());
}

#[tokio::test]
async fn the_active_profile_cannot_be_disabled() {
    let device = fixture::shared();
    assert!(invalid_args(iface(&device, 0).set_disabled(true).await));
    assert!(!staged(&device, 0).await.disabled);
}

#[tokio::test]
async fn a_report_rate_on_the_list_is_staged() {
    let device = fixture::shared();
    let mut first = iface(&device, 0);
    first.set_report_rate(500).await.unwrap();
    assert_eq!(first.report_rate().await.unwrap(), 500);
    assert!(first.is_dirty().await.unwrap());
}

#[tokio::test]
async fn a_report_rate_off_the_list_is_invalid_and_changes_nothing() {
    let device = fixture::shared();
    let mut first = iface(&device, 0);
    assert!(invalid_args(first.set_report_rate(250).await));
    assert_eq!(first.report_rate().await.unwrap(), 1000);
    assert!(!first.is_dirty().await.unwrap());
}

#[tokio::test]
async fn debounce_with_no_list_is_not_supported() {
    let device = fixture::shared();
    assert!(not_supported(iface(&device, 0).set_debounce(4).await));
}

#[tokio::test]
async fn angle_snapping_at_minus_one_is_not_supported() {
    let device = fixture::shared();
    assert!(not_supported(iface(&device, 0).set_angle_snapping(1).await));
}

#[tokio::test]
async fn angle_snapping_takes_zero_or_one_only() {
    let device = fixture::shared();
    let mut second = iface(&device, 1);
    second.set_angle_snapping(1).await.unwrap();
    assert_eq!(second.angle_snapping().await.unwrap(), 1);
    assert!(invalid_args(second.set_angle_snapping(2).await));
    assert!(invalid_args(second.set_angle_snapping(-1).await));
    assert_eq!(second.angle_snapping().await.unwrap(), 1);
}

#[tokio::test]
async fn set_active_moves_the_flag() {
    let device = fixture::shared();
    iface(&device, 1).set_active().await.unwrap();
    assert!(!iface(&device, 0).is_active().await.unwrap());
    assert!(iface(&device, 1).is_active().await.unwrap());
}

#[tokio::test]
async fn set_active_on_a_profile_that_has_gone_is_invalid() {
    let device = fixture::shared();
    assert!(invalid_args(iface(&device, 9).set_active().await));
    assert!(iface(&device, 0).is_active().await.unwrap());
}
