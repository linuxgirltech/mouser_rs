//! Unit tests for `dbus::device`, compiled into it via `#[path]`.

use super::*;
use crate::dbus::fixture;

fn iface() -> DeviceIface {
    let paths = ["/test/profile/p0", "/test/profile/p1"]
        .map(|p| OwnedObjectPath::try_from(p).unwrap())
        .to_vec();
    DeviceIface::new(fixture::shared(), paths)
}

#[tokio::test]
async fn model_is_bus_vendor_product_version() {
    assert_eq!(iface().model().await, "usb:046d:c08b:0");
}

#[tokio::test]
async fn name_and_firmware_come_from_the_device() {
    let device = iface();
    assert_eq!(device.name().await, "fake");
    assert_eq!(device.firmware_version().await, "1.2");
}

#[tokio::test]
async fn profiles_are_the_paths_it_was_given_in_order() {
    let paths: Vec<String> = iface()
        .profiles()
        .await
        .iter()
        .map(|p| p.to_string())
        .collect();
    assert_eq!(paths, ["/test/profile/p0", "/test/profile/p1"]);
}
