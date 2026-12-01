//! Finding and watching hidraw nodes. Needs the `udev` feature; otherwise use `Context::add_hidraw`.

use std::path::PathBuf;

use crate::error::Result;

/// A candidate node, before any driver has looked at it.
#[derive(Debug, Clone)]
pub struct HidrawNode {
    /// `/dev/hidraw3`
    pub devnode: PathBuf,
    /// `/sys/devices/.../hidraw/hidraw3`
    pub syspath: PathBuf,
}

/// `None` with no `/dev` node yet (or one being torn down). Shared with [`Monitor::poll_event`].
fn node_from_device(device: &udev::Device) -> Option<HidrawNode> {
    Some(HidrawNode { 
        devnode: device.devnode()?.to_path_buf(), 
        syspath: device.syspath().to_path_buf() 
    })
}

/// Every hidraw node with a devnode, sorted so object paths stay stable.
pub fn enumerate() -> Result<Vec<HidrawNode>> {
    let mut enumerator = udev::Enumerator::new()?;
    enumerator.match_subsystem("hidraw")?;
    enumerator.match_is_initialized()?;

    let mut nodes: Vec<HidrawNode> = enumerator
        .scan_devices()?
        .filter_map(|device| node_from_device(&device))
        .collect();

    nodes.sort_by(|a, b| a.devnode.cmp(&b.devnode));
    Ok(nodes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotplugEvent {
    Added,
    Removed,
}

/// A udev monitor on `hidraw`. Register its fd with the reactor and drain
/// [`Monitor::poll_event`] when it's readable.
pub struct Monitor {
    socket: udev::MonitorSocket,
}

impl Monitor {
    pub fn new() -> Result<Self> {
        let socket = udev::MonitorBuilder::new()?
            .match_subsystem("hidraw")?
            .listen()?;

        Ok(Self { socket })
    }

    /// Never blocks. Only add and remove matter.
    pub fn poll_event(&mut self) -> Option<(HotplugEvent, HidrawNode)> {
        loop {
            let event = self.socket.iter().next()?;

            let kind = match event.event_type() {
                udev::EventType::Add => HotplugEvent::Added,
                udev::EventType::Remove => HotplugEvent::Removed,
                // change/bind/unbind don't change which nodes exist
                _ => continue,
            };

            if let Some(node) = node_from_device(&event) {
                return Some((kind, node));
            }
        }
    }
}

impl std::os::fd::AsRawFd for Monitor {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.socket.as_raw_fd()
    }
}
