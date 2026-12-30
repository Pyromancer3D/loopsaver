//! Runs the player as a child process and watches its heartbeat. If it dies or
//! stops responding while covering the screen, lock the PC, then clean up.
use super::lock;
use crate::player::{EXIT_DONE, EXIT_NOT_STARTED};
use anyhow::{Context, Result};
use std::ffi::OsString;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::Duration;

const FREEZE_MS: u64 = 6000;
const TICK_MS: u64 = 250;

fn lock_hard() {
    if !lock::lock_and_wait() {
        eprintln!("loopsaver: WARNING: couldn't confirm that the PC locked");
    }
}

pub fn run(args: &[OsString], no_lock: bool) -> Result<i32> {
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--player-process").args(args)
        .stdin(Stdio::null()).stdout(Stdio::piped())
        .spawn().context("can't start the player")?;
    super::allow_to_front(child.id());
    let mut out = child.stdout.take().context("no pipe")?;
    let (tell, told) = channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 64];
        while let Ok(n @ 1..) = out.read(&mut buf) {
            if tell.send((buf[..n].contains(&b'C'), buf[..n].contains(&b'D'))).is_err() { return }
        }
    });
    let (mut covering, mut finished, mut quiet) = (false, false, 0);
    loop {
        match told.recv_timeout(Duration::from_millis(TICK_MS)) {
            Ok((c, d)) => {
                covering |= c;
                finished |= d;
                quiet = 0;
            }
            // Counted in ticks, so time spent asleep doesn't look like a freeze.
            Err(RecvTimeoutError::Timeout) => {
                quiet += TICK_MS;
                if quiet >= FREEZE_MS {
                    eprintln!("loopsaver: the player stopped responding, locking and closing it");
                    if covering && !no_lock { lock_hard() }
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(1);
                }
            }
            Err(RecvTimeoutError::Disconnected) => break, // the player is gone
        }
    }
    match child.wait()?.code() {
        // The exit code alone isn't proof: a program that is killed can have any.
        Some(EXIT_DONE) if finished => Ok(0),
        Some(EXIT_NOT_STARTED) if !covering => Ok(EXIT_NOT_STARTED),
        _ => {
            eprintln!("loopsaver: the player ended unexpectedly");
            if covering && !no_lock { lock_hard() }
            Ok(1)
        }
    }
}
