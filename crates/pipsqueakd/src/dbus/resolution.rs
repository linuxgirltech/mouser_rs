//! `org.freedesktop.ratbag1.Resolution`: one dpi setting.

use libpipsqueak::{Dpi, Resolution};
use zbus::interface;
use zbus::{OwnedVariant, Variant, fdo};

use crate::dbus::fdo_error;
use crate::state::SharedDevice;

pub struct ResolutionIface {
    pub device: SharedDevice,
    pub profile: u32,
    pub index: u32,
}

impl ResolutionIface {
    async fn read<T>(&self, f: impl FnOnce(&Resolution) -> T) -> fdo::Result<T> {
        let device = self.device.read().await;
        let resolution = device
            .device()
            .profile(self.profile)
            .and_then(|p| p.resolution(self.index))
            .map_err(fdo_error)?;
        Ok(f(resolution))
    }

    async fn write(
        &self,
        f: impl FnOnce(&mut Resolution) -> libpipsqueak::Result<()>,
    ) -> fdo::Result<()> {
        let mut device = self.device.write().await;
        let resolution = device
            .device_mut()
            .profile_mut(self.profile)
            .and_then(|p| p.resolution_mut(self.index))
            .map_err(fdo_error)?;
        f(resolution).map_err(fdo_error)
    }
}

#[cfg_attr(
    not(feature = "devel"),
    interface(name = "org.freedesktop.ratbag1.Resolution")
)]
#[cfg_attr(
    feature = "devel",
    interface(name = "org.freedesktop.ratbag_devel1.Resolution")
)]
impl ResolutionIface {
    /// `u`, read-only, constant.
    #[zbus(property)]
    async fn index(&self) -> u32 {
        self.index
    }

    /// `au`, read-only, constant. The set bits: `1` separate x/y, `2` can be disabled.
    #[zbus(property)]
    async fn capabilities(&self) -> fdo::Result<Vec<u32>> {
        self.read(|r| r.caps.to_wire()).await
    }

    /// `b`, read-only. Use [`ResolutionIface::set_active`]; one is always active.
    #[zbus(property, name = "IsActive")]
    async fn is_active(&self) -> fdo::Result<bool> {
        self.read(|r| r.is_active).await
    }

    /// `b`, read-only. False without the capability. Use [`ResolutionIface::set_default`].
    #[zbus(property, name = "IsDefault")]
    async fn is_default(&self) -> fdo::Result<bool> {
        self.read(|r| r.is_default).await
    }

    /// `b`, read-write. False without the capability; the active one may still refuse.
    #[zbus(property, name = "IsDisabled")]
    async fn is_disabled(&self) -> fdo::Result<bool> {
        self.read(|r| r.is_disabled).await
    }

    #[zbus(property, name = "IsDisabled")]
    async fn set_is_disabled(&mut self, value: bool) -> fdo::Result<()> {
        self.write(|r| {
            if !r.caps.disable {
                return Err(libpipsqueak::Error::Unsupported("disabling resolutions"));
            }
            if value && r.is_active {
                return Err(libpipsqueak::Error::invalid(
                    "IsDisabled",
                    "the active resolution can't be disabled",
                ));
            }
            r.is_disabled = value;
            r.is_dirty = true;
            Ok(())
        })
        .await
    }

    /// `v`, read-write: `u` for both axes or `(uu)`. The shape can't change, and
    /// the value must be in [`ResolutionIface::resolutions`].
    #[zbus(property)]
    async fn resolution(&self) -> fdo::Result<OwnedVariant> {
        match self.read(|r| r.dpi).await? {
            Dpi::Single(dpi) => Ok(OwnedVariant::from(dpi)),
            Dpi::Separate { x, y } => OwnedVariant::try_from(Variant::from((x, y)))
                .map_err(|err| fdo::Error::Failed(err.to_string())),
        }
    }

    #[zbus(property)]
    async fn set_resolution(&mut self, value: OwnedVariant) -> fdo::Result<()> {
        let dpi = match u32::try_from(&value) {
            Ok(dpi) => Dpi::Single(dpi),
            Err(_) => {
                let (x, y) = <(u32, u32)>::try_from(value).map_err(|_| {
                    fdo::Error::InvalidArgs("Resolution is `u` or `(uu)`".to_owned())
                })?;
                Dpi::Separate { x, y }
            }
        };
        // set_dpi refuses a shape change and anything not in `dpis`.
        self.write(|r| r.set_dpi(dpi)).await
    }

    /// `au`, read-only, constant, ascending. Empty when the device won't say.
    #[zbus(property)]
    async fn resolutions(&self) -> fdo::Result<Vec<u32>> {
        self.read(|r| r.dpis.clone()).await
    }

    async fn set_active(&self) -> fdo::Result<u32> {
        let mut device = self.device.write().await;
        device
            .device_mut()
            .profile_mut(self.profile)
            .and_then(|p| p.set_active_resolution(self.index))
            .map_err(fdo_error)?;
        Ok(0)
    }

    async fn set_default(&self) -> fdo::Result<u32> {
        let mut device = self.device.write().await;
        device
            .device_mut()
            .profile_mut(self.profile)
            .and_then(|p| p.set_default_resolution(self.index))
            .map_err(fdo_error)?;
        Ok(0)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/resolution.rs"]
mod tests;
