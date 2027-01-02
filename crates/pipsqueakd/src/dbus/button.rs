//! `org.freedesktop.ratbag1.Button`: one button binding.

use libpipsqueak::{ActionType, Button, ButtonAction, MacroEvent, SpecialAction};
use zbus::interface;
use zbus::zvariant::Variant;
use zbus::{OwnedVariant, fdo};

use crate::dbus::fdo_error;
use crate::state::SharedDevice;

pub struct ButtonIface {
    pub device: SharedDevice,
    pub profile: u32,
    pub index: u32,
}

impl ButtonIface {
    async fn read<T>(&self, f: impl FnOnce(&Button) -> T) -> fdo::Result<T> {
        let device = self.device.read().await;
        let button = device
            .device()
            .profile(self.profile)
            .and_then(|p| p.button(self.index))
            .map_err(fdo_error)?;
        Ok(f(button))
    }

    async fn write(
        &self,
        f: impl FnOnce(&mut Button) -> libpipsqueak::Result<()>,
    ) -> fdo::Result<()> {
        let mut device = self.device.write().await;
        let button = device
            .device_mut()
            .profile_mut(self.profile)
            .and_then(|p| p.button_mut(self.index))
            .map_err(fdo_error)?;
        f(button).map_err(fdo_error)
    }
}

#[cfg_attr(
    not(feature = "devel"),
    interface(name = "org.freedesktop.ratbag1.Button")
)]
#[cfg_attr(
    feature = "devel",
    interface(name = "org.freedesktop.ratbag_devel1.Button")
)]
impl ButtonIface {
    /// `u`, read-only, constant.
    #[zbus(property)]
    async fn index(&self) -> u32 {
        self.index
    }

    /// `(uv)`, read-write. The type must be in [`ButtonIface::action_types`]:
    ///
    /// | type | name | variant |
    /// |---|---|---|
    /// | 0 | None | `u`, value 0 |
    /// | 1 | Button | `u`, the logical button number |
    /// | 2 | Special | `u`, a `0x40000000`-based special value |
    /// | 3 | Key | `u`, an evdev keycode |
    /// | 4 | Macro | `a(uu)`, each `(type, keycode)`; type 0 release, 1 press |
    /// | 1000 | Unknown | `u`, value 0 |
    #[zbus(property)]
    async fn mapping(&self) -> fdo::Result<(u32, OwnedVariant)> {
        let action = self.read(|b| b.action.clone()).await?;
        let kind = action.action_type() as u32;
        let value = match action {
            ButtonAction::None | ButtonAction::Unknown => OwnedVariant::from(0u32),
            ButtonAction::Button(n) | ButtonAction::Key(n) => OwnedVariant::from(n),
            ButtonAction::Special(s) => OwnedVariant::from(s as u32),
            ButtonAction::Macro(events) => {
                let wire: Vec<(u32, u32)> = events.into_iter().map(MacroEvent::to_wire).collect();
                OwnedVariant::try_from(Variant::from(wire)).map_err(|_| {
                    fdo::Error::Failed(format!(
                        "couldn't encode the macro on profile {} button {}",
                        self.profile, self.index
                    ))
                })?
            }
        };
        Ok((kind, value))
    }

    #[zbus(property)]
    async fn set_mapping(&mut self, value: (u32, OwnedVariant)) -> fdo::Result<()> {
        let (raw, value) = value;
        let action =
            match ActionType::from_wire(raw) {
                ActionType::None => {
                    expect_u32(value)?;
                    ButtonAction::None
                }
                ActionType::Button => ButtonAction::Button(expect_u32(value)?),
                ActionType::Key => ButtonAction::Key(expect_u32(value)?),
                ActionType::Special => {
                    let v = expect_u32(value)?;
                    ButtonAction::Special(SpecialAction::from_wire(v).ok_or_else(|| {
                        fdo::Error::InvalidArgs(format!("no special action {v:#x}"))
                    })?)
                }
                ActionType::Macro => ButtonAction::Macro(macro_events(value)?),
                ActionType::Unknown => {
                    return Err(fdo::Error::InvalidArgs(format!("no action type {raw}")));
                }
            };
        self.write(|b| b.set_action(action)).await
    }

    /// `au`, read-only, constant. Clients ignore types they do not know.
    #[zbus(property, name = "ActionTypes")]
    async fn action_types(&self) -> fdo::Result<Vec<u32>> {
        self.read(|b| b.action_types.clone()).await
    }
}

fn expect_u32(value: OwnedVariant) -> fdo::Result<u32> {
    let got = value.value_signature().to_string();
    u32::try_from(value).map_err(|_| fdo::Error::InvalidArgs(format!("expected a u, got {got}")))
}

fn macro_events(value: OwnedVariant) -> fdo::Result<Vec<MacroEvent>> {
    let got = value.value_signature().to_string();
    <Vec<(u32, u32)>>::try_from(value)
        .map_err(|_| fdo::Error::InvalidArgs(format!("expected a(uu), got {got}")))?
        .into_iter()
        .enumerate()
        .map(|(i, (kind, code))| match kind {
            0 | 1 => Ok(MacroEvent::from_wire(kind, code)),
            _ => Err(fdo::Error::InvalidArgs(format!(
                "macro event {i} has type {kind}; expected 0 (release) or 1 (press)"
            ))),
        })
        .collect()
}

#[cfg(test)]
#[path = "../../tests/unit/button.rs"]
mod tests;
