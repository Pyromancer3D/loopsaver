use anyhow::{Context, Result};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{VirtualAlloc, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};

/// Nanoseconds from a steady clock, for playback.
pub fn mono() -> i64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as i64
}
/// On Windows the steady clock already counts time spent asleep.
pub fn uptime() -> i64 {
    mono()
}

pub fn path_bytes(p: &Path) -> Result<Vec<u8>> {
    // FFmpeg expects UTF-8 and converts it for Windows itself.
    Ok(p.to_str().context("the file name contains characters that can't be read")?.as_bytes().to_vec())
}

/// Wakes the display loop from another thread.
pub struct Waker(HANDLE);
unsafe impl Send for Waker {}
unsafe impl Sync for Waker {}
impl Waker {
    pub fn new() -> Result<Waker> {
        // Resets itself once the display loop has seen it.
        Ok(Waker(unsafe { CreateEventW(None, false, false, None) }?))
    }
    pub fn wake(&self) {
        let _ = unsafe { SetEvent(self.0) };
    }
    pub fn handle(&self) -> HANDLE {
        self.0
    }
}
impl Drop for Waker {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

pub struct Memory {
    pub base: *mut u8,
}
impl Memory {
    pub fn new(size: usize) -> Result<Memory> {
        let p = unsafe { VirtualAlloc(None, size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
        if p.is_null() {
            anyhow::bail!("can't allocate frame memory");
        }
        Ok(Memory { base: p as *mut u8 })
    }
}
