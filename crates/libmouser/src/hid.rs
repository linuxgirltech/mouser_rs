//! Thin hidraw wrapper. The ioctls are in `linux/hidraw.h`, type `'H'`.
//!
//! The feature ioctls put the buffer length in the request number, so they
//! aren't constants: build `_IOC` by hand and call `libc::ioctl`.
//! `_IOC` layout: nr 0..8, type 8..16, size 16..30, dir 30..32 (read 2, write 1).

use std::ffi::CStr;
use std::fs::{self, File};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::Error;
use crate::error::Result;
use crate::types::BusType;

/// Direction bit for "userspace writes", i.e. the kernel reads your buffer.
const IOC_WRITE: u32 = 1;
/// Direction bit for "userspace reads", i.e. the kernel writes your buffer.
const IOC_READ: u32 = 2;

const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = IOC_NRSHIFT + 8; // _IOC_NRBITS   = 8
const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + 8; // _IOC_TYPEBITS = 8
const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + 14; // _IOC_SIZEBITS = 14 on x86

/// The 14-bit size field's max. Anything bigger spills into the direction bits.
const IOC_SIZE_MAX: u32 = (1 << 14) - 1;

/// The hidraw ioctl type byte.
const HID: u32 = b'H' as u32;

/// Build an ioctl request number (Rust's `_IOC`).
const fn ioc(dir: u32, ty: u32, nr: u32, size: u32) -> u32 {
    (dir << IOC_DIRSHIFT) | (ty << IOC_TYPESHIFT) | (nr << IOC_NRSHIFT) | (size << IOC_SIZESHIFT)
}

/// Mirrors `struct hidraw_devinfo`. The kernel says signed; they aren't.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct HidrawDevinfo {
    pub bustype: u32,
    pub vendor: i16,
    pub product: i16,
}

/// From `linux/hid.h`. The kernel won't return more than this.
pub const HID_MAX_DESCRIPTOR_SIZE: usize = 4096;

/// Mirrors `struct hidraw_report_descriptor`. In-out despite `_IOR`: the kernel
/// reads `size` first and never writes the real length back. Set both fields.
#[repr(C)]
pub struct HidrawReportDescriptor {
    pub size: u32,
    pub value: [u8; HID_MAX_DESCRIPTOR_SIZE],
}

// The request number encodes this size. Checked against `linux/hidraw.h`.
const _: () = assert!(size_of::<HidrawReportDescriptor>() == 4100);
const _: () = assert!(align_of::<HidrawReportDescriptor>() == 4);

/// What the kernel knows about a hidraw node.
#[derive(Debug, Clone)]
pub struct HidInfo {
    pub bus: BusType,
    pub vendor: u16,
    pub product: u16,
    /// The HID name string, often the marketing name.
    pub name: String,
    /// Physical path, e.g. `usb-0000:00:14.0-3/input0`.
    pub phys: String,
}

/// An open `/dev/hidraw*` node.
#[derive(Debug)]
pub struct HidrawDevice {
    file: File,
    path: PathBuf,
    info: HidInfo,
}

impl HidrawDevice {
    /// Opens read-write, so it needs root or a udev rule.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|err| Error::io(path, err))?;
        let info = Self::query_info(&file)?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
            info,
        })
    }

    /// `HIDIOCGRAWNAME` and `HIDIOCGRAWPHYS`: same shape, different `nr`.
    fn read_string_ioctl(fd: BorrowedFd<'_>, nr: u32, field: &'static str) -> Result<String> {
        let mut buf = [0u8; 256];
        let req = ioc(IOC_READ, HID, nr, buf.len() as u32);

        unsafe { Self::ioctl(fd, req, buf.as_mut_ptr())? };

        let str = CStr::from_bytes_until_nul(&buf)
            .map_err(|_| Error::invalid(field, "no NUL terminator"))?;

        Ok(str.to_string_lossy().into_owned())
    }

    /// # Safety
    ///
    /// `request` must encode the size of `*arg`; the kernel uses that, not `size_of::<T>()`.
    /// `arg` must be readable for `IOC_WRITE` and writable for `IOC_READ` (direction
    /// is from userspace's side).
    unsafe fn ioctl<T>(fd: BorrowedFd<'_>, request: u32, arg: *mut T) -> Result<i32> {
        let ret = unsafe { libc::ioctl(fd.as_raw_fd(), request as libc::Ioctl, arg) };
        if ret < 0 {
            Err(Error::PlainIo(std::io::Error::last_os_error()))
        } else {
            Ok(ret)
        }
    }

    /// Info, name and phys. The strings are NUL-terminated; cut at the first NUL.
    fn query_info(file: &File) -> Result<HidInfo> {
        let fd = file.as_fd();

        let mut raw = HidrawDevinfo::default();
        const REQ: u32 = ioc(IOC_READ, HID, 0x03, size_of::<HidrawDevinfo>() as u32);

        unsafe { Self::ioctl(fd, REQ, &raw mut raw)? };

        let name = Self::read_string_ioctl(fd, 0x04, "HID name")?;
        let phys = Self::read_string_ioctl(fd, 0x05, "HID phys")?;

        Ok(HidInfo {
            bus: BusType::from_hid_bus(raw.bustype),
            vendor: raw.vendor as u16,
            product: raw.product as u16,
            name,
            phys,
        })
    }

    pub fn info(&self) -> &HidInfo {
        &self.info
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `HIDIOCGRDESCSIZE`, then `HIDIOCGRDESC`. Slice by the first call's length.
    ///
    /// This is how drivers pick between nodes that share a vid/pid. The size is a
    /// signed C `int`: reject negatives and anything over [`HID_MAX_DESCRIPTOR_SIZE`].
    pub fn report_descriptor(&self) -> Result<Vec<u8>> {
        let fd = self.file.as_fd();

        const SIZE_REQ: u32 = ioc(IOC_READ, HID, 0x01, size_of::<libc::c_int>() as u32);
        let mut len: libc::c_int = 0;

        unsafe { Self::ioctl(fd, SIZE_REQ, &raw mut len)? };

        if len < 0 || len > HID_MAX_DESCRIPTOR_SIZE as i32 {
            return Err(Error::invalid(
                "report descriptor length",
                format!("HIDIOCGRDESCSIZE returned {len}, outside 0..={HID_MAX_DESCRIPTOR_SIZE}"),
            ));
        }

        const DESC_REQ: u32 = ioc(
            IOC_READ,
            HID,
            0x02,
            size_of::<HidrawReportDescriptor>() as u32,
        );
        let mut desc = HidrawReportDescriptor {
            size: len as u32,
            value: [0; HID_MAX_DESCRIPTOR_SIZE],
        };
        unsafe { Self::ioctl(fd, DESC_REQ, &raw mut desc)? };

        Ok(desc.value[..len as usize].to_vec())
    }

    /// `HIDIOCSFEATURE` / `HIDIOCGFEATURE`. Both `_IOWR`, so the buffer must be writable.
    fn feature_ioctl(fd: BorrowedFd<'_>, nr: u32, buf: &mut [u8]) -> Result<usize> {
        if buf.is_empty() {
            return Err(Error::invalid(
                "report length",
                "A Feature Report needs at least a report ID byte",
            ));
        }
        if buf.len() > IOC_SIZE_MAX as usize {
            return Err(Error::invalid(
                "report length",
                "Exceeds the 14-bit ioctl size field",
            ));
        }

        let req = ioc(IOC_WRITE | IOC_READ, HID, nr, buf.len() as u32);

        let n = unsafe { Self::ioctl(fd, req, buf.as_mut_ptr())? };

        Ok(n as usize)
    }

    /// `data[0]` is the report ID, 0 if none. Copied, since the ioctl wants a writable buffer.
    pub fn set_feature_report(&mut self, data: &[u8]) -> Result<usize> {
        let mut owned = data.to_vec();
        Self::feature_ioctl(self.file.as_fd(), 0x06, &mut owned)
    }

    /// Set `buf[0]` to the report ID first; the report comes back in `buf`.
    pub fn get_feature_report(&mut self, buf: &mut [u8]) -> Result<usize> {
        Self::feature_ioctl(self.file.as_fd(), 0x07, buf)
    }

    /// Write an output report. `data[0]` is the report ID.
    pub fn write_output_report(&mut self, data: &[u8]) -> Result<usize> {
        use std::io::Write;
        self.file
            .write(data)
            .map_err(|err| Error::io(&self.path, err))
    }

    /// Blocks until the device sends something. See `read_input_report_timeout`.
    pub fn read_input_report(&mut self, buf: &mut [u8]) -> Result<usize> {
        use std::io::Read;
        self.file
            .read(buf)
            .map_err(|err| Error::io(&self.path, err))
    }

    /// [`Error::Timeout`] if nothing arrives. That's routine: writes to the G502's
    /// other node succeed and never get a reply.
    ///
    /// Retry `EINTR` against a fixed deadline, not the original timeout. `POLLHUP`
    /// (an unplug) arrives unasked; check for it, or `read` returns `Ok(0)`.
    pub fn read_input_report_timeout(
        &mut self,
        buf: &mut [u8],
        timeout: Duration,
    ) -> Result<usize> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let mut pfd = libc::pollfd {
                fd: self.file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one initialized, writable pollfd; nfds matches.
            let ready = unsafe { libc::poll(&raw mut pfd, 1, poll_timeout_ms(remaining)) };
            if ready < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(Error::io(&self.path, err));
            } else if ready == 0 {
                return Err(Error::Timeout {
                    path: self.path.clone(),
                    waited: timeout,
                });
            } else {
                let revents = pfd.revents;
                let n = if revents & libc::POLLIN != 0 {
                    self.read_input_report(buf)?
                } else {
                    0
                };
                if n == 0 {
                    return Err(Error::io(
                        &self.path,
                        std::io::Error::from(std::io::ErrorKind::BrokenPipe),
                    ));
                }
                return Ok(n);
            }
        }
    }

    /// Test-only: wrap any fd (a pipe) without the identity ioctls, which fail with `ENOTTY`.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn from_parts(file: File, path: impl Into<PathBuf>, info: HidInfo) -> Self {
        Self {
            file,
            path: path.into(),
            info,
        }
    }
}

/// Rounds up, since 0 means "return now" and would spin. Saturates at
/// `c_int::MAX`, since a negative timeout means wait forever.
fn poll_timeout_ms(remaining: Duration) -> libc::c_int {
    libc::c_int::try_from(remaining.as_nanos().div_ceil(1_000_000)).unwrap_or(libc::c_int::MAX)
}

/// Unit tests live in `tests/unit/`.
#[cfg(test)]
#[path = "../tests/unit/hid.rs"]
mod tests;
