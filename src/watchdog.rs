//! Runs the player as a child process and watches its heartbeat. If it dies or
//! stops responding while covering the screen, lock the PC first, then clean up.
use crate::lock::Locker;
use crate::player::{EXIT_DONE, EXIT_NOT_STARTED, TERMINATE};
use anyhow::{Context, Result};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

const FREEZE_MS: i32 = 6000;

pub fn single_instance() -> Result<Option<File>> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
    let f = File::create(std::path::Path::new(&dir).join("loopsaver.lock")).context("can't create the run lock")?;
    let ok = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    Ok(ok.then_some(f))
}

fn lock_hard(command: Option<String>) {
    for _ in 0..3 {
        if Locker::new(command.clone()).lock(Duration::from_secs(5)) {
            return;
        }
    }
    eprintln!("loopsaver: WARNING: couldn't confirm that the screen locked");
}

pub fn run(args: &[std::ffi::OsString], lock_command: Option<String>, no_lock: bool) -> Result<i32> {
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("--player-process").args(args).stdin(Stdio::null()).stdout(Stdio::piped());
    unsafe {
        cmd.pre_exec(|| {
            // If the watchdog itself is killed, the player locks and exits.
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let mut child = cmd.spawn().context("can't start the player")?;
    let out = child.stdout.take().unwrap();
    let (mut covering, mut forwarded, mut x11) = (false, false, false);
    let mut idle_ms = 0;
    loop {
        let mut p = libc::pollfd { fd: out.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let n = unsafe { libc::poll(&mut p, 1, 250) };
        if TERMINATE.load(SeqCst) && !forwarded {
            forwarded = true;
            unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        }
        if n > 0 {
            let mut buf = [0u8; 64];
            let r = unsafe { libc::read(out.as_raw_fd(), buf.as_mut_ptr() as *mut _, buf.len()) };
            if r <= 0 {
                break; // the player is gone
            }
            covering |= buf[..r as usize].contains(&b'C');
            x11 |= buf[..r as usize].contains(&b'X');
            idle_ms = 0;
        } else if n == 0 {
            idle_ms += 250;
            if idle_ms >= FREEZE_MS {
                eprintln!("loopsaver: the player stopped responding, locking and closing it");
                if x11 {
                    // A frozen X11 player still holds the keyboard, and the
                    // locker can't start until that is released.
                    let _ = child.kill();
                }
                if covering && !no_lock {
                    lock_hard(lock_command);
                }
                let _ = child.kill();
                let _ = child.wait();
                return Ok(1);
            }
        }
    }
    let code = child.wait()?.code();
    match code {
        Some(EXIT_DONE) => Ok(0),
        Some(EXIT_NOT_STARTED) if !covering => Ok(EXIT_NOT_STARTED),
        _ => {
            eprintln!("loopsaver: the player ended unexpectedly");
            if covering && !no_lock {
                lock_hard(lock_command);
            }
            Ok(1)
        }
    }
}
