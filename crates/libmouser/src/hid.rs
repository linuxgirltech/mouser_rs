//! Thin `hidraw` wrapper — how drivers reach the hardware.
//!
//! Feature reports carry configuration on most devices; vendor protocols such
//! as HID++ use output/input reports instead.
//!
//! ## What you need to build here
//!
//! The ioctls live in `linux/hidraw.h`, type byte `'H'`:
//!
//! | ioctl | `_IOC` form | notes |
//! |---|---|---|
//! | `HIDIOCGRAWINFO` | `_IOR('H', 0x03, struct hidraw_devinfo)` | bus/vid/pid |
//! | `HIDIOCGRAWNAME(len)` | `_IOR('H', 0x04, len)` | 256-byte buffer is plenty |
//! | `HIDIOCGRAWPHYS(len)` | `_IOR('H', 0x05, len)` | physical path |
//! | `HIDIOCSFEATURE(len)` | `_IOWR('H', 0x06, len)` | send feature report |
//! | `HIDIOCGFEATURE(len)` | `_IOWR('H', 0x07, len)` | fetch feature report |
//!
//! The feature ioctls encode the buffer length in the request number, so
//! their opcodes are not compile-time constants and cannot go through
//! `rustix`'s const-generic `Getter`/`Setter`. Compute `_IOC` yourself and
//! call `libc::ioctl`, whose request argument is `c_ulong` on Linux.
//!
//! `_IOC` bit layout (`asm-generic/ioctl.h`): number 0..8, type 8..16,
//! size 16..30, direction 30..32 with read = 2, write = 1. For a 64-bit
//! kernel that gives `HIDIOCGRAWINFO == 0x8008_4803` and
//! `HIDIOCSFEATURE(8) == 0xC008_4806`, which are worth asserting in a test.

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

/// Largest payload the 14-bit size field can encode. A longer buffer would
/// overflow into the direction bits and silently name a different ioctl.
const IOC_SIZE_MAX: u32 = (1 << 14) - 1;

/// The hidraw ioctl type byte.
const HID: u32 = b'H' as u32;

/// Build an ioctl request number — the Rust spelling of `_IOC`.
const fn ioc(dir: u32, ty: u32, nr: u32, size: u32) -> u32 {
    (dir << IOC_DIRSHIFT) | (ty << IOC_TYPESHIFT) | (nr << IOC_NRSHIFT) | (size << IOC_SIZESHIFT)
}

/// Mirrors `struct hidraw_devinfo`. The kernel declares the IDs signed; they
/// are not, so cast on the way out.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub struct HidrawDevinfo {
    pub bustype: u32,
    pub vendor: i16,
    pub product: i16,
}

/// `HID_MAX_DESCRIPTOR_SIZE` from `linux/hid.h`. The kernel will not hand
/// back more than this, and rejects a `size` field asking for more.
pub const HID_MAX_DESCRIPTOR_SIZE: usize = 4096;

/// Mirrors `struct hidraw_report_descriptor`.
///
/// **In-out despite being `_IOR`.** The kernel reads `size` to learn how many
/// bytes you are willing to receive, *then* writes that many into `value`. It
/// never writes the real length back, so the caller keeps the length it asked
/// for. Set both fields before the call — uninitialised memory satisfies
/// "valid for writes" and still gives the kernel garbage to read.
#[repr(C)]
pub struct HidrawReportDescriptor {
    pub size: u32,
    pub value: [u8; HID_MAX_DESCRIPTOR_SIZE],
}

// The ioctl request number encodes this size, so a mismatch with the C struct
// would silently name a different ioctl. 4100 with `size` at 0 and `value` at
// 4, verified against this machine's `linux/hidraw.h`.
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
    /// Open a node read-write and query its identity.
    ///
    /// Needs write access to the node — the daemon runs as root, or a udev
    /// rule grants it.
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

    /// `HIDIOCGRAWNAME` / `HIDIOCGRAWPHYS` — identical shape, different `nr`.
    fn read_string_ioctl(fd: BorrowedFd<'_>, nr: u32, field: &'static str) -> Result<String> {
        let mut buf = [0u8; 256];
        let req = ioc(IOC_READ, HID, nr, buf.len() as u32);

        unsafe { Self::ioctl(fd, req, buf.as_mut_ptr())? };

        let str = CStr::from_bytes_until_nul(&buf).map_err(|_| Error::invalid(field, "no NUL terminator"))?;

        Ok(str.to_string_lossy().into_owned())
    }

    /// Issue an ioctl on `fd`.
    ///
    /// # Safety
    ///
    /// `request` must encode the size of `*arg` exactly: the kernel reads and
    /// writes `_IOC_SIZE(request)` bytes through the pointer, not `size_of::<T>()`.
    ///
    /// `arg` must be valid for reads if `request`'s direction includes `IOC_WRITE`,
    /// and valid for writes if it includes `IOC_READ` — the direction is from
    /// userspace's point of view, so `IOC_READ` is the case where the kernel
    /// writes into your allocation.
    unsafe fn ioctl<T>(fd: BorrowedFd<'_>, request: u32, arg: *mut T) -> Result<i32> {
        let ret = unsafe { libc::ioctl(fd.as_raw_fd(), request as libc::Ioctl, arg) };
        if ret < 0 {
            Err(Error::PlainIo(std::io::Error::last_os_error()))
        } else {
            Ok(ret)
        }
    }

    /// `HIDIOCGRAWINFO` + `HIDIOCGRAWNAME` + `HIDIOCGRAWPHYS`.
    ///
    /// The name and phys strings come back NUL-terminated; truncate at the
    /// first NUL rather than trusting the returned length alone.
    fn query_info(file: &File) -> Result<HidInfo> {
        let fd = file.as_fd();

        let mut raw = HidrawDevinfo::default();
        const REQ: u32 = ioc(IOC_READ, HID, 0x03, size_of::<HidrawDevinfo>() as u32);

        unsafe { Self::ioctl(fd, REQ, &raw mut raw)? };

        let name = Self::read_string_ioctl(fd, 0x04, "HID name")?;
        let phys = Self::read_string_ioctl(fd, 0x05, "HID phys")?;

        Ok(HidInfo { bus: BusType::from_hid_bus(raw.bustype), vendor: raw.vendor as u16, product: raw.product as u16, name, phys })
    }

    pub fn info(&self) -> &HidInfo {
        &self.info
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The node's HID report descriptor.
    ///
    /// `HIDIOCGRDESCSIZE` for the length, then `HIDIOCGRDESC` for the bytes.
    /// Returns only the valid prefix — the kernel zero-fills nothing and does
    /// not report back how much it wrote, so the length from the first call is
    /// the authority.
    ///
    /// This is how a driver tells one of a device's nodes from another when
    /// they share a bus/vid/pid, which the device database cannot do:
    /// `hidpp20` wants the node declaring report `0x10` on usage page
    /// `0xFF00`, and `c18` the one declaring a 64-byte pair with an 8-byte
    /// feature report.
    ///
    /// Takes `&self`: both ioctls only read device state.
    ///
    /// Two things to get right, both of which fall to the caller rather than
    /// the kernel:
    ///
    /// * `HIDIOCGRDESCSIZE` yields a C `int`, so it is **signed**. A negative
    ///   length cast to `usize` becomes enormous and the slice below panics.
    ///   Reject negatives and anything above [`HID_MAX_DESCRIPTOR_SIZE`].
    /// * Slice by that length, not by [`HidrawReportDescriptor::size`] after
    ///   the call and not by the whole array.
    pub fn report_descriptor(&self) -> Result<Vec<u8>> {
        let fd = self.file.as_fd();

        const SIZE_REQ: u32 = ioc(IOC_READ, HID, 0x01, size_of::<libc::c_int>() as u32);
        let mut len: libc::c_int = 0;
        
        unsafe { Self::ioctl(fd, SIZE_REQ, &raw mut len)? };

        if len < 0 || len > HID_MAX_DESCRIPTOR_SIZE as i32 {
            return Err(Error::invalid("report descriptor length", format!("HIDIOCGRDESCSIZE returned {len}, outside 0..={HID_MAX_DESCRIPTOR_SIZE}")))
        }

        const DESC_REQ: u32 = ioc(IOC_READ, HID, 0x02, size_of::<HidrawReportDescriptor>() as u32);
        let mut desc = HidrawReportDescriptor {
            size: len as u32,
            value: [0; HID_MAX_DESCRIPTOR_SIZE],
        };
        unsafe { Self::ioctl(fd, DESC_REQ, &raw mut desc)? };

        Ok(desc.value[..len as usize].to_vec())
    }

    /// `HIDIOCSFEATURE` / `HIDIOCGFEATURE` — same shape, different `nr`.
    ///
    /// Both are `_IOWR`, so the buffer must be writable whichever way the
    /// data is actually flowing. Returns the byte count the kernel moved.
    fn feature_ioctl(fd: BorrowedFd<'_>, nr: u32, buf: &mut [u8]) -> Result<usize> {
        if buf.is_empty() {
            return Err(Error::invalid("report length", "A Feature Report needs at least a report ID byte",));
        }
        if buf.len() > IOC_SIZE_MAX as usize {
            return Err(Error::invalid("report length", "Exceeds the 14-bit ioctl size field",));
        }

        let req = ioc(IOC_WRITE | IOC_READ, HID, nr, buf.len() as u32);
        
        let n = unsafe { Self::ioctl(fd, req, buf.as_mut_ptr())? };
        
        Ok(n as usize)
    }

    /// Send a feature report. `data[0]` is the report ID — 0 when the device
    /// uses none.
    ///
    /// `HIDIOCSFEATURE` is declared read-write, so the buffer handed to the
    /// kernel must be writable even though nothing comes back through it.
    pub fn set_feature_report(&mut self, data: &[u8]) -> Result<usize> {
        let mut owned = data.to_vec();
        Self::feature_ioctl(self.file.as_fd(), 0x06, &mut owned)

    }

    /// Fetch a feature report. Set `buf[0]` to the report ID first; the
    /// report is written back into `buf`.
    pub fn get_feature_report(&mut self, buf: &mut [u8]) -> Result<usize> {
        Self::feature_ioctl(self.file.as_fd(), 0x07, buf)
    }

    /// Write an output report. `data[0]` is the report ID.
    pub fn write_output_report(&mut self, data: &[u8]) -> Result<usize> {
        use std::io::Write;
        self.file.write(data).map_err(|err| Error::io(&self.path, err))
    }

    /// Read one input report. Blocks until the device sends something, so
    /// drivers that can stall want a timeout or non-blocking fd.
    pub fn read_input_report(&mut self, buf: &mut [u8]) -> Result<usize> {
        use std::io::Read;
        self.file.read(buf).map_err(|err| Error::io(&self.path, err))
    }

    /// Read one input report, giving up after `timeout`.
    ///
    /// Returns [`Error::Timeout`] when nothing arrives in time. That is a
    /// routine outcome, not a malfunction: the G502 presents two nodes with
    /// identical bus/vid/pid, `write(2)` to the wrong one succeeds, and no
    /// reply ever comes. Without a deadline here a probe of the boot-mouse
    /// interface blocks forever.
    ///
    /// Waits with `poll(2)` rather than a non-blocking fd and a retry loop:
    /// the kernel does the waiting, and the `read(2)` only happens once a
    /// report is already buffered.
    ///
    /// ## What to watch for
    ///
    /// * **`EINTR` must be retried, and must not reset the clock.** A signal
    ///   makes `poll` return `-1`/`EINTR` having waited an arbitrary amount.
    ///   Retrying with the original `timeout` means a process taking signals
    ///   never times out, so hold an absolute deadline and recompute the
    ///   remaining time each pass — saturating, since a plain subtraction
    ///   panics once the deadline is behind you.
    /// * **`poll`'s timeout is a `c_int` of milliseconds.** `Duration` is
    ///   `u128` nanoseconds, so the conversion can overflow at the top and
    ///   truncate to zero at the bottom. A truncated `0` is "return
    ///   immediately" to `poll`, which turns the last sub-millisecond of a
    ///   wait into a busy-spin.
    /// * **`revents` carries bits you did not ask for.** `POLLERR`,
    ///   `POLLHUP` and `POLLNVAL` arrive whatever `events` said — `POLLHUP`
    ///   is what an unplugged mouse looks like mid-wait. Test for them
    ///   explicitly: falling through to the `read` on a hung-up fd yields
    ///   `Ok(0)`, and a caller cannot tell that from a zero-length report.
    ///
    /// ## Safety of the `poll` call
    ///
    /// Much weaker than [`HidrawDevice::ioctl`]'s contract: `poll` needs
    /// `fds` to point at `nfds` initialised, writable `pollfd`s, because it
    /// writes `revents`. A `&mut libc::pollfd` as `*mut` with `nfds: 1`
    /// satisfies that outright — no size field to get wrong.
    pub fn read_input_report_timeout(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        let deadline = Instant::now() + timeout;
        loop  {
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
                return Err(Error::Timeout { path: self.path.clone(), waited: timeout })
            } else {
                let revents = pfd.revents;
                let n = if revents & libc::POLLIN != 0{
                    self.read_input_report(buf)?
                } else {
                    0
                };
                if n == 0 {
                    return Err(Error::io(&self.path, std::io::Error::from(std::io::ErrorKind::BrokenPipe)))
                }
                return Ok(n);
            }
        }
    }

    /// Build a device around an arbitrary fd, bypassing the identity ioctls.
    ///
    /// Test-only. [`HidrawDevice::open`] cannot serve a unit test: it issues
    /// `HIDIOCGRAWINFO`, which anything that is not a hidraw node answers
    /// with `ENOTTY`. This lets a test wrap a pipe — a readable fd that never
    /// becomes ready is exactly the device that never answers.
    ///
    /// `pub(crate)` so driver unit tests can wrap a pipe's write end too:
    /// output reports land in the pipe, feature ioctls fail with `ENOTTY`.
    #[cfg(test)]
    pub(crate) fn from_parts(file: File, path: impl Into<PathBuf>, info: HidInfo) -> Self {
        Self {
            file,
            path: path.into(),
            info,
        }
    }
}

/// `poll`'s timeout argument for a remaining duration.
///
/// `poll(2)` takes milliseconds as a `c_int`, in which **a negative value
/// means wait forever**. That makes this conversion the sharpest edge in
/// [`HidrawDevice::read_input_report_timeout`]: [`Duration::as_millis`]
/// returns `u128`, so `as c_int` on anything past about 24.8 days wraps to a
/// negative and silently turns a bounded wait into an unbounded one — the
/// exact hang the deadline exists to prevent.
///
/// So saturate at `c_int::MAX` rather than cast, and never return a negative
/// value. `c_int::MAX` milliseconds is 24.8 days, which is indistinguishable
/// from forever for a mouse but is still a number `poll` will count down.
fn poll_timeout_ms(remaining: Duration) -> libc::c_int {
    libc::c_int::try_from(remaining.as_nanos().div_ceil(1_000_000)).unwrap_or(libc::c_int::MAX)
}

/// Unit tests live outside `src/`, but compile as a child module of `hid` so
/// they can reach private items without widening the public API.
#[cfg(test)]
#[path = "../tests/unit/hid.rs"]
mod tests;
