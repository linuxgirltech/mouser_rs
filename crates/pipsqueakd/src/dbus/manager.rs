//! `org.freedesktop.ratbag1.Manager`: the entry point.

use zbus::OwnedObjectPath;
use zbus::interface;

use crate::names::API_VERSION;
use crate::state::SharedState;

pub struct Manager {
    pub state: SharedState,
}

impl Manager {
    pub fn new(state: SharedState) -> Self {
        Self { state }
    }
}

#[cfg_attr(
    not(feature = "devel"),
    interface(name = "org.freedesktop.ratbag1.Manager")
)]
#[cfg_attr(
    feature = "devel",
    interface(name = "org.freedesktop.ratbag_devel1.Manager")
)]
impl Manager {
    /// `i`, read-only, constant. Clients must match it exactly.
    #[zbus(property, name = "APIVersion")]
    async fn api_version(&self) -> i32 {
        API_VERSION
    }

    /// `ao`, read-only. Emit `PropertiesChanged` on add or remove (the macro
    /// generates `devices_changed`).
    #[zbus(property)]
    async fn devices(&self) -> Vec<OwnedObjectPath> {
        self.state.read().await.device_paths()
    }
}

#[cfg(test)]
#[path = "../../tests/unit/manager.rs"]
mod tests;
