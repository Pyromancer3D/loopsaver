//! The clock that clock sync follows. It asks an internet time server and never
//! touches the PC's own clock. Until a server answers it uses the PC's clock,
//! without saying so, and it keeps trying quietly in the background.
use crate::sys::uptime;
use anyhow::{bail, Context, Result};
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SEC: i64 = 1_000_000_000;
/// Corrections up to this size are eased in; larger ones jump.
const EASE: i64 = 2 * SEC;
/// How long the first frame may wait for an answer.
const FIRST_WAIT: Duration = Duration::from_millis(300);

/// The PC's own time of day, in nanoseconds since 1970.
pub fn pc_clock() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as i64).unwrap_or(0)
}

#[derive(Default)]
struct State {
    /// Internet time minus uptime, once known.
    target: Option<i64>,
    /// What is applied right now, moving towards `target`.
    applied: i64,
    last: i64,
    /// Playback has begun, so changes would be visible.
    running: bool,
}

impl State {
    fn set(&mut self, target: i64, up: i64, pc: i64) {
        if self.target.is_none() {
            self.applied = if self.running { pc - up } else { target };
            self.last = up;
        }
        self.target = Some(target);
    }
    fn now(&mut self, up: i64, pc: i64) -> (i64, bool) {
        self.running = true;
        let Some(target) = self.target else { return (pc, false) };
        // Run up to 10% fast or slow until the difference is gone.
        let most = ((up - self.last) / 10).max(0);
        self.last = self.last.max(up);
        let gap = target - self.applied;
        let jump = gap.abs() > EASE;
        self.applied += if jump { gap } else { gap.clamp(-most, most) };
        (up + self.applied, jump)
    }
}

#[derive(Default)]
pub struct NetClock {
    state: Mutex<State>,
    answered: Condvar,
}

impl NetClock {
    pub fn start(server: &str) -> Arc<NetClock> {
        let c = Arc::new(NetClock::default());
        let (me, server) = (c.clone(), server.to_string());
        std::thread::spawn(move || me.keep_time(&server));
        let s = c.state.lock().unwrap();
        drop(c.answered.wait_timeout_while(s, FIRST_WAIT, |s| s.target.is_none()));
        c
    }

    /// The time now, and whether it just jumped.
    pub fn now(&self) -> (i64, bool) {
        self.state.lock().unwrap().now(uptime(), pc_clock())
    }

    /// Apply any remaining correction at once.
    pub fn settle(&self) {
        let mut s = self.state.lock().unwrap();
        if let Some(t) = s.target {
            s.applied = t;
        }
    }

    fn set(&self, target: i64) {
        self.state.lock().unwrap().set(target, uptime(), pc_clock());
        self.answered.notify_all();
    }

    fn keep_time(&self, server: &str) {
        let mut wait = 15;
        loop {
            // Use the first answer immediately, then refine it.
            match ask(server).map(|first| {
                self.set(first.offset);
                best(server, first)
            }) {
                Ok(a) => {
                    self.set(a.offset);
                    if std::env::var_os("LOOPSAVER_DEBUG").is_some() {
                        eprintln!("internet time: PC clock is {:+.1} ms, reply took {:.1} ms",
                            (pc_clock() - uptime() - a.offset) as f64 / 1e6, a.trip as f64 / 1e6);
                    }
                    wait = 600;
                }
                Err(e) => {
                    if std::env::var_os("LOOPSAVER_DEBUG").is_some() {
                        eprintln!("internet time unavailable: {e:#}");
                    }
                    wait = (wait * 2).min(600);
                }
            }
            std::thread::sleep(Duration::from_secs(wait));
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Answer {
    /// Internet time minus uptime.
    pub offset: i64,
    /// Round trip. The offset can be wrong by at most half of this.
    pub trip: i64,
}

/// Of several answers, the quickest is the most accurate.
fn best(server: &str, first: Answer) -> Answer {
    let mut a = first;
    for _ in 0..4 {
        std::thread::sleep(Duration::from_millis(250));
        if let Ok(b) = ask(server) {
            if b.trip < a.trip { a = b }
        }
    }
    a
}

/// One check, for `--check-time`.
pub fn check(server: &str) -> Result<Answer> {
    Ok(best(server, ask(server)?))
}

fn ask(server: &str) -> Result<Answer> {
    let addrs: Vec<SocketAddr> = if server.contains(':') { server.to_socket_addrs() } else { (server, 123).to_socket_addrs() }
        .with_context(|| format!("can't find {server}"))?.collect();
    let mut last = anyhow::anyhow!("{server} has no address");
    // IPv4 first: it is the likelier of the two to get through.
    for a in addrs.iter().filter(|a| a.is_ipv4()).take(2).chain(addrs.iter().filter(|a| a.is_ipv6()).take(1)) {
        match ask_addr(*a) {
            Ok(r) => return Ok(r),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn ask_addr(addr: SocketAddr) -> Result<Answer> {
    let sock = UdpSocket::bind(if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
    sock.connect(addr)?;
    sock.set_read_timeout(Some(Duration::from_secs(1)))?;
    // A random stamp shows that the reply answers this question. Servers only
    // echo it, so it needn't reveal the PC's time.
    let stamp = {
        use std::hash::{BuildHasher, Hasher};
        std::collections::hash_map::RandomState::new().build_hasher().finish().to_be_bytes()
    };
    let mut q = [0u8; 48];
    q[0] = 0x23; // version 4, client
    q[40..48].copy_from_slice(&stamp);
    let sent = uptime();
    sock.send(&q)?;
    let mut r = [0u8; 512];
    loop {
        let n = sock.recv(&mut r).map_err(|_| anyhow::anyhow!("no answer"))?;
        let got = uptime();
        if got - sent > SEC { bail!("no answer in time") }
        if n < 48 || r[24..32] != stamp { continue } // not a reply to us
        return parse(&r[..48], sent, got);
    }
}

fn parse(r: &[u8], sent: i64, got: i64) -> Result<Answer> {
    let (leap, mode, stratum) = (r[0] >> 6, r[0] & 7, r[1]);
    if mode != 4 || leap == 3 || !(1..=15).contains(&stratum) {
        bail!("the time server isn't giving out time right now");
    }
    let (received, replied) = (stamp_to_unix(&r[32..40]), stamp_to_unix(&r[40..48]));
    let trip = (got - sent) - (replied - received);
    if replied < received || trip < 0 { bail!("the time server gave a nonsensical answer") }
    let offset = ((received - sent) + (replied - got)) / 2;
    Ok(Answer { offset, trip })
}

fn stamp_to_unix(b: &[u8]) -> i64 {
    let s = u32::from_be_bytes(b[..4].try_into().unwrap()) as i64;
    let f = u32::from_be_bytes(b[4..8].try_into().unwrap()) as i64;
    // The format counts from 1900 and wraps in 2036.
    let s = if s < 1 << 31 { s + (1 << 32) } else { s };
    (s - 2_208_988_800) * SEC + ((f * SEC) >> 32)
}

#[cfg(test)]
mod tests {
    use super::*;
    const T: i64 = 1_800_000_000 * SEC;

    #[test]
    fn uses_pc_clock_until_answered() {
        let mut s = State::default();
        assert_eq!(s.now(5, T), (T, false));
    }
    #[test]
    fn answer_before_playback_applies_at_once() {
        let mut s = State::default();
        s.set(T, 0, T + SEC);
        assert_eq!(s.now(10, T + SEC), (T + 10, false));
    }
    #[test]
    fn small_correction_is_eased_and_never_goes_backwards() {
        for error in [SEC, -SEC] {
            let mut s = State::default();
            s.now(0, T + error);
            s.set(T, 0, T + error);
            let mut prev = T + error;
            for i in 1..=1100 {
                let up = i * SEC / 100;
                let (n, jumped) = s.now(up, 0);
                assert!(!jumped && n > prev);
                assert!((n - prev - SEC / 100).abs() <= SEC / 1000);
                prev = n;
            }
            assert_eq!(prev, T + 11 * SEC);
        }
    }
    #[test]
    fn large_correction_jumps_once() {
        let mut s = State::default();
        s.now(0, T + 60 * SEC);
        s.set(T, 0, T + 60 * SEC);
        assert_eq!(s.now(1, 0), (T + 1, true));
        assert_eq!(s.now(2, 0), (T + 2, false));
    }
    #[test]
    fn reads_time_stamps() {
        let at = |s: u32, f: u32| stamp_to_unix(&[s.to_be_bytes(), f.to_be_bytes()].concat());
        assert_eq!(at(2_208_988_800, 0), 0);
        assert_eq!(at(3_900_000_000, 1 << 31), 1_691_011_200 * SEC + SEC / 2);
        assert_eq!(at(0, 0), 2_085_978_496 * SEC); // the 2036 wrap
    }
    #[test]
    fn rejects_unsynchronised_servers() {
        let mut r = [0u8; 48];
        r[0] = 0xE4;
        r[1] = 2;
        assert!(parse(&r, 0, 1).is_err());
        r[0] = 0x24;
        r[1] = 0;
        assert!(parse(&r, 0, 1).is_err());
    }
}
