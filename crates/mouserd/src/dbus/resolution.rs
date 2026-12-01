//! `org.freedesktop.ratbag1.Resolution`: one dpi setting.

use zbus::OwnedVariant;
use zbus::interface;

use crate::state::SharedDevice;

pub struct ResolutionIface {
    pub device: SharedDevice,
    pub profile: u32,
    pub index: u32,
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
    async fn capabilities(&self) -> Vec<u32> {
        todo!()
    }

    /// `b`, read-only. Use [`ResolutionIface::set_active`]; one is always active.
    #[zbus(property, name = "IsActive")]
    async fn is_active(&self) -> bool {
        todo!()
    }

    /// `b`, read-only. False without the capability. Use [`ResolutionIface::set_default`].
    #[zbus(property, name = "IsDefault")]
    async fn is_default(&self) -> bool {
        todo!()
    }

    /// `b`, read-write. False without the capability; the active one may still refuse.
    #[zbus(property, name = "IsDisabled")]
    async fn is_disabled(&self) -> bool {
        todo!()
    }

    #[zbus(property, name = "IsDisabled")]
    async fn set_is_disabled(&mut self, value: bool) -> zbus::fdo::Result<()> {
        todo!()
    }

    /// `v`, read-write: `u` for both axes or `(uu)`. The shape can't change, and
    /// the value must be in [`ResolutionIface::resolutions`].
    #[zbus(property)]
    async fn resolution(&self) -> OwnedVariant {
        todo!("Variant::from(u32) or Variant::from((u32, u32)), then .into()")
    }

    #[zbus(property)]
    async fn set_resolution(&mut self, value: OwnedVariant) -> zbus::fdo::Result<()> {
        todo!("downcast to u32, else (u32, u32); reject a shape change")
    }

    /// `au`, read-only, constant, ascending. Empty when the device won't say.
    #[zbus(property)]
    async fn resolutions(&self) -> Vec<u32> {
        todo!()
    }

    async fn set_active(&self) -> zbus::fdo::Result<()> {
        todo!()
    }

    async fn set_default(&self) -> zbus::fdo::Result<()> {
        todo!()
    }
}
