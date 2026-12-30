use anyhow::{bail, Result};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

fn clock(id: libc::clockid_t) -> i64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(id, &mut t) };
    t.tv_sec as i64 * 1_000_000_000 + t.tv_nsec as i64
}
/// Nanoseconds from a steady clock, for playback.
pub fn mono() -> i64 {
    clock(libc::CLOCK_MONOTONIC)
}
/// Like `mono`, but keeps counting while the PC sleeps.
pub fn uptime() -> i64 {
    clock(libc::CLOCK_BOOTTIME)
}

pub fn path_bytes(p: &Path) -> Result<Vec<u8>> {
    Ok(p.as_os_str().as_bytes().to_vec())
}

/// Wakes the display loop from another thread.
pub struct Waker(OwnedFd);
impl Waker {
    pub fn new() -> Result<Waker> {
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if fd < 0 { bail!("eventfd failed") }
        Ok(Waker(unsafe { OwnedFd::from_raw_fd(fd) }))
    }
    pub fn wake(&self) {
        let one = 1u64;
        unsafe { libc::write(self.fd(), &one as *const _ as *const _, 8) };
    }
    pub fn clear(&self) {
        let mut n = 0u64;
        unsafe { libc::read(self.fd(), &mut n as *mut _ as *mut _, 8) };
    }
    pub fn fd(&self) -> i32 {
        self.0.as_raw_fd()
    }
}

/// Memory the desktop can read directly, so frames are never copied to it.
pub struct Memory {
    pub fd: OwnedFd,
    pub base: *mut u8,
}
impl Memory {
    pub fn new(size: usize) -> Result<Memory> {
        unsafe {
            let fd = libc::memfd_create(c"loopsaver".as_ptr(), libc::MFD_CLOEXEC);
            if fd < 0 { bail!("can't allocate frame memory") }
            let fd = OwnedFd::from_raw_fd(fd);
            if libc::ftruncate(fd.as_raw_fd(), size as i64) < 0 { bail!("can't allocate frame memory") }
            let p = libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0);
            if p == libc::MAP_FAILED { bail!("can't map frame memory") }
            Ok(Memory { fd, base: p as *mut u8 })
        }
    }
}
