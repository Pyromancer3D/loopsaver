//! Safe wrapper for the C shim, plus the thread that keeps frames ready.
use crate::nettime::NetClock;
use crate::sys::{self, mono, Waker};
use anyhow::{bail, Result};
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, CStr, CString};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[repr(C)]
struct Raw {
    _p: [u8; 0],
}
#[repr(C)]
#[derive(Clone, Copy)]
struct RawInfo {
    width: c_int,
    height: c_int,
    aspect: f64,
    rotation: c_int,
    duration_ns: i64,
    fps: f64,
    codec: [c_char; 32],
}
extern "C" {
    fn ls_open(path: *const c_char, err: *mut c_char, len: c_int) -> *mut Raw;
    fn ls_close(d: *mut Raw);
    fn ls_info(d: *mut Raw, o: *mut RawInfo);
    fn ls_next(d: *mut Raw, pts: *mut i64, len: *mut i64) -> c_int;
    fn ls_seek(d: *mut Raw, pos: i64) -> c_int;
    fn ls_convert(d: *mut Raw, dst: *mut u8, stride: c_int, w: c_int, h: c_int) -> c_int;
}

#[derive(Clone, Debug)]
pub struct Info {
    pub width: i32,
    pub height: i32,
    pub aspect: f64,
    pub rotation: i32,
    pub duration_ns: i64,
    pub fps: f64,
    pub codec: String,
}

pub struct Decoder(*mut Raw);
unsafe impl Send for Decoder {}
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { ls_close(self.0) }
    }
}

impl Decoder {
    pub fn open(path: &Path) -> Result<Decoder> {
        if !path.is_file() {
            bail!("{} isn't a file I can open", path.display());
        }
        // "file:" keeps names containing ':' from being read as a protocol.
        let mut p = b"file:".to_vec();
        p.extend_from_slice(&sys::path_bytes(path)?);
        let c = CString::new(p)?;
        let mut err = [0 as c_char; 128];
        let d = unsafe { ls_open(c.as_ptr(), err.as_mut_ptr(), 128) };
        if d.is_null() {
            let m = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
            bail!("can't play {}: {m}", path.display());
        }
        let d = Decoder(d);
        let i = d.info();
        if i.width <= 0 || i.height <= 0 {
            bail!("can't play {}: no picture size found", path.display());
        }
        Ok(d)
    }
    pub fn info(&self) -> Info {
        unsafe {
            let mut r: RawInfo = std::mem::zeroed();
            ls_info(self.0, &mut r);
            Info {
                width: r.width,
                height: r.height,
                aspect: r.aspect,
                rotation: r.rotation,
                duration_ns: r.duration_ns,
                fps: r.fps,
                codec: CStr::from_ptr(r.codec.as_ptr()).to_string_lossy().into_owned(),
            }
        }
    }
    fn next(&mut self) -> Result<Option<(i64, i64)>, i32> {
        let (mut p, mut l) = (0, 0);
        match unsafe { ls_next(self.0, &mut p, &mut l) } {
            1 => Ok(Some((p, l))),
            0 => Ok(None),
            e => Err(e),
        }
    }
}

/// Maps "now" to a position on an endless timeline made of repeated loops.
pub struct Timeline {
    clock: Option<Arc<NetClock>>,
    t0: AtomicI64,
    pub epoch: AtomicU64,
}
impl Timeline {
    /// With a clock, the position follows the time of day.
    pub fn new(clock: Option<Arc<NetClock>>) -> Self {
        Timeline { clock, t0: AtomicI64::new(mono()), epoch: AtomicU64::new(1) }
    }
    pub fn now(&self) -> i64 {
        let Some(c) = &self.clock else { return mono() - self.t0.load(SeqCst) };
        let (now, jumped) = c.now();
        if jumped {
            self.epoch.fetch_add(1, SeqCst);
        }
        now
    }
    /// From the first frame, or back onto the shared clock position.
    pub fn restart(&self) {
        if let Some(c) = &self.clock {
            c.settle();
        }
        self.t0.store(mono(), SeqCst);
        self.epoch.fetch_add(1, SeqCst);
    }
}

pub struct Ready {
    pub slot: usize,
    pub time: i64,
    pub epoch: u64,
}
#[derive(Default)]
pub struct Queue {
    pub free: Vec<usize>,
    pub ready: VecDeque<Ready>,
}
pub struct Shared {
    pub q: Mutex<Queue>,
    pub cv: Condvar,
    pub timeline: Timeline,
    pub stop: AtomicBool,
    pub failed: AtomicBool,
    pub skipped: AtomicU64,
    pub waker: Waker,
}
impl Shared {
    pub fn wake(&self) {
        self.waker.wake();
    }
}

#[derive(Clone, Copy)]
pub struct Target {
    pub base: *mut u8,
    pub w: i32,
    pub h: i32,
}
unsafe impl Send for Target {}
impl Target {
    pub fn slot_bytes(&self) -> usize {
        self.w as usize * 4 * self.h as usize
    }
}

pub fn spawn(dec: Decoder, sh: Arc<Shared>, tgt: Target) {
    std::thread::Builder::new()
        .name("decode".into())
        .spawn(move || {
            run(dec, &sh, tgt);
            sh.wake();
        })
        .expect("start decoder thread");
}

const SEC: i64 = 1_000_000_000;

fn run(mut dec: Decoder, sh: &Shared, tgt: Target) {
    let tgt = tgt;
    let dur = dec.info().duration_ns.max(1);
    let mut epoch = 0;
    let mut base = 0i64;
    let mut chasing = false; // decoding forward from a keyframe to the wanted spot
    let mut last_resync = 0i64;
    let mut last_out = 0i64;
    let mut frames = 0u64; // since the last seek
    let mut from_start = false;
    let mut errors = 0;
    let mut behind = false;

    while !sh.stop.load(SeqCst) {
        let e = sh.timeline.epoch.load(SeqCst);
        if e != epoch || behind {
            epoch = e;
            behind = false;
            let now = sh.timeline.now();
            let pos = now.rem_euclid(dur);
            base = now - pos;
            from_start = pos < SEC / 20;
            let r = unsafe { ls_seek(dec.0, if from_start { 0 } else { pos }) };
            if r < 0 {
                errors += 1;
            }
            chasing = !from_start;
            last_resync = mono();
            frames = 0;
        }
        if errors > 20 {
            eprintln!("loopsaver: the file can no longer be decoded");
            sh.failed.store(true, SeqCst);
            return;
        }
        let (pts, len) = match dec.next() {
            Ok(Some(f)) => f,
            Err(_) => {
                errors += 1;
                std::thread::sleep(Duration::from_millis(50));
                behind = true; // rejoin at wherever playback should be by now
                continue;
            }
            Ok(None) => {
                if frames == 0 {
                    errors += 1;
                    std::thread::sleep(Duration::from_millis(50));
                } else if frames == 1 && from_start {
                    // A still picture: nothing more to do until BACKSPACE.
                    while !sh.stop.load(SeqCst) && sh.timeline.epoch.load(SeqCst) == epoch {
                        let q = sh.q.lock().unwrap();
                        let _ = sh.cv.wait_timeout(q, Duration::from_millis(100)).unwrap();
                    }
                    continue;
                }
                base += dur;
                if unsafe { ls_seek(dec.0, 0) } < 0 {
                    errors += 1;
                }
                frames = 0;
                from_start = true;
                chasing = false;
                continue;
            }
        };
        frames += 1;
        let time = base + pts.max(0);
        let late = sh.timeline.now() - (time + len);
        if late > 0 && frames > 1 {
            if late > 3 * SEC && !chasing && mono() - last_resync > 5 * SEC {
                behind = true; // slow disk or CPU, or the clock was changed: jump ahead
                continue;
            }
            if chasing || mono() - last_out < SEC / 4 {
                if !chasing {
                    sh.skipped.fetch_add(1, SeqCst);
                }
                continue;
            }
        }
        chasing = false;

        // Wait for somewhere to put it.
        let slot = {
            let mut q = sh.q.lock().unwrap();
            loop {
                if sh.stop.load(SeqCst) {
                    return;
                }
                if sh.timeline.epoch.load(SeqCst) != epoch {
                    break None;
                }
                if let Some(s) = q.free.pop() {
                    break Some(s);
                }
                q = sh.cv.wait_timeout(q, Duration::from_millis(100)).unwrap().0;
            }
        };
        let Some(slot) = slot else { continue };
        let r = unsafe {
            ls_convert(dec.0, tgt.base.add(slot * tgt.slot_bytes()), tgt.w * 4, tgt.w, tgt.h)
        };
        let mut q = sh.q.lock().unwrap();
        if r < 0 {
            errors += 1;
            q.free.push(slot);
            continue;
        }
        errors = 0;
        last_out = mono();
        q.ready.push_back(Ready { slot, time, epoch });
        drop(q);
        sh.wake();
    }
}
