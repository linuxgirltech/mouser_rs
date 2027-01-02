//! `org.freedesktop.ratbag1.Profile`: one stored configuration.

use libpipsqueak::Profile;
use zbus::interface;
use zbus::{OwnedObjectPath, fdo};

use crate::dbus::fdo_error;
use crate::state::SharedDevice;

pub struct ProfileIface {
    pub device: SharedDevice,
    pub index: u32,
    pub resolution_paths: Vec<OwnedObjectPath>,
    pub button_paths: Vec<OwnedObjectPath>,
    pub led_paths: Vec<OwnedObjectPath>,
}

impl ProfileIface {
    /// `f` on this profile, under the device's read lock.
    async fn read<T>(&self, f: impl FnOnce(&Profile) -> T) -> fdo::Result<T> {
        let device = self.device.read().await;
        let profile = device.device().profile(self.index).map_err(fdo_error)?;
        Ok(f(profile))
    }

    /// `f` on this profile, under the write lock. Staged only: nothing
    /// reaches the device until `Device.Commit()`.
    async fn write(
        &self,
        f: impl FnOnce(&mut Profile) -> libpipsqueak::Result<()>,
    ) -> fdo::Result<()> {
        let mut device = self.device.write().await;
        let profile = device
            .device_mut()
            .profile_mut(self.index)
            .map_err(fdo_error)?;
        f(profile).map_err(fdo_error)
    }
}

#[cfg_attr(
    not(feature = "devel"),
    interface(name = "org.freedesktop.ratbag1.Profile")
)]
#[cfg_attr(
    feature = "devel",
    interface(name = "org.freedesktop.ratbag_devel1.Profile")
)]
impl ProfileIface {
    /// `u`, read-only, constant. Zero-based.
    #[zbus(property)]
    async fn index(&self) -> u32 {
        self.index
    }

    /// `s`, read-write. Empty means it can't be changed; refuse with `PropertyReadOnly`.
    #[zbus(property)]
    async fn name(&self) -> fdo::Result<String> {
        self.read(|p| p.name.clone()).await
    }

    #[zbus(property)]
    async fn set_name(&mut self, value: String) -> fdo::Result<()> {
        if self.read(|p| p.name.is_empty()).await? {
            return Err(fdo::Error::PropertyReadOnly(
                "this device can't name its profiles".to_owned(),
            ));
        }
        self.write(|p| {
            p.name = value;
            p.is_dirty = true;
            Ok(())
        })
        .await
    }

    /// `b`, read-write. A disabled profile may hold junk bindings; rebind before committing.
    #[zbus(property)]
    async fn disabled(&self) -> fdo::Result<bool> {
        self.read(|p| p.disabled).await
    }

    #[zbus(property)]
    async fn set_disabled(&mut self, value: bool) -> fdo::Result<()> {
        self.write(|p| {
            if value && p.is_active {
                return Err(libpipsqueak::Error::invalid(
                    "Disabled",
                    "the active profile can't be disabled",
                ));
            }
            p.disabled = value;
            p.is_dirty = true;
            Ok(())
        })
        .await
    }

    /// `b`, read-only. Use [`ProfileIface::set_active`]; one profile is always active.
    #[zbus(property, name = "IsActive")]
    async fn is_active(&self) -> fdo::Result<bool> {
        self.read(|p| p.is_active).await
    }

    /// `b`, read-only. True when something here is written but not committed.
    #[zbus(property, name = "IsDirty")]
    async fn is_dirty(&self) -> fdo::Result<bool> {
        self.read(Profile::has_changes).await
    }

    /// `ao`, read-only. Mutable only where resolutions can be added/removed.
    #[zbus(property)]
    async fn resolutions(&self) -> Vec<OwnedObjectPath> {
        self.resolution_paths.clone()
    }

    /// `ao`, read-only, constant.
    #[zbus(property)]
    async fn buttons(&self) -> Vec<OwnedObjectPath> {
        self.button_paths.clone()
    }

    /// `ao`, read-only, constant.
    #[zbus(property)]
    async fn leds(&self) -> Vec<OwnedObjectPath> {
        self.led_paths.clone()
    }

    /// `i`, read-write. `1`/`0`, or `-1` if unsupported, which rejects writes.
    #[zbus(property, name = "AngleSnapping")]
    async fn angle_snapping(&self) -> fdo::Result<i32> {
        self.read(|p| p.angle_snapping).await
    }

    #[zbus(property, name = "AngleSnapping")]
    async fn set_angle_snapping(&mut self, value: i32) -> fdo::Result<()> {
        self.write(|p| {
            if p.angle_snapping < 0 {
                return Err(libpipsqueak::Error::Unsupported("angle snapping"));
            }
            if !matches!(value, 0 | 1) {
                return Err(libpipsqueak::Error::invalid(
                    "AngleSnapping",
                    format!("`{value}`, need 0 or 1"),
                ));
            }
            p.angle_snapping = value;
            p.is_dirty = true;
            Ok(())
        })
        .await
    }

    /// `i`, read-write, ms. One of [`ProfileIface::debounces`]; `-1` means not settable.
    #[zbus(property)]
    async fn debounce(&self) -> fdo::Result<i32> {
        self.read(|p| p.debounce).await
    }

    #[zbus(property)]
    async fn set_debounce(&mut self, value: i32) -> fdo::Result<()> {
        self.write(|p| p.set_debounce(value)).await
    }

    /// `au`, constant, ascending. Empty when unsupported. The API says
    /// "read-write, constant", which makes no sense, so it's read-only here.
    #[zbus(property)]
    async fn debounces(&self) -> fdo::Result<Vec<u32>> {
        self.read(|p| p.debounces.clone()).await
    }

    /// `u`, read-write, Hz. One of [`ProfileIface::report_rates`].
    #[zbus(property, name = "ReportRate")]
    async fn report_rate(&self) -> fdo::Result<u32> {
        self.read(|p| p.report_rate).await
    }

    #[zbus(property, name = "ReportRate")]
    async fn set_report_rate(&mut self, value: u32) -> fdo::Result<()> {
        self.write(|p| p.set_report_rate(value)).await
    }

    /// `au`, constant, ascending. Empty when unsupported. Same API wording issue.
    #[zbus(property, name = "ReportRates")]
    async fn report_rates(&self) -> fdo::Result<Vec<u32>> {
        self.read(|p| p.report_rates.clone()).await
    }

    /// Make this the active profile.
    async fn set_active(&self) -> fdo::Result<u32> {
        // Through the ManagedDevice, not the Device: some backends switch
        // the mouse straight away rather than waiting for a commit.
        self.device
            .write()
            .await
            .set_active_profile(self.index)
            .map_err(fdo_error)?;
        Ok(0)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/profile.rs"]
mod tests;
