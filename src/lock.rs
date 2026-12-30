//! Asking the desktop to lock, and checking that it really did.
use crate::decoder::Shared;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use zbus::blocking::{connection::Builder, Connection};

/// (service, object, interface) for desktops with a locker on the session bus.
const LOCKERS: [(&str, &str, &str); 3] = [
    ("org.freedesktop.ScreenSaver", "/ScreenSaver", "org.freedesktop.ScreenSaver"),
    ("org.cinnamon.ScreenSaver", "/org/cinnamon/ScreenSaver", "org.cinnamon.ScreenSaver"),
    ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver", "org.gnome.ScreenSaver"),
];

pub struct Locker {
    session: Option<Connection>,
    system: Option<Connection>,
    command: Option<String>,
}

impl Locker {
    pub fn new(command: Option<String>) -> Locker {
        let t = Duration::from_secs(3);
        Locker {
            session: Builder::session().and_then(|b| b.method_timeout(t).build()).ok(),
            system: Builder::system().and_then(|b| b.method_timeout(t).build()).ok(),
            command: command.filter(|c| !c.trim().is_empty()),
        }
    }

    /// Is there something that can lock the screen?
    pub fn available(&self) -> bool {
        self.command.is_some() || LOCKERS.iter().any(|l| self.active(l).is_some())
    }

    fn active(&self, l: &(&str, &str, &str)) -> Option<bool> {
        let c = self.session.as_ref()?;
        let m = c.call_method(Some(l.0), l.1, Some(l.2), "GetActive", &()).ok()?;
        m.body().deserialize().ok()
    }

    pub fn is_locked(&self) -> bool {
        LOCKERS.iter().any(|l| self.active(l) == Some(true)) || self.logind_hint() == Some(true)
    }

    fn logind_session(&self) -> Option<zbus::zvariant::OwnedObjectPath> {
        let c = self.system.as_ref()?;
        const D: &str = "org.freedesktop.login1";
        const P: &str = "/org/freedesktop/login1";
        const I: &str = "org.freedesktop.login1.Manager";
        let path = |r: zbus::Result<zbus::Message>| -> Option<zbus::zvariant::OwnedObjectPath> {
            r.ok()?.body().deserialize().ok()
        };
        if let Ok(id) = std::env::var("XDG_SESSION_ID") {
            if let Some(p) = path(c.call_method(Some(D), P, Some(I), "GetSession", &(id,))) {
                return Some(p);
            }
        }
        // Apps started by the desktop often run outside the login session, so
        // ask for the user's graphical session.
        let uid = unsafe { libc::getuid() };
        let user = path(c.call_method(Some(D), P, Some(I), "GetUser", &(uid,)))?;
        let v: zbus::zvariant::OwnedValue = c
            .call_method(Some(D), &user, Some("org.freedesktop.DBus.Properties"), "Get",
                &("org.freedesktop.login1.User", "Display"))
            .ok()?.body().deserialize().ok()?;
        let (_, p): (String, zbus::zvariant::OwnedObjectPath) = v.try_into().ok()?;
        (p.as_str() != "/").then_some(p)
    }

    fn logind_hint(&self) -> Option<bool> {
        let c = self.system.as_ref()?;
        let p = self.logind_session()?;
        let v: zbus::zvariant::OwnedValue = c
            .call_method(Some("org.freedesktop.login1"), &p, Some("org.freedesktop.DBus.Properties"), "Get",
                &("org.freedesktop.login1.Session", "LockedHint"))
            .ok()?.body().deserialize().ok()?;
        v.try_into().ok()
    }

    /// Lock, and return true only once the lock is confirmed.
    pub fn lock(&self, timeout: Duration) -> bool {
        if self.is_locked() {
            return true;
        }
        if let Some(cmd) = &self.command {
            return run_command(cmd);
        }
        let start = Instant::now();
        // Sent without waiting for a reply: some lockers only answer on unlock.
        if let Some(c) = &self.session {
            for l in &LOCKERS {
                if self.active(l).is_some() {
                    if let Ok(m) = zbus::Message::method_call(l.1, "Lock")
                        .and_then(|b| b.destination(l.0))
                        .and_then(|b| b.interface(l.2))
                        .and_then(|b| {
                            // Cinnamon's version takes a message to display.
                            if l.0.contains("cinnamon") { b.build(&("",)) } else { b.build(&()) }
                        })
                    {
                        let _ = c.send(&m);
                    }
                }
            }
        }
        let mut asked_logind = false;
        while start.elapsed() < timeout {
            std::thread::sleep(Duration::from_millis(60));
            if self.is_locked() {
                return true;
            }
            if !asked_logind && start.elapsed() > Duration::from_millis(1500) {
                asked_logind = true;
                if let (Some(c), Some(p)) = (&self.system, self.logind_session()) {
                    let _ = c.call_method(Some("org.freedesktop.login1"), &p,
                        Some("org.freedesktop.login1.Session"), "Lock", &());
                }
            }
        }
        false
    }

    /// Stop the desktop from blanking or idling. Lasts as long as `self`.
    pub fn inhibit_idle(&self) {
        if let Some(c) = &self.session {
            let _ = c.call_method(Some("org.freedesktop.ScreenSaver"), "/org/freedesktop/ScreenSaver",
                Some("org.freedesktop.ScreenSaver"), "Inhibit", &("loopsaver", "Playing a looping video"));
            // Cinnamon and GNOME: 8 means "don't treat the session as idle".
            let _ = c.call_method(Some("org.gnome.SessionManager"), "/org/gnome/SessionManager",
                Some("org.gnome.SessionManager"), "Inhibit", &("loopsaver", 0u32, "Playing a looping video", 8u32));
        }
    }
}

/// A locker such as swaylock either stays running while locked, or forks and
/// returns success once locked.
fn run_command(cmd: &str) -> bool {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new("sh");
    c.arg("-c").arg(cmd).stdin(Stdio::null()).stdout(Stdio::null());
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let Ok(mut child) = c.spawn() else { return false };
    for _ in 0..15 {
        std::thread::sleep(Duration::from_millis(100));
        if let Ok(Some(st)) = child.try_wait() {
            return st.success();
        }
    }
    true
}

/// When the PC is about to sleep, hold it off just long enough to lock.
pub fn lock_before_sleep() {
    std::thread::spawn(|| -> zbus::Result<()> {
        const D: &str = "org.freedesktop.login1";
        const P: &str = "/org/freedesktop/login1";
        const I: &str = "org.freedesktop.login1.Manager";
        let c = Connection::system()?;
        let delay = c.call_method(Some(D), P, Some(I), "Inhibit",
            &("sleep", "loopsaver", "Lock the screen first", "delay"));
        // Held until this process exits, which is right after the lock.
        let _hold: Option<zbus::zvariant::OwnedFd> = delay.ok().and_then(|m| m.body().deserialize().ok());
        let proxy = zbus::blocking::Proxy::new(&c, D, P, I)?;
        for m in proxy.receive_signal("PrepareForSleep")? {
            if m.body().deserialize::<bool>() == Ok(true) {
                crate::player::TERMINATE.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        Ok(())
    });
}

/// Lock requests run on their own thread so playback never stalls.
/// Send to ask; each reply says whether the lock was confirmed.
pub fn start_locker(locker: Locker, no_lock: bool, sh: Arc<Shared>) -> (mpsc::Sender<()>, mpsc::Receiver<bool>) {
    let (ask, asked) = mpsc::channel::<()>();
    let (tell, told) = mpsc::channel::<bool>();
    std::thread::spawn(move || {
        if no_lock {
            while asked.recv().is_ok() { let _ = tell.send(true); sh.wake(); }
            return;
        }
        locker.inhibit_idle();
        lock_before_sleep();
        loop {
            let r = match asked.recv_timeout(Duration::from_secs(1)) {
                Ok(()) => locker.lock(Duration::from_secs(8)),
                // Locked some other way: same as ESC.
                Err(mpsc::RecvTimeoutError::Timeout) if locker.is_locked() => true,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return,
            };
            if tell.send(r).is_err() { return }
            sh.wake();
        }
    });
    (ask, told)
}
