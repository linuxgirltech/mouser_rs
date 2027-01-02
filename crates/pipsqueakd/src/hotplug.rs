//! udev add/remove, turned into objects on the bus.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use libpipsqueak::Error;
use libpipsqueak::ManagedDevice;
use libpipsqueak::Waiting;
use libpipsqueak::enumerate::{HidrawNode, HotplugEvent, Monitor};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::time::{Duration, MissedTickBehavior, interval};
use zbus::ObjectServer;
use zbus::object_server::InterfaceRef;

use crate::dbus::manager::Manager;
use crate::dbus::tree;
use crate::names;
use crate::state::SharedState;

pub(crate) struct Hotplug {
    conn: zbus::Connection,
    state: SharedState,
    manager: InterfaceRef<Manager>,
    // `Option` so it can move into spawn_blocking and come back.
    ctx: Option<libpipsqueak::Context>,
    next_virtual: usize,
    waiting: Vec<Waiting>,
}

impl Hotplug {
    pub(crate) async fn new(
        conn: zbus::Connection,
        state: SharedState,
        mut ctx: libpipsqueak::Context,
        next_virtual: usize,
    ) -> zbus::Result<Self> {
        let manager = conn
            .object_server()
            .interface::<_, Manager>(names::MANAGER_PATH)
            .await?;
        let waiting = ctx.take_waiting();
        Ok(Self {
            conn,
            state,
            manager,
            ctx: Some(ctx),
            next_virtual,
            waiting,
        })
    }

    async fn handle(&mut self, kind: HotplugEvent, node: HidrawNode) -> anyhow::Result<()> {
        let changed = match kind {
            HotplugEvent::Removed => self.removed(&node.devnode).await,
            HotplugEvent::Added => self.added(node.devnode).await?,
        };
        if changed {
            self.devices_changed().await;
        }
        Ok(())
    }

    /// Whether anything went.
    async fn removed(&mut self, devnode: &Path) -> bool {
        let gone = self.state.write().await.remove_devnode(devnode);
        self.waiting.retain(|w| w.path != devnode);
        for reg in &gone {
            if let Err(e) = tree::unexport(self.conn.object_server(), reg).await {
                tracing::warn!(id = %reg.id, error = %e, "couldn't take down");
            }
        }
        !gone.is_empty()
    }

    /// Whether anything came up. Err only if the probe panicked.
    async fn added(&mut self, devnode: PathBuf) -> anyhow::Result<bool> {
        let known = self
            .state
            .read()
            .await
            .iter()
            .any(|r| r.devnode.as_deref() == Some(devnode.as_path()));
        let node = Waiting {
            path: devnode,
            slot: None,
        };
        if known {
            self.waiting.retain(|w| w != &node);
            return Ok(false);
        }
        self.probe(node).await
    }

    /// Whether this exact node or slot is on the bus
    async fn registered(&self, waiting: &Waiting) -> bool {
        let id = names::device_id(Some(&waiting.path), waiting.slot, 0);
        self.state.read().await.get(&id).is_some()
    }

    /// As `added`, for one node or slot
    async fn probe(&mut self, node: Waiting) -> anyhow::Result<bool> {
        if self.registered(&node).await {
            self.waiting.retain(|w| w != &node);
            return Ok(false);
        }
        let mut ctx = self.ctx.take().expect("ctx is put back after every probe");
        let (mut ctx, result, node) = tokio::task::spawn_blocking(move || {
            let result = ctx.retry(&node);
            (ctx, result, node)
        })
        .await
        .context("probe panicked")?;
        if !matches!(result, Err(Error::NotLinked(_) | Error::Timeout { .. })) {
            self.waiting.retain(|w| w != &node);
        }
        libpipsqueak::Context::log_probe(&node.path, result);
        let devices = ctx.take_devices();
        for waiting in ctx.take_waiting() {
            if !self.waiting.contains(&waiting) {
                self.waiting.push(waiting);
            }
        }
        self.ctx = Some(ctx);

        Ok(add_devices(
            self.conn.object_server(),
            &self.state,
            devices,
            &mut self.next_virtual,
        )
        .await
            > 0)
    }

    async fn devices_changed(&self) {
        let manager = self.manager.get().await;
        if let Err(e) = manager.devices_changed(self.manager.signal_emitter()).await {
            tracing::warn!(error = %e, "couldn't send PropertiesChanged for Devices");
        }
    }

    pub(crate) async fn run(mut self, monitor: Monitor) -> anyhow::Result<()> {
        // SAFETY: Monitor owns its udev socket, so the fd stays open and the same
        // until the AsyncFd drops it
        let mut fd = unsafe { AsyncFd::register_with_interest(monitor, Interest::READABLE) }
            .map_err(|e| e.into_parts().1)
            .context("registering the udev monitor")?;
        let mut retry = interval(Duration::from_secs(2));
        retry.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                guard = fd.readable_mut() => {
                    let mut guard = guard.context("waiting on the udev monitor")?;
                    // Drain everything queued: AsyncFd is edge-triggered.
                    let mut events = Vec::new();
                    while let Some(event) = guard.get_inner_mut().poll_event() {
                        events.push(event);
                    }
                    guard.clear_ready();
                    drop(guard);

                    for (kind, node) in events {
                        self.handle(kind, node).await?;
                    }
                }
                _ = retry.tick(), if !self.waiting.is_empty() => {
                    let mut changed = false;
                    for devnode in self.waiting.clone() {
                        changed |= self.probe(devnode).await?;
                    }
                    if changed {
                        self.devices_changed().await;
                    }
                    retry.reset();
                }
            }
        }
    }
}

/// Export each device and register it. Returns how many made it onto the bus.
pub(crate) async fn add_devices(
    server: &ObjectServer,
    state: &SharedState,
    devices: Vec<ManagedDevice>,
    next_virtual: &mut usize,
) -> usize {
    let mut added = 0;
    for device in devices {
        let id = names::device_id(
            device.device().devnode.as_deref(),
            device.slot(),
            *next_virtual,
        );
        *next_virtual += 1;
        match tree::export(server, &id, device).await {
            Ok(reg) => {
                // Own statement, so the state lock is gone before unexport waits.
                if let Some(old) = state.write().await.insert(reg) {
                    tracing::warn!(id = %old.id, "replaced a stale registration");
                }
                added += 1;
            }
            Err(e) => tracing::warn!(%id, error = %e, "couldn't export"),
        }
    }
    added
}

#[cfg(test)]
#[path = "../tests/unit/hotplug.rs"]
mod tests;
