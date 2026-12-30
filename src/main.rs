#![cfg_attr(windows, windows_subsystem = "windows")]
mod config;
mod decoder;
mod gui;
#[cfg(unix)]
mod lock;
mod nettime;
mod player;
mod sys;
#[cfg(unix)]
mod watchdog;
#[cfg(unix)]
mod wayland;
#[cfg(windows)]
mod win32;
#[cfg(unix)]
mod x11;

use config::{Config, Fit};
use std::ffi::OsString;
use std::path::PathBuf;

const HELP: &str = "\
Loopsaver: loops a GIF or video silently on every display.

  loopsaver                 open the settings window
  loopsaver FILE            play FILE now
  loopsaver --start         play the file chosen in the settings window

Options:
  --fit, --fill, --stretch  how the picture meets the screen
  --clock                   sync to the time of day
  --no-clock                start from the first frame
  --no-lock                 ESC just quits, without locking (for testing)
  --check-time              compare this PC's clock with internet time
  --version, --help

";

const KEYS: &str = "While playing: ESC locks the PC and stops. BACKSPACE restarts.";

struct Args {
    cfg: Config,
    start: bool,
    no_lock: bool,
    child: bool,
}

fn parse(argv: &[OsString]) -> Result<Args, String> {
    let mut a = Args { cfg: Config::load(), start: false, no_lock: false, child: false };
    let mut only_files = false;
    for s in argv {
        match s.to_str() {
            Some("--") if !only_files => only_files = true,
            Some(o) if o.starts_with('-') && !only_files => match o {
                "--start" => a.start = true,
                "--fit" => a.cfg.fit = Fit::Fit,
                "--fill" => a.cfg.fit = Fit::Fill,
                "--stretch" => a.cfg.fit = Fit::Stretch,
                "--clock" => a.cfg.clock_sync = true,
                "--no-clock" => a.cfg.clock_sync = false,
                "--no-lock" => a.no_lock = true,
                "--player-process" => a.child = true,
                "-h" | "--help" => { println!("{HELP}{KEYS}"); std::process::exit(0) }
                "--check-time" => check_time(&a.cfg.time_server),
                "-V" | "--version" => { println!("loopsaver {}\nFree software under the GNU GPL version 3, with no warranty.", env!("CARGO_PKG_VERSION")); std::process::exit(0) }
                _ => return Err(format!("unknown option {o} (try --help)")),
            },
            _ => { a.cfg.file = Some(PathBuf::from(s)); a.start = true }
        }
    }
    Ok(a)
}

fn check_time(server: &str) -> ! {
    match nettime::check(server) {
        Ok(a) => {
            let ahead = (nettime::pc_clock() - sys::uptime() - a.offset) as f64 / 1e6;
            println!("{server} answered in {:.1} ms.", a.trip as f64 / 1e6);
            println!("This PC's clock is {:.1} ms {}. Clock sync will correct for that.",
                ahead.abs(), if ahead < 0.0 { "behind" } else { "ahead" });
            std::process::exit(0)
        }
        Err(e) => {
            println!("No internet time from {server}: {e:#}.\nClock sync will use this PC's own clock.");
            std::process::exit(1)
        }
    }
}

#[cfg(unix)]
extern "C" fn on_signal(_: i32) {
    player::TERMINATE.store(true, std::sync::atomic::Ordering::SeqCst);
}

fn main() {
    #[cfg(windows)]
    win32::use_parent_console();
    let argv: Vec<OsString> = std::env::args_os().skip(1).collect();
    let args = parse(&argv).unwrap_or_else(|e| fail(&e));
    if !args.start && !args.child {
        if let Err(e) = gui::run(args.cfg) { fail(&e.to_string()) }
        return;
    }
    play(&argv, args)
}

#[cfg(windows)]
fn play(argv: &[OsString], args: Args) {
    if args.child {
        let code = player::run(&args.cfg, args.no_lock).unwrap_or_else(|e| {
            let m = format!("{e:#}");
            eprintln!("loopsaver: {m}");
            win32::show_error(&m);
            player::EXIT_NOT_STARTED // the watchdog still locks if the screen was covered
        });
        win32::quit(code)
    }
    if !win32::single_instance() { fail("already playing") }
    match win32::watchdog::run(argv, args.no_lock) {
        Ok(c) => std::process::exit(c),
        Err(e) => fail(&format!("{e:#}")),
    }
}

#[cfg(unix)]
fn play(argv: &[OsString], args: Args) {
    // Being told to quit means "lock, then quit".
    for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe { libc::signal(s, on_signal as *const () as libc::sighandler_t) };
    }
    if args.child {
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
        let code = player::run(&args.cfg, args.no_lock).unwrap_or_else(|e| {
            eprintln!("loopsaver: {e:#}");
            player::EXIT_NOT_STARTED // the watchdog still locks if the screen was covered
        });
        // Leave without waiting for the decoder thread.
        unsafe { libc::_exit(code) }
    }
    let _guard = match watchdog::single_instance() {
        Ok(Some(f)) => f,
        Ok(None) => fail("already playing"),
        Err(e) => fail(&e.to_string()),
    };
    match watchdog::run(argv, args.cfg.lock_command.clone(), args.no_lock) {
        Ok(c) => std::process::exit(c),
        Err(e) => fail(&format!("{e:#}")),
    }
}

fn fail(m: &str) -> ! {
    eprintln!("loopsaver: {m}");
    #[cfg(windows)]
    win32::show_error(m);
    std::process::exit(2)
}
