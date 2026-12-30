//! Swallows keyboard and mouse input while the video plays, except for ESC and
//! BACKSPACE. Windows removes the hooks by itself if this program ends.
use super::{wake, ESC, RESTART};
use anyhow::{bail, Result};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::channel;
use windows::core::{s, w, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL};
use windows::Win32::Storage::EnhancedStorage::PKEY_EdgeGesture_DisableTouchWhenFullscreen;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Marks input made by this program itself, which must get through.
const OURS: usize = 0x4C6F_6F70;
static BACKSPACE_HELD: AtomicBool = AtomicBool::new(false);

extern "system" fn on_key(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code != HC_ACTION as i32 {
        return unsafe { CallNextHookEx(None, code, wp, lp) };
    }
    let k = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
    let released = k.flags.contains(LLKHF_UP);
    let key = VIRTUAL_KEY(k.vkCode as u16);
    if key == VK_ESCAPE && !released {
        ESC.store(true, SeqCst);
        wake();
    } else if key == VK_BACK && !BACKSPACE_HELD.swap(!released, SeqCst) && !released {
        RESTART.store(true, SeqCst);
        wake();
    }
    // A key that was already down when playback began, such as the shortcut that
    // started it, must be seen going up or Windows would think it is stuck.
    if released && unsafe { GetAsyncKeyState(k.vkCode as i32) } < 0 {
        return unsafe { CallNextHookEx(None, code, wp, lp) };
    }
    LRESULT(1)
}

extern "system" fn on_mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ours = code == HC_ACTION as i32 && unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) }.dwExtraInfo == OURS;
    // Releases are let through for the same reason as above.
    let release = matches!(wp.0 as u32, WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP);
    if code != HC_ACTION as i32 || ours || release {
        return unsafe { CallNextHookEx(None, code, wp, lp) };
    }
    LRESULT(1) // movement too, so the pointer stays put
}

fn hook() -> windows::core::Result<[HHOOK; 2]> {
    unsafe {
        let me = Some(GetModuleHandleW(None)?.into());
        let k = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), me, 0)?;
        match SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), me, 0) {
            Ok(m) => Ok([k, m]),
            Err(e) => {
                let _ = UnhookWindowsHookEx(k);
                Err(e)
            }
        }
    }
}

/// Start blocking. Runs on its own thread because Windows drops hooks that
/// answer slowly.
pub fn block() -> Result<()> {
    let (tell, told) = channel();
    std::thread::Builder::new().name("input".into()).spawn(move || unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        let mut hooks = match hook() {
            Ok(h) => h,
            Err(e) => {
                let _ = tell.send(Err(e));
                return;
            }
        };
        let _ = tell.send(Ok(()));
        SetTimer(None, 0, 3000, None);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            if m.message == WM_TIMER {
                // Windows can drop a hook without saying so, for instance after
                // a stall. Renewing also keeps it ahead of other programs' hooks.
                if let Ok(new) = hook() {
                    for h in std::mem::replace(&mut hooks, new) {
                        let _ = UnhookWindowsHookEx(h);
                    }
                }
            }
            DispatchMessageW(&m);
        }
    })?;
    match told.recv() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => bail!("Windows wouldn't let the player block the keyboard and mouse: {e}"),
        Err(_) => bail!("the input thread stopped"),
    }
}

/// Turn off edge swipes and touch ripples over a cover window.
pub fn quiet_touch(win: HWND) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if let Ok(s) = SHGetPropertyStoreForWindow::<IPropertyStore>(win) {
            let _ = s.SetValue(&PKEY_EdgeGesture_DisableTouchWhenFullscreen, &PROPVARIANT::from(true));
            let _ = s.Commit();
        }
        // Wine, used for automated tests, lacks the rest of this.
        if GetModuleHandleW(w!("ntdll")).is_ok_and(|m| GetProcAddress(m, s!("wine_get_version")).is_some()) { return }
        let off = BOOL(0);
        for f in [FEEDBACK_TOUCH_CONTACTVISUALIZATION, FEEDBACK_TOUCH_TAP, FEEDBACK_TOUCH_DOUBLETAP,
            FEEDBACK_TOUCH_PRESSANDHOLD, FEEDBACK_TOUCH_RIGHTTAP, FEEDBACK_GESTURE_PRESSANDTAP,
            FEEDBACK_PEN_BARRELVISUALIZATION, FEEDBACK_PEN_TAP, FEEDBACK_PEN_DOUBLETAP,
            FEEDBACK_PEN_PRESSANDHOLD, FEEDBACK_PEN_RIGHTTAP] {
            let _ = SetWindowFeedbackSetting(win, f, 0, size_of::<BOOL>() as u32, Some(&off as *const _ as *const _));
        }
        // No press-and-hold ring or flicks from a pen or finger.
        let _ = SetPropW(win, w!("MicrosoftTabletPenServiceProperty"), Some(HANDLE(0x0001_0009 as *mut _)));
    }
}

/// Bring a window to the front. Windows only allows this for a program that has
/// just had input, so send it an empty mouse event first.
pub fn take_focus(win: HWND) {
    unsafe {
        if GetForegroundWindow() == win { return }
        let mut i = INPUT { r#type: INPUT_MOUSE, ..Default::default() };
        i.Anonymous.mi.dwExtraInfo = OURS;
        SendInput(&[i], size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(win);
    }
}
