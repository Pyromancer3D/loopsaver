//! What every display system shares: picture layout, frame memory and picking
//! the frame that is due. The display systems are wayland.rs, x11.rs and win32.rs.
use crate::config::{Config, Fit};
use crate::decoder::{Decoder, Info, Queue, Shared, Target, Timeline};
#[cfg(unix)]
use crate::lock::Locker;
use crate::sys::{Memory, Waker};
use anyhow::{bail, Context, Result};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};

/// Exit codes understood by the watchdog.
pub const EXIT_DONE: i32 = 0;
pub const EXIT_NOT_STARTED: i32 = 3;

pub static TERMINATE: AtomicBool = AtomicBool::new(false);

/// Size of the picture on a `w` x `h` display, and the part of the frame to
/// show as (x, y, width, height), both after rotation.
pub fn layout(fit: Fit, info: &Info, (pw, ph): (i32, i32), (w, h): (i32, i32)) -> (i32, i32, (f64, f64, f64, f64)) {
    let odd = info.rotation % 180 != 0;
    let aspect = if odd { 1.0 / info.aspect } else { info.aspect };
    let (mut vw, mut vh) = (w, h);
    let (bw, bh) = if odd { (ph as f64, pw as f64) } else { (pw as f64, ph as f64) };
    let screen = w as f64 / h as f64;
    let mut crop = (0.0, 0.0, bw, bh);
    match fit {
        Fit::Stretch => {}
        Fit::Fit if aspect > screen => vh = ((w as f64 / aspect).round() as i32).clamp(1, h),
        Fit::Fit => vw = ((h as f64 * aspect).round() as i32).clamp(1, w),
        Fit::Fill if aspect > screen => {
            let cw = bw * screen / aspect;
            crop = ((bw - cw) / 2.0, 0.0, cw, bh);
        }
        Fit::Fill => {
            let ch = bh * aspect / screen;
            crop = (0.0, (bh - ch) / 2.0, bw, ch);
        }
    }
    (vw, vh, crop)
}

/// Never convert more pixels than the sharpest display can show.
pub fn frame_size(info: &Info, displays: &[(i32, i32)], fit: Fit) -> (i32, i32) {
    let (mut vw, mut vh) = (info.width as f64, info.height as f64);
    if info.rotation % 180 != 0 { std::mem::swap(&mut vw, &mut vh) }
    let scale = displays.iter().map(|&(w, h)| {
        let (w, h) = (w as f64, h as f64);
        if w < 1.0 || h < 1.0 { return 1.0 }
        if fit == Fit::Fit { (w / vw).min(h / vh) } else { (w / vw).max(h / vh) }
    }).fold(0.0, f64::max);
    if scale <= 0.0 || scale >= 1.0 { return (info.width, info.height) }
    let r = |v: i32| ((v as f64 * scale / 2.0).ceil() as i32 * 2).clamp(2, v.max(2));
    (r(info.width), r(info.height))
}

/// Frame memory and the state shared with the decoder thread.
pub struct Frames {
    pub memory: Memory,
    pub target: Target,
    pub slots: usize,
    pub total: usize,
    pub sh: Arc<Shared>,
}

pub fn make_frames(cfg: &Config, (w, h): (i32, i32)) -> Result<Frames> {
    let bytes = w as usize * 4 * h as usize;
    let slots = ((640usize << 20) / bytes).clamp(4, 10);
    let total = bytes * slots + 4; // plus one black pixel at the end
    if total > i32::MAX as usize { bail!("the picture is too large") }
    let memory = Memory::new(total)?;
    let base = memory.base;
    let sh = Arc::new(Shared {
        q: Mutex::new(Queue { free: (0..slots).rev().collect(), ready: Default::default() }),
        cv: Condvar::new(),
        timeline: Timeline::new(cfg.clock_sync.then(|| crate::nettime::NetClock::start(&cfg.time_server))),
        stop: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        skipped: Default::default(),
        waker: Waker::new()?,
    });
    Ok(Frames { memory, target: Target { base, w, h }, slots, total, sh })
}

/// The newest frame that is due, if any, and how long until the next one.
/// Frames that were overtaken go straight back to the decoder.
pub fn take_due(sh: &Shared, q: &mut Queue, duration_ns: i64, wait: &mut i64) -> Option<usize> {
    let epoch = sh.timeline.epoch.load(SeqCst);
    let now = sh.timeline.now();
    let mut due = None;
    while let Some(r) = q.ready.front() {
        if r.epoch == epoch && r.time > now {
            // Far too early means the PC's clock was set back.
            if r.time - now > 2_000_000_000.max(duration_ns.min(30_000_000_000)) {
                sh.timeline.epoch.fetch_add(1, SeqCst);
            }
            *wait = (*wait).min(r.time - now);
            break;
        }
        let r = q.ready.pop_front().unwrap();
        if r.epoch != epoch {
            q.free.push(r.slot);
        } else if let Some(old) = due.replace(r.slot) {
            q.free.push(old);
            sh.skipped.fetch_add(1, SeqCst);
        }
    }
    due
}

/// Tells the watchdog this process is alive and what it is doing.
#[cfg(unix)]
pub fn heartbeat(b: u8) {
    unsafe { libc::write(1, &b as *const u8 as *const _, 1) };
}

/// Runs until the screen is locked. The return value is the exit code.
#[cfg(unix)]
pub fn run(cfg: &Config, no_lock: bool) -> Result<i32> {
    let dec = Decoder::open(cfg.file.as_deref().context("no file chosen")?)?;
    let locker = Locker::new(cfg.lock_command.clone());
    if !no_lock && !locker.available() {
        bail!("no screen locker was found, so ESC would have nothing to lock with. \
               Set \"lock_command\" in {}", crate::config::path().display());
    }
    let set = |k| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    if set("WAYLAND_DISPLAY") || set("WAYLAND_SOCKET") {
        crate::wayland::run(cfg, no_lock, dec, locker)
    } else if set("DISPLAY") {
        crate::x11::run(cfg, no_lock, dec, locker)
    } else {
        bail!("no graphical desktop found. Start Loopsaver from inside your desktop session")
    }
}

/// Runs until the PC is locked. The return value is the exit code.
#[cfg(windows)]
pub fn run(cfg: &Config, no_lock: bool) -> Result<i32> {
    let dec = Decoder::open(cfg.file.as_deref().context("no file chosen")?)?;
    crate::win32::run(cfg, no_lock, dec)
}
