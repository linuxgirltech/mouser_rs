//! `org.freedesktop.ratbag1.Led`: one LED.

use libpipsqueak::{Color, Led, LedMode};
use zbus::{fdo, interface};

use crate::dbus::fdo_error;
use crate::state::SharedDevice;

pub struct LedIface {
    pub device: SharedDevice,
    pub profile: u32,
    pub index: u32,
}

impl LedIface {
    async fn read<T>(&self, f: impl FnOnce(&Led) -> T) -> fdo::Result<T> {
        let device = self.device.read().await;
        let led = device
            .device()
            .profile(self.profile)
            .and_then(|p| p.led(self.index))
            .map_err(fdo_error)?;
        Ok(f(led))
    }

    async fn write(&self, f: impl FnOnce(&mut Led) -> libpipsqueak::Result<()>) -> fdo::Result<()> {
        let mut device = self.device.write().await;
        let led = device
            .device_mut()
            .profile_mut(self.profile)
            .and_then(|p| p.led_mut(self.index))
            .map_err(fdo_error)?;
        f(led).map_err(fdo_error)
    }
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
    async fn mode(&self) -> fdo::Result<u32> {
        self.read(|l| l.mode as u32).await
    }

    #[zbus(property)]
    async fn set_mode(&mut self, value: u32) -> fdo::Result<()> {
        let mode = LedMode::from_wire(value)
            .ok_or_else(|| fdo::Error::InvalidArgs(format!("no LED mode {value}")))?;
        self.write(|l| l.set_mode(mode)).await
    }

    /// `au`, read-only, constant. `0` off, `1` on, `2` cycle (ignores `Color`), `3` breathing.
    #[zbus(property)]
    async fn modes(&self) -> fdo::Result<Vec<u32>> {
        self.read(|l| l.modes.clone()).await
    }

    /// `(uuu)`, read-write. Reject bits above [`LedIface::color_depth`].
    #[zbus(property)]
    async fn color(&self) -> fdo::Result<(u32, u32, u32)> {
        self.read(|l| l.color.to_wire()).await
    }

    #[zbus(property)]
    async fn set_color(&mut self, value: (u32, u32, u32)) -> fdo::Result<()> {
        let (red, green, blue) = value;
        // set_color checks each channel against the LED's depth.
        self.write(|l| l.set_color(Color::new(red, green, blue)))
            .await
    }

    /// `u`, read-only, constant. `0` mono, `1` 8 bits per colour, `2` 1 bit.
    /// Clients leave unknown depths alone.
    #[zbus(property, name = "ColorDepth")]
    async fn color_depth(&self) -> fdo::Result<u32> {
        self.read(|l| l.color_depth as u32).await
    }

    /// `u`, read-write. Milliseconds, 0..=10000.
    #[zbus(property, name = "EffectDuration")]
    async fn effect_duration(&self) -> fdo::Result<u32> {
        self.read(|l| l.effect_duration).await
    }

    #[zbus(property, name = "EffectDuration")]
    async fn set_effect_duration(&mut self, value: u32) -> fdo::Result<()> {
        self.write(|l| l.set_effect_duration(value)).await
    }

    /// `u`, read-write, 0..=255. Devices with less range scale it as they like.
    #[zbus(property)]
    async fn brightness(&self) -> fdo::Result<u32> {
        self.read(|l| l.brightness).await
    }

    #[zbus(property)]
    async fn set_brightness(&mut self, value: u32) -> fdo::Result<()> {
        self.write(|l| l.set_brightness(value)).await
    }
}

#[cfg(test)]
#[path = "../../tests/unit/led.rs"]
mod tests;
