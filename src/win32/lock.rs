//! Locking Windows and knowing when it is locked.
use super::wake;
use crate::player::TERMINATE;
use anyhow::{bail, Result};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};
use windows::core::{w, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::*;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
use windows::Win32::System::RemoteDesktop::*;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Set once Windows reports that the PC is locked, however that came about.
pub static LOCKED: AtomicBool = AtomicBool::new(false);
/// A lock is wanted, so check for it often.
pub static WAITING: AtomicBool = AtomicBool::new(false);

/// Has locking been switched off by a system setting?
pub fn available() -> bool {
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().all(|root| {
        let (mut v, mut n) = (0u32, 4u32);
        let r = unsafe {
            RegGetValueW(root, w!("Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\System"),
                w!("DisableLockWorkstation"), RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as *mut _), Some(&mut n))
        };
        r != ERROR_SUCCESS || v == 0
    })
}

/// Ask Windows whether the PC is locked. None if it won't say.
fn query() -> Option<bool> {
    unsafe {
        let (mut p, mut n) = (PWSTR::null(), 0u32);
        WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut p, &mut n).ok()?;
        let locked = (!p.is_null() && n as usize >= size_of::<WTSINFOEXW>()).then(|| {
            let i = &*(p.0 as *const WTSINFOEXW);
            (i.Level == 1).then(|| i.Data.WTSInfoExLevel1.SessionFlags)
        }).flatten();
        WTSFreeMemory(p.0 as *mut _);
        match locked? as u32 {
            WTS_SESSIONSTATE_LOCK => Some(true),
            WTS_SESSIONSTATE_UNLOCK => Some(false),
            _ => None,
        }
    }
}

pub fn request() {
    if let Err(e) = unsafe { LockWorkStation() } {
        eprintln!("loopsaver: Windows refused to lock: {e}");
    }
}

/// For the watchdog, which has no window: lock and wait for it to take hold.
pub fn lock_and_wait() -> bool {
    if query().is_none() {
        // No way to check, so ask once. Repeating could lock out someone who
        // has already signed back in.
        let ok = unsafe { LockWorkStation() }.is_ok();
        std::thread::sleep(Duration::from_secs(2));
        return ok;
    }
    let start = Instant::now();
    let mut asked: Option<Instant> = None;
    while start.elapsed() < Duration::from_secs(10) {
        if query() == Some(true) { return true }
        if asked.is_none_or(|a| a.elapsed() > Duration::from_secs(2)) {
            request();
            asked = Some(Instant::now());
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    false
}

extern "system" fn on_event(win: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_WTSSESSION_CHANGE if wp.0 as u32 == WTS_SESSION_LOCK => LOCKED.store(true, SeqCst),
        WM_POWERBROADCAST => {
            let screen_off = wp.0 as u32 == PBT_POWERSETTINGCHANGE && lp.0 != 0 && {
                let s = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
                s.PowerSetting == GUID_CONSOLE_DISPLAY_STATE && s.Data[0] == 0
            };
            // Going to sleep. Newer laptops may only report the screen going off.
            // Playback keeps the screen on, so that can't be ordinary idling.
            if screen_off || wp.0 as u32 == PBT_APMSUSPEND {
                TERMINATE.store(true, SeqCst);
                if WATCH_SLEEP.load(SeqCst) { request() } // no time to lose
            }
            return LRESULT(1);
        }
        WM_ENDSESSION if wp.0 != 0 => {
            // Signing out or shutting down.
            super::heartbeat(b'D');
            super::quit(crate::player::EXIT_DONE)
        }
        _ => return unsafe { DefWindowProcW(win, msg, wp, lp) },
    }
    LRESULT(0)
}
static WATCH_SLEEP: AtomicBool = AtomicBool::new(false);

/// Listen for locking, sleep and sign-out through a window that is never shown.
pub fn listen(no_lock: bool) -> Result<()> {
    WATCH_SLEEP.store(!no_lock, SeqCst);
    unsafe {
        let me = GetModuleHandleW(None)?;
        let class = w!("LoopsaverEvents");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(on_event), hInstance: me.into(), lpszClassName: class, ..Default::default() });
        let win = CreateWindowExW(WS_EX_TOOLWINDOW, class, w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(me.into()), None)?;
        let notified = WTSRegisterSessionNotification(win, NOTIFY_FOR_THIS_SESSION).is_ok();
        let _ = RegisterPowerSettingNotification(win.into(), &GUID_CONSOLE_DISPLAY_STATE, DEVICE_NOTIFY_WINDOW_HANDLE);
        // Double-check by asking, unless the answer is plainly wrong right now.
        let can_ask = query() == Some(false);
        if !no_lock && !notified && !can_ask {
            bail!("Windows won't report when the PC is locked, so ESC couldn't work safely");
        }
        if can_ask {
            std::thread::spawn(|| loop {
                std::thread::sleep(Duration::from_millis(if WAITING.load(SeqCst) { 60 } else { 1000 }));
                if query() == Some(true) {
                    LOCKED.store(true, SeqCst);
                    wake();
                }
            });
        }
    }
    Ok(())
}
