# Loopsaver

Loops a video or GIF silently on every display, in sync, until you lock the PC.
Think of it as a screensaver you start yourself, with your own video.

It is a native program on both Linux and Windows. It has its own video decoder,
so it doesn't need or control another player.

Download it from the [Releases page](https://github.com/Pyromancer3D/loopsaver/releases).
[CHANGELOG.md](CHANGELOG.md) lists what changed in each version.

## Features

| Feature | What it does |
|---|---|
| Endless loop | Plays a video or GIF over and over. |
| No sound | The audio track is never opened. |
| Every display | Covers all displays, whatever their sizes, and adjusts if one is plugged in or unplugged. |
| Displays in sync | Each frame is decoded once and shown everywhere, so displays can't drift apart. |
| Input blocked | Keys, clicks, scrolling and pointer movement do nothing, except the two keys below. |
| ESC locks | Asks the desktop to lock, and stops the video only once the lock is confirmed. |
| BACKSPACE restarts | Goes back to the first frame, so several people can line up by hand. |
| Clock sync | PCs playing the same file line up by themselves, using internet time. Works across Linux and Windows. |
| Crash and freeze guard | A second process watches the player. If it crashes or freezes, the PC is locked and the player closed. |
| Locks before sleep | If the PC goes to sleep during playback, it is locked first. |
| Stays awake | The display doesn't dim or turn off while playing. |
| Picture size | Fit (black bars), Fill (crops the edges) or Stretch. Rotated phone videos show upright. |
| Settings window | Choose the file, picture size and clock sync, then press Start. Shows the version number at the bottom. |

## Keys while playing

| Key | What it does |
|---|---|
| **ESC** | Locks the PC and stops |
| **BACKSPACE** | Restarts, or returns to the shared position with clock sync on |

## Install

### Linux

    tar xzf loopsaver-linux-x86_64.tar.gz
    cd loopsaver-0.3.1
    ./install.sh

Everything goes in your home folder and root isn't needed, so this also works on
Bazzite. To update, run `./install.sh` from the new version. To remove it, run
`./install.sh --uninstall`.

### Windows

Run `loopsaver-windows-setup.exe`. It installs for your account only and
doesn't need administrator rights. Remove it from Settings > Apps.

Or extract `loopsaver-windows-portable.zip` and run `loopsaver.exe` without installing.

Loopsaver isn't signed, so Windows may say it protected your PC. Choose
**More info**, then **Run anyway**. On some Windows 11 PCs, Smart App Control
blocks unsigned programs completely, with no such button.

## Use

Open **Loopsaver** from the app menu or Start menu, choose a file and press Start.

**For your first try, use `--no-lock`.** ESC then just quits instead of locking:

    loopsaver --no-lock video.mp4

### From a terminal

| Command | What it does |
|---|---|
| `loopsaver` | Opens the settings window |
| `loopsaver video.mp4` | Plays a file now |
| `loopsaver --start` | Plays the file chosen in the settings window |
| `--clock`, `--no-clock` | Turns clock sync on or off for this run |
| `--fit`, `--fill`, `--stretch` | Sets the picture size for this run |
| `--no-lock` | Makes ESC quit without locking |
| `--check-time` | Shows how far off this PC's clock is |
| `--help`, `--version` | Shows help or the version |

If the command isn't found, use the full path:

- Linux: `~/.local/bin/loopsaver`
- Windows: `& "$env:LOCALAPPDATA\Programs\Loopsaver\loopsaver.exe"` in PowerShell

### Keyboard shortcut

- **KDE:** System Settings > Keyboard > Shortcuts > Add New > Command or Script
- **Cinnamon:** Keyboard > Shortcuts > Custom Shortcuts
- **Windows:** in the Start menu, find *Loopsaver - start playing*, open its file
  location, then right-click > Properties > Shortcut key

On Linux, use the full path in the shortcut, for example
`/home/YOU/.local/bin/loopsaver --start --clock`.

## Clock sync

Turn on **Sync to the clock**, or use `--clock`, on each PC. The file must be
identical on all of them, and they must all run version 0.3.0 or later.

Each PC asks `time.cloudflare.com` for the time and adjusts its own playback. The
PC's clock is never changed. If the server can't be reached, the PC's own clock is
used silently, and Loopsaver keeps trying in the background. It contacts nothing
unless clock sync is on or you run `--check-time`.

## What to expect

**This is a screen cover, not a security lock, until you press ESC.** It keeps
people and pets from disturbing the PC, but it won't stop someone determined.

### Linux

| Desktop | What to expect |
|---|---|
| KDE Plasma (Wayland) | Full support: a true overlay with shortcuts blocked. Used on CachyOS and Bazzite. |
| Cinnamon (X11) | Full support. Used on Debian 12. Use the normal session, not the Wayland one, which may not be able to lock. |
| Other X11 desktops | Should work if the desktop has a screen locker Loopsaver knows. Not tested. |
| Sway, Hyprland | Playback tested on Sway only. Needs a `lock_command`, see Settings below. |
| GNOME (Wayland) | Not tested. Uses full-screen windows with weaker blocking, and GNOME may ask permission. |

- On X11 it won't start while a menu is open. Close the menu and try again.
- After a freeze on X11, the desktop can show briefly just before the PC locks.
- Ctrl+Alt+F3 still opens a text console, on purpose.

### Windows 10 and 11

- 64-bit Intel and AMD PCs only.
- Blocking, ESC and locking have been tested on a real PC. Locking on sleep and touch
  blocking are built in but haven't been confirmed on real hardware yet.
- **Ctrl+Alt+Del can't be blocked.** Windows keeps it for itself, and it is your way
  out if something gets stuck. Choosing Lock there also stops playback.
- **Win+L locks the PC**, just like ESC.
- Three- and four-finger touchpad swipes and some system popups may show briefly.
  The video should come back to the front within about a second.
- Administrator (UAC) prompts appear over the video.
- Antivirus programs may object, because blocking the keyboard looks suspicious.

### Both

- Decoding uses the CPU. 1080p at 60 fps is fine on ordinary PCs. 4K at 60 fps may
  drop frames on slower ones.
- HDR video plays but looks washed out.

## Files it plays

GIF, MP4, M4V, MOV, WebM and MKV containing H.264, H.265, VP8, VP9, AV1, MPEG-4 or
MJPEG video.

## If something goes wrong

- **The player crashes or freezes:** the PC locks and the player closes. A freeze is
  noticed after about 6 seconds.
- **ESC doesn't lock:** the video keeps covering the screen. Press ESC to try again.
- **Stuck on Linux:** press Ctrl+Alt+F3, log in, run `pkill loopsaver`, then go back
  with Ctrl+Alt+F1 or F2.
- **Stuck on Windows:** press Ctrl+Alt+Del and choose Lock or Sign out.

## Settings

The settings window writes these for you:

- Linux: `~/.config/loopsaver/config.json`
- Windows: `%APPDATA%\Loopsaver\config.json`

Two settings are only in the file:

- `"time_server"`: another time server for clock sync
- `"lock_command"` (Linux only): the command that locks the screen on desktops
  without a built-in locker, such as `"swaylock"`

Set the environment variable `LOOPSAVER_DEBUG=1` to print playback statistics.

## Building from source

Both versions come from this one Rust project. `build-deps.sh` first builds a small,
static copy of FFmpeg and dav1d. It needs a C compiler, make, nasm, meson, ninja,
pkg-config and curl.

**Linux:**

    ./build-deps.sh
    LOOPSAVER_DEPS=$PWD/deps cargo build --release

**Windows**, built on Linux with mingw-w64 and Rust's `x86_64-pc-windows-gnu` target:

    ./build-deps.sh windows
    LOOPSAVER_DEPS=$PWD/deps-windows cargo build --release --target x86_64-pc-windows-gnu

The installer is made with NSIS from `packaging/windows/installer.nsi`.

| Path | Contents |
|---|---|
| `csrc/decode.c`, `src/decoder.rs` | Decoding, looping and keeping frames ready |
| `src/nettime.rs` | Internet time for clock sync |
| `src/player.rs`, `src/sys/` | Code shared by every display system |
| `src/wayland.rs`, `src/x11.rs` | Linux display, input and keys |
| `src/lock.rs`, `src/watchdog.rs` | Linux locking and the crash guard |
| `src/win32/` | Windows display, input, locking and crash guard |
| `src/gui.rs` | The settings window |

## Licences

Loopsaver is free software under the [GNU General Public License, version 3](LICENSE).
You may use, change and share it. If you share it, changed or not, you must pass on
the source code under the same licence. It comes with no warranty.

The programs also include these, all compatible with that licence:

- FFmpeg 7.1.1 (LGPL 2.1 or later) and dav1d 1.5.1 (BSD 2-clause), both unmodified
  and built by `build-deps.sh`
- Rust libraries under MIT, Apache 2.0 and similar licences
- The settings window's fonts (Ubuntu Font Licence, SIL Open Font License and others)

Their notices are in `packaging/licences`.
