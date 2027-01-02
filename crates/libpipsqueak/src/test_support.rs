//! Fakes for other crates' tests, behind the `test-support` feature.
//! Nothing here touches hardware.

use std::fs::File;

use crate::{
    BusType, Device, DeviceBackend, HidInfo, HidrawDevice, ManagedDevice, ProbeResult, Result,
};

/// Commits nothing and always succeeds.
struct NoBackend;

impl DeviceBackend for NoBackend {
    fn commit(&mut self, _: &mut Device, _: &mut HidrawDevice) -> Result<()> {
        Ok(())
    }
}

/// `device` as if a driver had probed it, on a `/dev/null` fd. The hidraw
/// path is `device.devnode`, else `/dev/null`.
pub fn managed_device(device: Device, slot: Option<u8>) -> ManagedDevice {
    managed_device_with(device, slot, Box::new(NoBackend))
}

/// [`managed_device`] with your own backend.
pub fn managed_device_with(
    device: Device,
    slot: Option<u8>,
    backend: Box<dyn DeviceBackend>,
) -> ManagedDevice {
    let path = device.devnode.clone().unwrap_or_else(|| "/dev/null".into());
    let info = HidInfo {
        bus: BusType::Usb,
        vendor: device.model.vendor,
        product: device.model.product,
        name: device.name.clone(),
        phys: "test-support".to_string(),
    };
    let file = File::open("/dev/null").expect("open /dev/null");
    let hidraw = HidrawDevice::from_parts(file, path, info);
    let result = ProbeResult { device, backend };
    ManagedDevice::from_probe(result, hidraw, slot)
}
