//! The full-screen player for X11 desktops such as Cinnamon. One window covers
//! the whole desktop and each frame is drawn once per display.
use crate::config::Config;
use crate::decoder::{self, Decoder, Info};
use crate::lock::{start_locker, Locker};
use crate::player::{frame_size, heartbeat, layout, make_frames, take_due, EXIT_DONE, TERMINATE};
use crate::sys::mono;
use anyhow::{anyhow, bail, Context, Result};
use std::os::fd::AsRawFd;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::render::{self, ConnectionExt as _, Transform};
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

// X11 key codes are the hardware codes plus 8.
const KEY_ESC: u8 = 9;
const KEY_BACKSPACE: u8 = 22;

#[derive(Clone, Copy, PartialEq, Debug)]
struct Display {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

fn displays(c: &RustConnection, root: Window) -> Result<(u16, u16, Vec<Display>)> {
    let g = c.get_geometry(root)?.reply()?;
    let mut v: Vec<Display> = c.randr_get_monitors(root, true)?.reply()
        .map(|r| r.monitors.iter()
            .map(|m| Display { x: m.x as i32, y: m.y as i32, w: m.width as i32, h: m.height as i32 })
            .filter(|d| d.w > 0 && d.h > 0).collect())
        .unwrap_or_default();
    if v.is_empty() {
        v.push(Display { x: 0, y: 0, w: g.width as i32, h: g.height as i32 });
    }
    // Mirrored displays share an area; draw it once.
    v.dedup();
    Ok((g.width, g.height, v))
}

/// Take the keyboard and mouse. Fails while something else, such as an open
/// menu or a held hotkey, has them. The pointer is held inside `pin`, a single
/// pixel, so "shake to find the cursor" add-ons never see it move.
fn grab(c: &RustConnection, win: Window, pin: Window, cursor: Cursor) -> Result<bool> {
    let k = c.grab_keyboard(false, win, x11rb::CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)?.reply()?;
    let ev = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE;
    let p = c.grab_pointer(false, win, ev, GrabMode::ASYNC, GrabMode::ASYNC, pin, cursor, x11rb::CURRENT_TIME)?.reply()?;
    let ok = k.status == GrabStatus::SUCCESS && p.status == GrabStatus::SUCCESS;
    if !ok { release(c)? }
    Ok(ok)
}

fn release(c: &RustConnection) -> Result<()> {
    c.ungrab_keyboard(x11rb::CURRENT_TIME)?;
    c.ungrab_pointer(x11rb::CURRENT_TIME)?;
    c.sync()?;
    Ok(())
}

/// Maps a pixel of the drawn picture back to a pixel of the stored frame,
/// covering scaling, cropping and rotation in one step.
fn transform(info: &Info, (pw, ph): (i32, i32), (vw, vh): (i32, i32), crop: (f64, f64, f64, f64)) -> Transform {
    let (sx, sy) = (crop.2 / vw as f64, crop.3 / vh as f64);
    let (pw, ph) = (pw as f64, ph as f64);
    // First u = sx*x + crop.0 and v = sy*y + crop.1, then undo the rotation.
    let m = match info.rotation {
        90 => [0.0, sy, crop.1, -sx, 0.0, ph - crop.0],
        180 => [-sx, 0.0, pw - crop.0, 0.0, -sy, ph - crop.1],
        270 => [0.0, -sy, pw - crop.1, sx, 0.0, crop.0],
        _ => [sx, 0.0, crop.0, 0.0, sy, crop.1],
    };
    let f = |v: f64| (v * 65536.0).round() as i32;
    Transform {
        matrix11: f(m[0]), matrix12: f(m[1]), matrix13: f(m[2]),
        matrix21: f(m[3]), matrix22: f(m[4]), matrix23: f(m[5]),
        matrix31: 0, matrix32: 0, matrix33: f(1.0),
    }
}

pub fn run(cfg: &Config, no_lock: bool, dec: Decoder, locker: Locker) -> Result<i32> {
    let info = dec.info();
    let (c, screen) = x11rb::connect(None).map_err(|e| anyhow!("can't reach the X11 desktop: {e}"))?;
    let scr = c.setup().roots[screen].clone();
    let root = scr.root;
    for (name, ext) in [("RENDER", render::X11_EXTENSION_NAME), ("MIT-SHM", shm::X11_EXTENSION_NAME), ("RANDR", randr::X11_EXTENSION_NAME)] {
        if c.extension_information(ext)?.is_none() { bail!("this X11 desktop lacks the {name} extension") }
    }
    c.render_query_version(0, 11)?.reply()?;
    c.randr_query_version(1, 5)?.reply()?;
    let v = c.shm_query_version()?.reply()?;
    if (v.major_version, v.minor_version) < (1, 2) { bail!("this X11 desktop's shared memory support is too old") }

    let (mut rw, mut rh, mut mons) = displays(&c, root)?;
    let sizes: Vec<_> = mons.iter().map(|d| (d.w, d.h)).collect();
    let f = make_frames(cfg, frame_size(&info, &sizes, cfg.fit))?;
    let (w, h, sh, wake_fd) = (f.target.w, f.target.h, f.sh.clone(), f.sh.waker.fd());

    // Where frames are uploaded, once each, before being drawn on every display.
    let formats = c.render_query_pict_formats()?.reply()?;
    let win_format = formats.screens[screen].depths.iter().flat_map(|d| &d.visuals)
        .find(|v| v.visual == scr.root_visual).context("unsupported X11 colour format")?.format;
    let frame_format = formats.formats.iter()
        .find(|f| f.depth == 24 && f.type_ == render::PictType::DIRECT
            && (f.direct.red_shift, f.direct.green_shift, f.direct.blue_shift) == (16, 8, 0))
        .context("unsupported X11 colour format")?.id;
    let seg = c.generate_id()?;
    c.shm_attach_fd(seg, f.memory.fd.try_clone()?, true)?.check().context("can't share frame memory with X11")?;
    let pix = c.generate_id()?;
    c.create_pixmap(24, pix, root, w as u16, h as u16)?.check()?;
    let gc = c.generate_id()?;
    c.create_gc(gc, pix, &CreateGCAux::new())?;
    let src = c.generate_id()?;
    c.render_create_picture(src, pix, frame_format, &render::CreatePictureAux::new().repeat(render::Repeat::PAD))?.check()?;
    c.render_set_picture_filter(src, b"bilinear", &[])?;

    let blank = c.generate_id()?;
    let bit = c.generate_id()?;
    c.create_pixmap(1, bit, root, 1, 1)?;
    let bit_gc = c.generate_id()?;
    c.create_gc(bit_gc, bit, &CreateGCAux::new().foreground(0))?;
    c.poly_fill_rectangle(bit, bit_gc, &[Rectangle { x: 0, y: 0, width: 1, height: 1 }])?;
    c.create_cursor(blank, bit, bit, 0, 0, 0, 0, 0, 0, 0, 0)?;

    let win = c.generate_id()?;
    c.create_window(x11rb::COPY_DEPTH_FROM_PARENT, win, root, 0, 0, rw, rh, 0, WindowClass::INPUT_OUTPUT, 0,
        &CreateWindowAux::new().background_pixel(scr.black_pixel).override_redirect(1).cursor(blank)
            .event_mask(EventMask::EXPOSURE | EventMask::KEY_PRESS | EventMask::BUTTON_PRESS))?;
    c.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"Loopsaver")?;
    c.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"loopsaver\0loopsaver\0")?;
    c.randr_select_input(root, randr::NotifyMask::SCREEN_CHANGE | randr::NotifyMask::CRTC_CHANGE)?;
    let dst = c.generate_id()?;
    c.render_create_picture(dst, win, win_format, &render::CreatePictureAux::new())?.check()?;
    // Stop X's own blanking. Undone automatically when this program exits.
    if c.extension_information(x11rb::protocol::screensaver::X11_EXTENSION_NAME)?.is_some() {
        c.screensaver_suspend(1)?;
    }

    // Get the first frame ready before covering anything.
    let (ask, told) = start_locker(locker, no_lock, sh.clone());
    decoder::spawn(dec, sh.clone(), f.target);

    let at = c.query_pointer(root)?.reply()?;
    let pin = c.generate_id()?;
    c.create_window(0, pin, win, at.root_x, at.root_y, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new())?;
    c.map_window(pin)?;

    let old_focus = c.get_input_focus()?.reply()?.focus;
    c.map_window(win)?;
    c.configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?;
    c.sync()?;
    let mut tries = 0;
    while !grab(&c, win, pin, blank)? {
        tries += 1;
        if tries > 60 {
            bail!("another program is holding the keyboard or mouse. Close any open menu and try again");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Keeps typing out of other windows while the grab is handed to the locker.
    c.set_input_focus(InputFocus::POINTER_ROOT, win, x11rb::CURRENT_TIME)?;
    c.sync()?;
    heartbeat(b'X');
    heartbeat(b'C');

    let debug = std::env::var_os("LOOPSAVER_DEBUG").is_some();
    let stride_bytes = f.target.slot_bytes();
    let (mut beat, mut stats, mut raised) = (0i64, mono(), 0i64);
    let (mut esc, mut locking, mut regrab, mut have_frame, mut shown) = (false, false, false, false, 0u64);

    loop {
        let t = mono();
        if t - beat > 500_000_000 {
            beat = t;
            heartbeat(b'.');
        }

        let (mut restart, mut redraw, mut relayout) = (false, false, false);
        while let Some(e) = c.poll_for_event()? {
            match e {
                Event::KeyPress(k) if k.detail == KEY_ESC => esc = true,
                Event::KeyPress(k) if k.detail == KEY_BACKSPACE => restart = true,
                Event::Expose(_) => redraw = true,
                Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_) => relayout = true,
                Event::Error(e) => if debug { eprintln!("X11 error {e:?}") },
                _ => {} // everything else is swallowed
            }
        }
        if relayout {
            let new = displays(&c, root)?;
            if new != (rw, rh, mons.clone()) {
                (rw, rh, mons) = new;
                c.configure_window(win, &ConfigureWindowAux::new().x(0).y(0).width(rw as u32).height(rh as u32))?;
                // Keep the pinned pixel on the desktop if it shrank.
                c.configure_window(pin, &ConfigureWindowAux::new()
                    .x((at.root_x as i32).clamp(0, rw as i32 - 1)).y((at.root_y as i32).clamp(0, rh as i32 - 1)))?;
                if debug { eprintln!("displays changed: {mons:?}") }
            }
            c.clear_area(false, win, 0, 0, 0, 0)?;
            redraw = true;
        }

        if TERMINATE.load(SeqCst) || sh.failed.load(SeqCst) { esc = true }
        if std::mem::take(&mut esc) && !locking {
            locking = true;
            // The locker needs the keyboard and mouse for itself.
            release(&c)?;
            let _ = ask.send(());
        }
        if let Ok(ok) = told.try_recv() {
            locking = false;
            if ok {
                if debug { eprintln!("locked, stopping after {shown} frames") }
                sh.stop.store(true, SeqCst);
                if old_focus > 1 { c.set_input_focus(InputFocus::POINTER_ROOT, old_focus, x11rb::CURRENT_TIME)?; }
                c.destroy_window(win)?;
                c.sync()?;
                return Ok(EXIT_DONE);
            }
            eprintln!("loopsaver: the desktop didn't confirm the lock, still covering the screen");
            regrab = true;
        }
        if regrab && !locking && grab(&c, win, pin, blank)? { regrab = false }
        if restart && !locking {
            sh.timeline.restart();
            if debug { eprintln!("restart") }
        }
        // Stay above late arrivals such as notifications, but never above the locker.
        if !locking && t - raised > 1_000_000_000 {
            raised = t;
            c.configure_window(win, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?;
        }

        let mut wait = 250_000_000i64;
        let due = take_due(&sh, &mut sh.q.lock().unwrap(), info.duration_ns, &mut wait);
        sh.cv.notify_all();
        if let Some(slot) = due {
            c.shm_put_image(pix, gc, w as u16, h as u16, 0, 0, w as u16, h as u16, 0, 0, 24,
                ImageFormat::Z_PIXMAP.into(), false, seg, (slot * stride_bytes) as u32)?;
            shown += 1;
            have_frame = true;
        }
        if have_frame && (due.is_some() || redraw) {
            for d in &mons {
                let (vw, vh, crop) = layout(cfg.fit, &info, (w, h), (d.w, d.h));
                c.render_set_picture_transform(src, transform(&info, (w, h), (vw, vh), crop))?;
                c.render_composite(render::PictOp::SRC, src, x11rb::NONE, dst, 0, 0, 0, 0,
                    (d.x + (d.w - vw) / 2) as i16, (d.y + (d.h - vh) / 2) as i16, vw as u16, vh as u16)?;
            }
        }
        if let Some(slot) = due {
            c.sync()?; // X11 has finished reading the frame, so it can be reused
            sh.q.lock().unwrap().free.push(slot);
            sh.cv.notify_all();
            continue; // events may have arrived during the sync
        }
        if debug && t - stats > 1_000_000_000 {
            stats = t;
            eprintln!("pos {:.3} shown {shown} skipped {} displays {}",
                sh.timeline.now().rem_euclid(info.duration_ns) as f64 / 1e9, sh.skipped.load(SeqCst), mons.len());
        }

        c.flush()?;
        let mut fds = [
            libc::pollfd { fd: c.stream().as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: wake_fd, events: libc::POLLIN, revents: 0 },
        ];
        let ts = libc::timespec { tv_sec: 0, tv_nsec: wait.clamp(0, 250_000_000) };
        unsafe { libc::ppoll(fds.as_mut_ptr(), 2, &ts, std::ptr::null()) };
        if fds[1].revents != 0 {
            sh.waker.clear();
        }
    }
}
