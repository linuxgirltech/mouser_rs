//! `org.freedesktop.ratbag1.Device`: one device.

use std::sync::Arc;

use zbus::OwnedObjectPath;
use zbus::interface;
use zbus::object_server::SignalEmitter;

use crate::state::SharedDevice;

pub struct DeviceIface {
    pub device: SharedDevice,
    /// Precomputed at registration: the `ao` for `Profiles`.
    pub profile_paths: Vec<OwnedObjectPath>,
}

impl DeviceIface {
    pub fn new(device: SharedDevice, profile_paths: Vec<OwnedObjectPath>) -> Self {
        Self {
            device,
            profile_paths,
        }
    }
}

#[cfg_attr(
    not(feature = "devel"),
    interface(name = "org.freedesktop.ratbag1.Device")
)]
#[cfg_attr(
    feature = "devel",
    interface(name = "org.freedesktop.ratbag_devel1.Device")
)]
impl DeviceIface {
    /// `s`, read-only, constant. `usb:046d:c08b:0` and so on. `unknown` is a driver bug.
    #[zbus(property)]
    async fn model(&self) -> String {
        self.device.read().await.device().model.to_string()
    }

    /// `s`, read-only, constant. Presentable name.
    #[zbus(property)]
    async fn name(&self) -> String {
        self.device.read().await.device().name.clone()
    }

    /// `u` read-only, constant. 1 other, 2 mouse, 3 keyboard
    #[zbus(property)]
    async fn device_type(&self) -> u32 {
        self.device.read().await.device().device_type as u32
    }
    /// `s`, read-only, constant. Empty if none; the format is up to the driver.
    #[zbus(property, name = "FirmwareVersion")]
    async fn firmware_version(&self) -> String {
        self.device.read().await.device().firmware_version.clone()
    }

    /// `ao`, read-only. Only changes on devices that can add and remove profiles.
    #[zbus(property)]
    async fn profiles(&self) -> Vec<OwnedObjectPath> {
        self.profile_paths.clone()
    }

    /// Always succeeds: the write runs in the background. On failure the
    /// device is reloaded, then [`DeviceIface::resync`] goes out.
    async fn commit(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<u32> {
        let device = Arc::clone(&self.device);
        let emitter = emitter.to_owned();
        tokio::spawn(async move {
            let mut guard = device.write_owned().await;
            let failed = match tokio::task::spawn_blocking(move || {
                let result = guard.commit();
                if result.is_err()
                    && let Err(e) = guard.reload()
                {
                    tracing::warn!(error = %e, "reload failed after a failed commit");
                }
                result
            })
            .await
            {
                Ok(Ok(())) => false,
                Ok(Err(e)) => {
                    tracing::warn!(error = %e, "commit failed");
                    true
                }
                Err(e) => {
                    tracing::warn!(error = %e, "commit panicked");
                    true
                }
            };
            if failed && let Err(e) = DeviceIface::resync(&emitter).await {
                tracing::warn!(error = %e, "couldn't send Resync");
            }
        });
        Ok(0)
    }

    /// Sent when a write fails, possibly seconds after `Commit()` returned.
    #[zbus(signal)]
    async fn resync(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

#[cfg(test)]
#[path = "../../tests/unit/device.rs"]
mod tests;
