//! The full-screen player for Wayland desktops: an overlay on every display.
use crate::config::{Config, Fit};
use crate::decoder::{self, Decoder, Info};
use crate::lock::{start_locker, Locker};
use crate::player::{frame_size, heartbeat, layout, make_frames, take_due, EXIT_DONE, TERMINATE};
use crate::sys::mono;
use anyhow::{anyhow, bail, Result};
use std::os::fd::{AsFd, AsRawFd};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer}, wl_compositor::WlCompositor, wl_keyboard::{self, WlKeyboard},
    wl_output::{self, WlOutput}, wl_pointer::{self, WlPointer}, wl_region::WlRegion, wl_registry,
    wl_seat::{self, WlSeat}, wl_shm::{self, WlShm}, wl_shm_pool::WlShmPool,
    wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::idle_inhibit::zv1::client::{
    zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1, zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
    zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
};
use wayland_protocols::wp::pointer_constraints::zv1::client::{
    zwp_locked_pointer_v1::{self, ZwpLockedPointerV1},
    zwp_pointer_constraints_v1::{Lifetime, ZwpPointerConstraintsV1},
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface}, xdg_toplevel::{self, XdgToplevel}, xdg_wm_base::{self, XdgWmBase},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

// Hardware key codes, so the keyboard layout doesn't matter.
const KEY_ESC: u32 = 1;
const KEY_BACKSPACE: u32 = 14;

enum Role {
    Layer(ZwlrLayerSurfaceV1),
    Window(XdgSurface, XdgToplevel),
}

struct Cover {
    root: WlSurface,
    root_vp: WpViewport,
    video: WlSurface,
    video_vp: WpViewport,
    sub: WlSubsurface,
    role: Role,
    shortcuts: Option<ZwpKeyboardShortcutsInhibitorV1>,
    idle: Option<ZwpIdleInhibitorV1>,
    pin: Option<ZwpLockedPointerV1>,
    /// One wl_buffer per slot. All displays point at the same pixels.
    buffers: Vec<WlBuffer>,
    size: (i32, i32),
    pending: (i32, i32),
    configured: bool,
    shown: Option<usize>,
}

struct Output {
    name: u32,
    wl: WlOutput,
    mode: (i32, i32),
    sideways: bool,
    cover: Option<Cover>,
}

struct Pool {
    pool: WlShmPool,
    slots: usize,
    w: i32,
    h: i32,
}

#[derive(Default)]
struct Globals {
    compositor: Option<WlCompositor>,
    subcompositor: Option<WlSubcompositor>,
    shm: Option<WlShm>,
    viewporter: Option<WpViewporter>,
    layer: Option<ZwlrLayerShellV1>,
    xdg: Option<XdgWmBase>,
    shortcuts: Option<ZwpKeyboardShortcutsInhibitManagerV1>,
    idle: Option<ZwpIdleInhibitManagerV1>,
    constraints: Option<ZwpPointerConstraintsV1>,
    seats: Vec<(u32, WlSeat)>,
}

struct State {
    g: Globals,
    outputs: Vec<Output>,
    fit: Fit,
    info: Info,
    pool: Option<Pool>,
    black: Option<WlBuffer>,
    /// Buffers the compositor is still reading, per slot.
    busy: Vec<u32>,
    current: Option<usize>,
    /// The mouse, with the id of the seat it belongs to.
    pointer: Option<(u32, WlPointer)>,
    pinned: bool,
    focused: bool,
    unfocused_since: i64,
    esc: bool,
    restart: bool,
}

/// Which slot a buffer belongs to.
struct SlotOf(usize);

impl State {
    fn add_covers(&mut self, qh: &QueueHandle<State>) {
        let Some(pool) = &self.pool else { return };
        let (Some(comp), Some(subc), Some(vp)) = (&self.g.compositor, &self.g.subcompositor, &self.g.viewporter)
        else { return };
        for o in self.outputs.iter_mut().filter(|o| o.cover.is_none()) {
            let root = comp.create_surface(qh, ());
            let video = comp.create_surface(qh, ());
            let sub = subc.get_subsurface(&video, &root, qh, ());
            sub.set_desync();
            // The video part ignores the pointer; the black root takes it all.
            let none = comp.create_region(qh, ());
            video.set_input_region(Some(&none));
            none.destroy();
            let role = if let Some(l) = &self.g.layer {
                let s = l.get_layer_surface(&root, Some(&o.wl), Layer::Overlay, "loopsaver".into(), qh, o.name);
                s.set_size(0, 0);
                s.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
                s.set_exclusive_zone(-1);
                s.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
                Role::Layer(s)
            } else {
                let x = self.g.xdg.as_ref().unwrap().get_xdg_surface(&root, qh, o.name);
                let t = x.get_toplevel(qh, o.name);
                t.set_title("Loopsaver".into());
                t.set_app_id("loopsaver".into());
                t.set_fullscreen(Some(&o.wl));
                Role::Window(x, t)
            };
            let seat = self.g.seats.first().map(|s| &s.1);
            let shortcuts = match (&self.g.shortcuts, seat) {
                (Some(m), Some(s)) => Some(m.inhibit_shortcuts(&root, s, qh, ())),
                _ => None,
            };
            let idle = self.g.idle.as_ref().map(|m| m.create_inhibitor(&root, qh, ()));
            let stride = pool.w * 4;
            let buffers = (0..pool.slots)
                .map(|i| {
                    pool.pool.create_buffer(i as i32 * stride * pool.h, pool.w, pool.h, stride,
                        wl_shm::Format::Xrgb8888, qh, BufState { slot: SlotOf(i), busy: AtomicBool::new(false) })
                })
                .collect();
            root.commit();
            o.cover = Some(Cover {
                root_vp: vp.get_viewport(&root, qh, ()),
                video_vp: vp.get_viewport(&video, qh, ()),
                root, video, sub, role, shortcuts, idle, pin: None, buffers,
                size: (0, 0), pending: o.mode, configured: false, shown: None,
            });
        }
        self.pin_pointer(qh);
    }

    /// Hold the mouse pointer still. Besides ignoring movement, this keeps
    /// desktops from enlarging the cursor when the mouse is shaken.
    fn pin_pointer(&mut self, qh: &QueueHandle<State>) {
        let (Some(m), Some((_, p))) = (&self.g.constraints, &self.pointer) else { return };
        for c in self.outputs.iter_mut().filter_map(|o| o.cover.as_mut()).filter(|c| c.pin.is_none()) {
            c.pin = Some(m.lock_pointer(&c.root, p, None, Lifetime::Persistent, qh, ()));
            if c.configured { c.root.commit() }
        }
    }

    fn drop_pointer(&mut self) {
        for c in self.outputs.iter_mut().filter_map(|o| o.cover.as_mut()) {
            if let Some(p) = c.pin.take() { p.destroy() }
        }
        self.pinned = false;
        if let Some((_, p)) = self.pointer.take() {
            if p.version() >= 3 { p.release() }
        }
    }

    fn drop_cover(&mut self, name: u32) {
        let Some(c) = self.outputs.iter_mut().find(|o| o.name == name).and_then(|o| o.cover.take()) else { return };
        if let Some(i) = c.shortcuts { i.destroy() }
        if let Some(i) = c.idle { i.destroy() }
        if let Some(p) = c.pin { p.destroy() }
        c.video_vp.destroy();
        c.root_vp.destroy();
        c.sub.destroy();
        c.video.destroy();
        match c.role {
            Role::Layer(l) => l.destroy(),
            Role::Window(x, t) => { t.destroy(); x.destroy() }
        }
        c.root.destroy();
        // A destroyed surface may never send release, so settle its account here.
        for b in &c.buffers {
            if let Some(d) = b.data::<BufState>() {
                if d.busy.swap(false, SeqCst) {
                    self.busy[d.slot.0] = self.busy[d.slot.0].saturating_sub(1);
                }
            }
            b.destroy();
        }
    }

    fn configure(&mut self, name: u32, size: Option<(i32, i32)>) {
        let fit = self.fit;
        let info = self.info.clone();
        let (Some(black), Some(pool)) = (&self.black, &self.pool) else { return };
        let (pw, ph) = (pool.w, pool.h);
        let current = self.current;
        let Some(c) = self.outputs.iter_mut().find(|o| o.name == name).and_then(|o| o.cover.as_mut()) else { return };
        if let Some(s) = size { c.pending = s }
        let (w, h) = (c.pending.0.max(1), c.pending.1.max(1));
        if !c.configured || c.size != (w, h) {
            c.size = (w, h);
            let (vw, vh, crop) = layout(fit, &info, (pw, ph), (w, h));
            c.video.set_buffer_transform(match info.rotation {
                90 => wl_output::Transform::_90,
                180 => wl_output::Transform::_180,
                270 => wl_output::Transform::_270,
                _ => wl_output::Transform::Normal,
            });
            c.video_vp.set_source(crop.0, crop.1, crop.2, crop.3);
            c.video_vp.set_destination(vw, vh);
            c.sub.set_position((w - vw) / 2, (h - vh) / 2);
            c.root_vp.set_destination(w, h);
            c.root.attach(Some(black), 0, 0);
            c.root.damage_buffer(0, 0, 1, 1);
            c.configured = true;
            if let Some(s) = current {
                attach(c, s, &mut self.busy);
            }
        }
        c.root.commit();
    }

    fn show(&mut self, slot: usize) {
        self.current = Some(slot);
        for o in &mut self.outputs {
            if let Some(c) = o.cover.as_mut().filter(|c| c.configured) {
                attach(c, slot, &mut self.busy);
            }
        }
    }

    /// Ask again for the keyboard if something else has taken it.
    fn regain_focus(&self) {
        for c in self.outputs.iter().filter_map(|o| o.cover.as_ref()) { focus(c) }
    }
}

/// Bring keyboard focus to one display's cover.
fn focus(c: &Cover) {
    if let (Role::Layer(l), true) = (&c.role, c.configured) {
        l.set_keyboard_interactivity(KeyboardInteractivity::None);
        c.root.commit();
        l.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        c.root.commit();
    }
}

struct BufState {
    slot: SlotOf,
    busy: AtomicBool,
}

fn attach(c: &mut Cover, slot: usize, busy: &mut [u32]) {
    let b = &c.buffers[slot];
    if let Some(d) = b.data::<BufState>() {
        if !d.busy.swap(true, SeqCst) {
            busy[slot] += 1;
        }
    }
    c.video.attach(Some(b), 0, 0);
    c.video.damage_buffer(0, 0, i32::MAX, i32::MAX);
    c.video.commit();
    c.shown = Some(slot);
}

// ---- Wayland events ----

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(s: &mut Self, r: &wl_registry::WlRegistry, e: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        match e {
            wl_registry::Event::Global { name, interface, version } => match interface.as_str() {
                "wl_compositor" => s.g.compositor = Some(r.bind(name, version.min(4), qh, ())),
                "wl_subcompositor" => s.g.subcompositor = Some(r.bind(name, 1, qh, ())),
                "wl_shm" => s.g.shm = Some(r.bind(name, 1, qh, ())),
                "wp_viewporter" => s.g.viewporter = Some(r.bind(name, 1, qh, ())),
                "zwlr_layer_shell_v1" => s.g.layer = Some(r.bind(name, version.min(4), qh, ())),
                "xdg_wm_base" => s.g.xdg = Some(r.bind(name, 1, qh, ())),
                "zwp_keyboard_shortcuts_inhibit_manager_v1" => s.g.shortcuts = Some(r.bind(name, 1, qh, ())),
                "zwp_idle_inhibit_manager_v1" => s.g.idle = Some(r.bind(name, 1, qh, ())),
                "zwp_pointer_constraints_v1" => s.g.constraints = Some(r.bind(name, 1, qh, ())),
                "wl_seat" => s.g.seats.push((name, r.bind(name, version.min(5), qh, name))),
                "wl_output" => s.outputs.push(Output {
                    name, wl: r.bind(name, version.min(3), qh, name), mode: (0, 0), sideways: false, cover: None,
                }),
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                s.drop_cover(name);
                if let Some(i) = s.outputs.iter().position(|o| o.name == name) {
                    let o = s.outputs.remove(i);
                    if o.wl.version() >= 3 { o.wl.release() }
                }
                if s.pointer.as_ref().is_some_and(|p| p.0 == name) { s.drop_pointer() }
                s.g.seats.retain(|x| x.0 != name);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(s: &mut Self, _: &WlOutput, e: wl_output::Event, name: &u32, _: &Connection, qh: &QueueHandle<Self>) {
        let Some(o) = s.outputs.iter_mut().find(|o| o.name == *name) else { return };
        match e {
            wl_output::Event::Mode { flags: WEnum::Value(f), width, height, .. } if f.contains(wl_output::Mode::Current) =>
                o.mode = (width, height),
            wl_output::Event::Geometry { transform: WEnum::Value(t), .. } => {
                use wl_output::Transform::*;
                o.sideways = matches!(t, _90 | _270 | Flipped90 | Flipped270);
            }
            wl_output::Event::Done => s.add_covers(qh), // a display plugged in mid-playback
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, u32> for State {
    fn event(s: &mut Self, l: &ZwlrLayerSurfaceV1, e: zwlr_layer_surface_v1::Event, name: &u32, _: &Connection, _: &QueueHandle<Self>) {
        match e {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                l.ack_configure(serial);
                s.configure(*name, (width > 0 && height > 0).then_some((width as i32, height as i32)));
            }
            zwlr_layer_surface_v1::Event::Closed => s.drop_cover(*name),
            _ => {}
        }
    }
}

impl Dispatch<XdgToplevel, u32> for State {
    fn event(s: &mut Self, _: &XdgToplevel, e: xdg_toplevel::Event, name: &u32, _: &Connection, _: &QueueHandle<Self>) {
        // Close requests are ignored on purpose: ESC is the way out.
        if let xdg_toplevel::Event::Configure { width, height, .. } = e {
            if width > 0 && height > 0 {
                if let Some(c) = s.outputs.iter_mut().find(|o| o.name == *name).and_then(|o| o.cover.as_mut()) {
                    c.pending = (width, height);
                }
            }
        }
    }
}
impl Dispatch<XdgSurface, u32> for State {
    fn event(s: &mut Self, x: &XdgSurface, e: xdg_surface::Event, name: &u32, _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_surface::Event::Configure { serial } = e {
            x.ack_configure(serial);
            s.configure(*name, None);
        }
    }
}
impl Dispatch<XdgWmBase, ()> for State {
    fn event(_: &mut Self, b: &XdgWmBase, e: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = e { b.pong(serial) }
    }
}

impl Dispatch<WlBuffer, BufState> for State {
    fn event(s: &mut Self, _: &WlBuffer, e: wl_buffer::Event, d: &BufState, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_buffer::Event::Release = e {
            if d.busy.swap(false, SeqCst) {
                s.busy[d.slot.0] = s.busy[d.slot.0].saturating_sub(1);
            }
        }
    }
}
impl Dispatch<WlBuffer, ()> for State {
    fn event(_: &mut Self, _: &WlBuffer, _: wl_buffer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlSeat, u32> for State {
    fn event(s: &mut Self, seat: &WlSeat, e: wl_seat::Event, name: &u32, _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = e {
            // Re-requesting after a replug is harmless; dead ones stay silent.
            if c.contains(wl_seat::Capability::Keyboard) { seat.get_keyboard(qh, ()); }
            let ours = s.pointer.as_ref().map(|p| p.0);
            match (c.contains(wl_seat::Capability::Pointer), ours) {
                (true, None) => {
                    s.pointer = Some((*name, seat.get_pointer(qh, ())));
                    s.pin_pointer(qh);
                }
                (true, Some(n)) if n != *name => { seat.get_pointer(qh, ()); }
                (false, Some(n)) if n == *name => s.drop_pointer(),
                _ => {}
            }
        }
    }
}
impl Dispatch<WlKeyboard, ()> for State {
    fn event(s: &mut Self, _: &WlKeyboard, e: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            wl_keyboard::Event::Key { key, state: WEnum::Value(wl_keyboard::KeyState::Pressed), .. } => match key {
                KEY_ESC => s.esc = true,
                KEY_BACKSPACE => s.restart = true,
                _ => {} // everything else is swallowed
            },
            wl_keyboard::Event::Enter { .. } => s.focused = true,
            wl_keyboard::Event::Leave { .. } => {
                s.focused = false;
                s.unfocused_since = mono();
            }
            _ => {}
        }
    }
}
impl Dispatch<WlPointer, ()> for State {
    fn event(s: &mut Self, p: &WlPointer, e: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        // Hide the cursor; clicks, movement and scrolling go nowhere.
        if let wl_pointer::Event::Enter { serial, surface, .. } = e {
            p.set_cursor(serial, None, 0, 0);
            // KDE only pins the pointer on the display that has the keyboard.
            if !s.pinned {
                if let Some(c) = s.outputs.iter().filter_map(|o| o.cover.as_ref()).find(|c| c.root == surface) {
                    focus(c);
                }
            }
        }
    }
}
impl Dispatch<ZwpLockedPointerV1, ()> for State {
    fn event(s: &mut Self, _: &ZwpLockedPointerV1, e: zwp_locked_pointer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            zwp_locked_pointer_v1::Event::Locked => s.pinned = true,
            zwp_locked_pointer_v1::Event::Unlocked => s.pinned = false,
            _ => {}
        }
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: WlSubcompositor);
delegate_noop!(State: WlSubsurface);
delegate_noop!(State: WlRegion);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: WpViewporter);
delegate_noop!(State: WpViewport);
delegate_noop!(State: ZwlrLayerShellV1);
delegate_noop!(State: ZwpKeyboardShortcutsInhibitManagerV1);
delegate_noop!(State: ZwpIdleInhibitManagerV1);
delegate_noop!(State: ZwpIdleInhibitorV1);
delegate_noop!(State: ZwpPointerConstraintsV1);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore ZwpKeyboardShortcutsInhibitorV1);

pub fn run(cfg: &Config, no_lock: bool, dec: Decoder, locker: Locker) -> Result<i32> {
    let info = dec.info();
    let conn = Connection::connect_to_env()
        .map_err(|e| anyhow!("can't reach the Wayland desktop: {e}"))?;
    let mut eq = conn.new_event_queue::<State>();
    let qh = eq.handle();
    let mut st = State {
        g: Globals::default(), outputs: vec![], fit: cfg.fit, info: info.clone(), pool: None, black: None,
        busy: vec![], current: None, pointer: None, pinned: false, focused: false, unfocused_since: mono(), esc: false, restart: false,
    };
    conn.display().get_registry(&qh, ());
    eq.roundtrip(&mut st)?;
    eq.roundtrip(&mut st)?;
    let shm = match (&st.g.compositor, &st.g.subcompositor, &st.g.shm, &st.g.viewporter) {
        (Some(_), Some(_), Some(s), Some(_)) if st.g.layer.is_some() || st.g.xdg.is_some() => s.clone(),
        _ => bail!("this Wayland desktop is missing features Loopsaver needs"),
    };
    if st.g.layer.is_none() {
        eprintln!("loopsaver: no overlay support on this desktop, using full-screen windows (weaker input blocking)");
    }

    // Frame memory, shared by every display.
    let displays: Vec<_> = st.outputs.iter()
        .map(|o| if o.sideways { (o.mode.1, o.mode.0) } else { o.mode }).collect();
    let f = make_frames(cfg, frame_size(&info, &displays, cfg.fit))?;
    let (w, h, slots, sh, wake_fd) = (f.target.w, f.target.h, f.slots, f.sh.clone(), f.sh.waker.fd());
    let pool = shm.create_pool(f.memory.fd.as_fd(), f.total as i32, &qh, ());
    st.black = Some(pool.create_buffer(f.total as i32 - 4, 1, 1, 4, wl_shm::Format::Xrgb8888, &qh, ()));
    st.busy = vec![0; slots];
    st.pool = Some(Pool { pool, slots, w, h });

    let (ask, told) = start_locker(locker, no_lock, sh.clone());
    decoder::spawn(dec, sh.clone(), f.target);
    st.add_covers(&qh);
    eq.flush()?;

    let started = mono();
    let debug = std::env::var_os("LOOPSAVER_DEBUG").is_some();
    let (mut beat, mut covering, mut locking, mut shown) = (0i64, false, false, 0u64);
    let mut stats = mono();
    // Slots shown at least once, waiting for every display to let go of them.
    let mut retired: Vec<usize> = vec![];

    loop {
        let t = mono();
        if t - beat > 500_000_000 {
            beat = t;
            heartbeat(b'.');
        }
        if !covering && st.outputs.iter().any(|o| o.cover.as_ref().is_some_and(|c| c.configured)) {
            covering = true;
            heartbeat(b'C');
        }
        if !covering && t - started > 10_000_000_000 {
            bail!("the desktop never displayed the player");
        }

        if TERMINATE.load(SeqCst) || sh.failed.load(SeqCst) { st.esc = true }
        if std::mem::take(&mut st.esc) && !locking {
            locking = true;
            let _ = ask.send(());
        }
        if let Ok(ok) = told.try_recv() {
            locking = false;
            if ok {
                if debug { eprintln!("locked, stopping after {shown} frames") }
                sh.stop.store(true, SeqCst);
                return Ok(EXIT_DONE);
            }
            // Stay covered rather than expose the desktop. ESC tries again.
            eprintln!("loopsaver: the desktop didn't confirm the lock, still covering the screen");
        }
        if std::mem::take(&mut st.restart) && !locking {
            sh.timeline.restart();
            if debug { eprintln!("restart") }
        }
        if covering && !st.focused && !locking && t - st.unfocused_since > 1_000_000_000 {
            st.unfocused_since = t;
            st.regain_focus();
        }

        // Show the newest frame that is due, on all displays in one go.
        let mut wait = 250_000_000i64;
        {
            let mut q = sh.q.lock().unwrap();
            let due = take_due(&sh, &mut q, info.duration_ns, &mut wait);
            if let Some(slot) = due {
                if let Some(old) = st.current { retired.push(old) }
                st.show(slot);
                shown += 1;
            }
            retired.retain(|&s| {
                let keep = st.busy[s] > 0;
                if !keep { q.free.push(s) }
                keep
            });
            sh.cv.notify_all();
        }
        if debug && t - stats > 1_000_000_000 {
            stats = t;
            eprintln!("pos {:.3} shown {shown} skipped {} focused {} pinned {} covers {}",
                sh.timeline.now().rem_euclid(info.duration_ns) as f64 / 1e9,
                sh.skipped.load(SeqCst), st.focused, st.pinned, st.outputs.iter().filter(|o| o.cover.is_some()).count());
        }

        eq.flush()?;
        if let Some(guard) = eq.prepare_read() {
            let mut fds = [
                libc::pollfd { fd: conn.as_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: wake_fd, events: libc::POLLIN, revents: 0 },
            ];
            let ts = libc::timespec { tv_sec: 0, tv_nsec: wait.clamp(0, 250_000_000) };
            unsafe { libc::ppoll(fds.as_mut_ptr(), 2, &ts, std::ptr::null()) };
            if fds[1].revents != 0 {
                sh.waker.clear();
            }
            if fds[0].revents != 0 {
                match guard.read() {
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        eq.dispatch_pending(&mut st)?;
    }
}
