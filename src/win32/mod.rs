//! The full-screen player for Windows: one topmost window per display. Each
//! frame is uploaded to the graphics card once and drawn on every display.
mod input;
mod lock;
pub mod watchdog;

use crate::config::{Config, Fit};
use crate::decoder::{self, Decoder, Info};
use crate::player::{frame_size, layout, make_frames, take_due, EXIT_DONE, TERMINATE};
use crate::sys::mono;
use anyhow::{bail, Context, Result};
use std::ffi::c_void;
use input::take_focus;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
use windows::core::{s, w, Interface, BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO};
use windows::Win32::System::Console::{AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_BACK, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

// ---- Start-up helpers ----

fn has_handle(id: windows::Win32::System::Console::STD_HANDLE) -> bool {
    unsafe { GetStdHandle(id) }.is_ok_and(|h| !h.is_invalid() && !h.0.is_null())
}

/// This is a windowed program, so output only reaches a terminal if we ask.
pub fn use_parent_console() {
    if !has_handle(STD_OUTPUT_HANDLE) && !has_handle(STD_ERROR_HANDLE) {
        let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

/// Started from a shortcut there is nowhere to print, so show a message box.
pub fn show_error(m: &str) {
    if !has_handle(STD_ERROR_HANDLE) {
        unsafe { MessageBoxW(None, &HSTRING::from(m), w!("Loopsaver"), MB_OK | MB_ICONERROR) };
    }
}

pub fn single_instance() -> bool {
    unsafe {
        // Kept open on purpose until the program exits.
        let h = CreateMutexW(None, false, w!("Local\\LoopsaverPlaying"));
        h.is_ok() && GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// Leave at once, without waiting for the decoder thread or driver clean-up.
pub fn quit(code: i32) -> ! {
    unsafe {
        let _ = TerminateProcess(GetCurrentProcess(), code as u32);
    }
    std::process::exit(code)
}

pub fn allow_to_front(pid: u32) {
    let _ = unsafe { AllowSetForegroundWindow(pid) };
}

// ---- Windows ----

static ESC: AtomicBool = AtomicBool::new(false);
static RESTART: AtomicBool = AtomicBool::new(false);
static DISPLAYS_CHANGED: AtomicBool = AtomicBool::new(false);
static REDRAW: AtomicBool = AtomicBool::new(false);
static WAKER: AtomicIsize = AtomicIsize::new(0);

/// Have the main loop look at the flags above straight away.
fn wake() {
    let _ = unsafe { SetEvent(HANDLE(WAKER.load(SeqCst) as *mut c_void)) };
}

/// Tell the watchdog this process is alive. If the watchdog itself is gone,
/// lock and stop, because nothing is guarding the player any more.
/// C means the screen is covered, D that the player finished properly.
fn heartbeat(b: u8) {
    use std::io::Write;
    let mut out = std::io::stdout();
    if out.write_all(&[b]).and_then(|_| out.flush()).is_err() { TERMINATE.store(true, SeqCst) }
}

extern "system" fn on_message(win: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // The hooks normally catch these first. This is the fallback.
        WM_KEYDOWN => {
            let repeat = lp.0 & (1 << 30) != 0;
            if !repeat && wp.0 == VK_ESCAPE.0 as usize { ESC.store(true, SeqCst) }
            if !repeat && wp.0 == VK_BACK.0 as usize { RESTART.store(true, SeqCst) }
        }
        // Alt+F4 and friends, taps, pen strokes and gestures go nowhere.
        WM_CLOSE | WM_SYSKEYDOWN | WM_SYSKEYUP | WM_SYSCOMMAND | WM_CONTEXTMENU | WM_GESTURE | WM_TOUCH => {}
        WM_POINTERUPDATE..=WM_POINTERHWHEEL => {}
        WM_SETCURSOR => {
            unsafe { SetCursor(None) };
            return LRESULT(1);
        }
        WM_DISPLAYCHANGE => DISPLAYS_CHANGED.store(true, SeqCst),
        // Each window is sized to its display in real pixels, so scaling is ignored.
        WM_DPICHANGED => {}
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            REDRAW.store(true, SeqCst);
            return unsafe { DefWindowProcW(win, msg, wp, lp) };
        }
        _ => return unsafe { DefWindowProcW(win, msg, wp, lp) },
    }
    LRESULT(0)
}

extern "system" fn on_monitor(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> BOOL {
    let v = unsafe { &mut *(out.0 as *mut Vec<RECT>) };
    let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if unsafe { GetMonitorInfoW(m, &mut i) }.as_bool() { v.push(i.rcMonitor) }
    true.into()
}

/// Every display's position, in real pixels.
fn displays() -> Vec<RECT> {
    let mut v: Vec<RECT> = vec![];
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(on_monitor), LPARAM(&mut v as *mut _ as isize)) };
    v.retain(|r| r.right > r.left && r.bottom > r.top);
    v
}

fn size(r: &RECT) -> (i32, i32) {
    (r.right - r.left, r.bottom - r.top)
}

struct Cover {
    win: HWND,
    area: RECT,
    chain: IDXGISwapChain1,
    view: Option<ID3D11RenderTargetView>,
}
impl Drop for Cover {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.win) };
    }
}

// ---- Drawing ----

const SHADER: &str = "
cbuffer C : register(b0) { float4 u; float4 v; };
Texture2D t : register(t0);
SamplerState s : register(s0);
struct P { float4 pos : SV_Position; float2 at : TEXCOORD0; };
P vs(uint i : SV_VertexID) {
    float2 q = float2(i & 1, i >> 1);
    P p;
    p.pos = float4(q.x * 2 - 1, 1 - q.y * 2, 0, 1);
    p.at = float2(u.x * q.x + u.y * q.y + u.z, v.x * q.x + v.y * q.y + v.z);
    return p;
}
float4 ps(P p) : SV_Target { return float4(t.Sample(s, p.at).rgb, 1); }
";

struct Gfx {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    factory: IDXGIFactory2,
    texture: ID3D11Texture2D,
    constants: ID3D11Buffer,
}

fn compile(entry: windows::core::PCSTR, target: windows::core::PCSTR) -> Result<Vec<u8>> {
    let mut code = None;
    let mut errors = None;
    unsafe {
        let r = D3DCompile(SHADER.as_ptr() as *const c_void, SHADER.len(), None, None, None, entry, target, 0, 0, &mut code, Some(&mut errors));
        if let Err(e) = r {
            let detail = errors.map(|b| String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).into_owned());
            bail!("can't prepare the graphics card: {e} {}", detail.unwrap_or_default());
        }
        let b = code.context("no shader code")?;
        Ok(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec())
    }
}

impl Gfx {
    fn new((w, h): (i32, i32)) -> Result<Gfx> {
        unsafe {
            let (mut device, mut ctx) = (None, None);
            // The graphics card first, then Windows' software renderer.
            let made = [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP].into_iter().any(|kind| {
                D3D11CreateDevice(None, kind, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0]),
                    D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx)).is_ok()
            });
            if !made { bail!("Direct3D 11 isn't available on this PC") }
            let device: ID3D11Device = device.context("no Direct3D device")?;
            let ctx: ID3D11DeviceContext = ctx.context("no Direct3D context")?;
            let factory: IDXGIFactory2 = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;

            let desc = D3D11_TEXTURE2D_DESC {
                Width: w as u32, Height: h as u32, MipLevels: 1, ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let mut texture = None;
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture = texture.context("no texture")?;
            let mut tex_view = None;
            device.CreateShaderResourceView(&texture, None, Some(&mut tex_view))?;

            let (vs_code, ps_code) = (compile(s!("vs"), s!("vs_4_0"))?, compile(s!("ps"), s!("ps_4_0"))?);
            let (mut vs, mut ps, mut sampler, mut constants) = (None, None, None, None);
            device.CreateVertexShader(&vs_code, None, Some(&mut vs))?;
            device.CreatePixelShader(&ps_code, None, Some(&mut ps))?;
            device.CreateSamplerState(&D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP, AddressV: D3D11_TEXTURE_ADDRESS_CLAMP, AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX, ..Default::default()
            }, Some(&mut sampler))?;
            device.CreateBuffer(&D3D11_BUFFER_DESC {
                ByteWidth: 32, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default()
            }, None, Some(&mut constants))?;

            // Only one thing is ever drawn, so set everything up once.
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            ctx.VSSetShader(vs.as_ref(), None);
            ctx.PSSetShader(ps.as_ref(), None);
            ctx.PSSetShaderResources(0, Some(&[tex_view]));
            ctx.PSSetSamplers(0, Some(&[sampler]));
            ctx.VSSetConstantBuffers(0, Some(&[constants.clone()]));
            Ok(Gfx { device, ctx, factory, texture, constants: constants.context("no buffer")? })
        }
    }

    fn cover(&self, area: RECT, class: PCWSTR) -> Result<Cover> {
        let (w, h) = size(&area);
        unsafe {
            let win = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, class, w!("Loopsaver"), WS_POPUP,
                area.left, area.top, w, h, None, None, Some(GetModuleHandleW(None)?.into()), None)?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w as u32, Height: h as u32, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT, BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH, SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE, ..Default::default()
            };
            let chain = match self.factory.CreateSwapChainForHwnd(&self.device, win, &desc, None, None) {
                Ok(c) => c,
                Err(e) => { let _ = DestroyWindow(win); return Err(e.into()) }
            };
            input::quiet_touch(win);
            let _ = self.factory.MakeWindowAssociation(win, DXGI_MWA_NO_ALT_ENTER | DXGI_MWA_NO_WINDOW_CHANGES);
            Ok(Cover { win, area, chain, view: None })
        }
    }

    fn upload(&self, frame: *const u8, stride: usize) {
        unsafe { self.ctx.UpdateSubresource(&self.texture, 0, None, frame as *const c_void, stride as u32, 0) };
    }

    /// Draw the uploaded frame (or plain black) on one display, ready to show.
    fn draw(&self, c: &mut Cover, info: &Info, fit: Fit, frame: (i32, i32), picture: bool) -> Result<()> {
        unsafe {
            if c.view.is_none() {
                let back: ID3D11Texture2D = c.chain.GetBuffer(0)?;
                self.device.CreateRenderTargetView(&back, None, Some(&mut c.view))?;
            }
            let view = c.view.as_ref().context("no render target")?;
            self.ctx.OMSetRenderTargets(Some(&[Some(view.clone())]), None);
            self.ctx.ClearRenderTargetView(view, &[0.0, 0.0, 0.0, 1.0]);
            if picture {
                let (w, h) = size(&c.area);
                let (vw, vh, crop) = layout(fit, info, frame, (w, h));
                self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    TopLeftX: ((w - vw) / 2) as f32, TopLeftY: ((h - vh) / 2) as f32,
                    Width: vw as f32, Height: vh as f32, MinDepth: 0.0, MaxDepth: 1.0,
                }]));
                let k = texture_map(info.rotation, frame, crop);
                self.ctx.UpdateSubresource(&self.constants, 0, None, k.as_ptr() as *const c_void, 0, 0);
                self.ctx.Draw(4, 0);
            }
            Ok(())
        }
    }
}

/// How to get from a point on the drawn picture (0 to 1 each way) to a point on
/// the stored frame (0 to 1), as two rows of x, y and constant.
fn texture_map(rotation: i32, (pw, ph): (i32, i32), crop: (f64, f64, f64, f64)) -> [f32; 8] {
    let odd = rotation % 180 != 0;
    let (bw, bh) = if odd { (ph as f64, pw as f64) } else { (pw as f64, ph as f64) };
    // The shown part, as fractions of the upright picture.
    let (x, y, w, h) = (crop.0 / bw, crop.1 / bh, crop.2 / bw, crop.3 / bh);
    let m = match rotation {
        90 => [0.0, h, y, -w, 0.0, 1.0 - x],
        180 => [-w, 0.0, 1.0 - x, 0.0, -h, 1.0 - y],
        270 => [0.0, -h, 1.0 - y, w, 0.0, x],
        _ => [w, 0.0, x, 0.0, h, y],
    };
    let m = m.map(|v| v as f32);
    [m[0], m[1], m[2], 0.0, m[3], m[4], m[5], 0.0]
}

/// Windows that match the displays, with each one topmost and covered in black.
fn make_covers(g: &Gfx, class: PCWSTR, info: &Info, fit: Fit, frame: (i32, i32)) -> Result<Vec<Cover>> {
    let mut covers = vec![];
    for area in displays() {
        let mut c = g.cover(area, class)?;
        g.draw(&mut c, info, fit, frame, false)?;
        unsafe {
            let _ = c.chain.Present(0, DXGI_PRESENT(0));
            let _ = ShowWindow(c.win, SW_SHOWNOACTIVATE);
        }
        c.view = None;
        covers.push(c);
    }
    Ok(covers)
}

fn raise(covers: &[Cover]) {
    for c in covers {
        let (w, h) = size(&c.area);
        let _ = unsafe { SetWindowPos(c.win, Some(HWND_TOPMOST), c.area.left, c.area.top, w, h, SWP_NOACTIVATE) };
    }
}

fn focused(covers: &[Cover]) -> bool {
    let f = unsafe { GetForegroundWindow() };
    covers.iter().any(|c| c.win == f)
}

// ---- Main loop ----

pub fn run(cfg: &Config, no_lock: bool, dec: Decoder) -> Result<i32> {
    if !no_lock && !lock::available() {
        bail!("locking is turned off on this PC by a system setting, so ESC would have nothing to lock with");
    }
    let info = dec.info();
    let areas = displays();
    if areas.is_empty() { bail!("no display found") }
    let f = make_frames(cfg, frame_size(&info, &areas.iter().map(size).collect::<Vec<_>>(), cfg.fit))?;
    let (frame, sh) = ((f.target.w, f.target.h), f.sh.clone());
    let stride = frame.0 as usize * 4;
    let slot_at = |slot: usize| unsafe { f.target.base.add(slot * f.target.slot_bytes()) as *const u8 };

    let class = w!("LoopsaverCover");
    let timer = unsafe {
        let wc = WNDCLASSW { lpfnWndProc: Some(on_message), hInstance: GetModuleHandleW(None)?.into(), lpszClassName: class, ..Default::default() };
        if RegisterClassW(&wc) == 0 { bail!("can't create the player window") }
        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
        // The precise timer needs Windows 10 version 1803 or later.
        CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
            .or_else(|_| CreateWaitableTimerExW(None, None, 0, TIMER_ALL_ACCESS.0))?
    };

    WAKER.store(sh.waker.handle().0 as isize, SeqCst);
    lock::listen(no_lock)?;
    let mut g = Gfx::new(frame)?;
    decoder::spawn(dec, sh.clone(), f.target);
    let mut covers = make_covers(&g, class, &info, cfg.fit, frame)?;
    if let Some(c) = covers.first() { take_focus(c.win) }

    input::block()?;
    heartbeat(b'C');

    let debug = std::env::var_os("LOOPSAVER_DEBUG").is_some();
    let started = mono();
    let (mut raised, mut stats, mut shown, mut rebuilds) = (started, started, 0u64, 0);
    let mut current: Option<usize> = None;
    let mut rebuild = false;
    let (mut beat, mut locking, mut asked) = (0i64, None::<i64>, 0i64);

    loop {
        let mut m = MSG::default();
        while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&m) };
        }
        let t = mono();
        if t - beat > 500_000_000 {
            beat = t;
            heartbeat(b'.');
        }
        let stop = ESC.swap(false, SeqCst) | TERMINATE.load(SeqCst) | sh.failed.load(SeqCst);
        // Locked by ESC, Win+L, Ctrl+Alt+Del or anything else: we're done.
        if lock::LOCKED.load(SeqCst) || (stop && no_lock) {
            sh.stop.store(true, SeqCst);
            if debug { eprintln!("locked, stopping after {shown} frames") }
            heartbeat(b'D');
            return Ok(EXIT_DONE);
        }
        if stop && locking.is_none() {
            locking = Some(t);
            lock::WAITING.store(true, SeqCst);
        }
        if let Some(since) = locking {
            if t - since > 8_000_000_000 {
                // Stay covered rather than expose the desktop. ESC tries again.
                eprintln!("loopsaver: Windows didn't confirm the lock, still covering the screen");
                locking = None;
                asked = 0;
                lock::WAITING.store(false, SeqCst);
            } else if asked == 0 || t - asked > 2_000_000_000 {
                asked = t;
                lock::request();
            }
        }
        if RESTART.swap(false, SeqCst) && locking.is_none() {
            sh.timeline.restart();
            if debug { eprintln!("restart") }
        }

        if DISPLAYS_CHANGED.swap(false, SeqCst) || (covers.is_empty() && t - raised > 500_000_000) {
            let now = displays();
            if now != covers.iter().map(|c| c.area).collect::<Vec<_>>() {
                if debug { eprintln!("displays changed: {now:?}") }
                rebuild = true;
            }
        }
        if rebuild {
            // Put the new covers up before taking the old ones down.
            let had_focus = focused(&covers);
            match make_covers(&g, class, &info, cfg.fit, frame) {
                Ok(new) => {
                    if had_focus {
                        if let Some(c) = new.first() { take_focus(c.win) }
                    }
                    covers = new;
                    rebuild = false;
                    REDRAW.store(true, SeqCst);
                }
                Err(e) => {
                    // The graphics driver was updated or reset: start it afresh.
                    rebuilds += 1;
                    if rebuilds > 20 { return Err(e.context("the graphics card stopped working")) }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    if let Ok(n) = Gfx::new(frame) {
                        g = n;
                        if let Some(slot) = current { g.upload(slot_at(slot), stride) }
                    }
                }
            }
        }
        if t - raised > 1_000_000_000 {
            raised = t;
            DISPLAYS_CHANGED.store(true, SeqCst); // look again, in case a message was missed
            raise(&covers);
            // Gestures and system popups can take the focus. Take it back.
            if locking.is_none() && !focused(&covers) {
                if let Some(c) = covers.first() { take_focus(c.win) }
            }
        }
        if debug && t - stats > 1_000_000_000 {
            stats = t;
            eprintln!("pos {:.3} shown {shown} skipped {} focused {} covers {}",
                sh.timeline.now().rem_euclid(info.duration_ns) as f64 / 1e9,
                sh.skipped.load(SeqCst), focused(&covers), covers.len());
        }

        let mut wait = if locking.is_some() { 50_000_000 } else { 250_000_000i64 };
        let due = take_due(&sh, &mut sh.q.lock().unwrap(), info.duration_ns, &mut wait);
        if let Some(slot) = due {
            g.upload(slot_at(slot), stride);
            shown += 1;
            // Kept until the next frame in case it has to be uploaded again.
            if let Some(old) = current.replace(slot) { sh.q.lock().unwrap().free.push(old) }
        }
        sh.cv.notify_all();
        if due.is_some() || (REDRAW.swap(false, SeqCst) && current.is_some()) {
            // Draw everything first, then show it all together.
            for c in &mut covers {
                if g.draw(c, &info, cfg.fit, frame, true).is_err() { rebuild = true }
            }
            for c in &covers {
                let r = unsafe { c.chain.Present(0, DXGI_PRESENT(0)) };
                if r == DXGI_ERROR_DEVICE_REMOVED || r == DXGI_ERROR_DEVICE_RESET {
                    rebuild = true;
                    if let Ok(n) = Gfx::new(frame) {
                        g = n;
                        if let Some(slot) = current { g.upload(slot_at(slot), stride) }
                    }
                    break;
                }
            }
            continue; // go round again for messages before waiting
        }
        unsafe {
            let at = -(wait.clamp(0, 250_000_000) / 100).max(1);
            SetWaitableTimer(timer, &at, 0, None, None, false)?;
            MsgWaitForMultipleObjectsEx(Some(&[sh.waker.handle(), timer]), 1000, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
}
