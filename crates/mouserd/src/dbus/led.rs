//! `org.freedesktop.ratbag1.Led`: one LED.

use zbus::interface;

use crate::state::SharedDevice;

pub struct LedIface {
    pub device: SharedDevice,
    pub profile: u32,
    pub index: u32,
}

#[cfg_attr(
    not(feature = "devel"),
    interface(name = "org.freedesktop.ratbag1.Led")
)]
#[cfg_attr(
    feature = "devel",
    interface(name = "org.freedesktop.ratbag_devel1.Led")
)]
impl LedIface {
    /// `u`, read-only, constant.
    #[zbus(property)]
    async fn index(&self) -> u32 {
        self.index
    }

    /// `u`, read-write. Must be one of [`LedIface::modes`].
    #[zbus(property)]
    async fn mode(&self) -> u32 {
        todo!()
    }

    #[zbus(property)]
    async fn set_mode(&mut self, value: u32) -> zbus::fdo::Result<()> {
        todo!()
    }

    /// `au`, read-only, constant. `0` off, `1` on, `2` cycle (ignores `Color`), `3` breathing.
    #[zbus(property)]
    async fn modes(&self) -> Vec<u32> {
        todo!()
    }

    /// `(uuu)`, read-write. Reject bits above [`LedIface::color_depth`].
    #[zbus(property)]
    async fn color(&self) -> (u32, u32, u32) {
        todo!()
    }

    #[zbus(property)]
    async fn set_color(&mut self, value: (u32, u32, u32)) -> zbus::fdo::Result<()> {
        todo!()
    }

    /// `u`, read-only, constant. `0` mono, `1` 8 bits per colour, `2` 1 bit.
    /// Clients leave unknown depths alone.
    #[zbus(property, name = "ColorDepth")]
    async fn color_depth(&self) -> u32 {
        todo!()
    }

    /// `u`, read-write. Milliseconds, 0..=10000.
    #[zbus(property, name = "EffectDuration")]
    async fn effect_duration(&self) -> u32 {
        todo!()
    }

    #[zbus(property, name = "EffectDuration")]
    async fn set_effect_duration(&mut self, value: u32) -> zbus::fdo::Result<()> {
        todo!()
    }

    /// `u`, read-write, 0..=255. Devices with less range scale it as they like.
    #[zbus(property)]
    async fn brightness(&self) -> u32 {
        todo!()
    }

    #[zbus(property)]
    async fn set_brightness(&mut self, value: u32) -> zbus::fdo::Result<()> {
        todo!()
    }
}
