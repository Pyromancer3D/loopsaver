# Changelog

Newest first. Versions before 0.3.0 were test builds and weren't published here.

## 0.3.1 (2026-12-29)

### Added
- The settings window shows the version number at the bottom.

## 0.3.0 (2026-12-29)

First release for both Linux and Windows, and the first one published on GitHub. It
combines the two betas below.

### Changed since 0.3.0-beta.2
- Licensed under the GNU GPL, version 3, so shared copies must stay open source.
- Notices for all bundled libraries and fonts are included.
- `--version` shows the licence.

### Tested
- Windows: a tester confirmed that input is blocked, ESC locks the PC, the video
  returns to the front after Ctrl+Alt+Del, and everything works normally after
  signing back in.

## 0.3.0-beta.2 (2026-12-29)

The Windows version now blocks input and locks the PC.

### Added
- **Windows: input blocking.** Keys, clicks, scrolling, pointer movement and touches
  do nothing during playback, except ESC and BACKSPACE. Edge swipes are turned off
  over the video, and a key held down at the start isn't left "stuck" afterwards.
- **Windows: ESC locks the PC.** The video stops once Windows confirms the lock.
  Win+L, or Lock from Ctrl+Alt+Del, also stops it.
- **Windows: crash and freeze guard**, matching Linux.
- **Windows: locks before sleep**, including on laptops that only report the screen
  turning off.
- **Windows: installer** for one account, without administrator rights. The portable
  zip is still available.
- This changelog, and a README covering both systems.

### Changed
- Windows: the video takes back focus if something else grabs it.
- Windows: Alt+F4 no longer closes the video.

Nothing changes for Linux in this version.

## 0.3.0-beta.1 (2026-12-29)

First Windows build, and clock sync that no longer relies on each PC's clock.

### Added
- **Windows 10 and 11: first test build**, with playback on every display, the
  settings window, BACKSPACE and clock sync. ESC only quit, and nothing was blocked.
- **Internet time for clock sync** on both systems. Small corrections are eased in
  so the video doesn't jump. Without a connection it silently uses the PC's clock.
- `--check-time` shows how far off a PC's clock is.
- `time_server` setting.

### Changed
- Code shared by both systems was separated from the Linux-only code.
- PCs using clock sync together should all have this version or later.

## 0.2.1 (2026-12-29)

### Fixed
- The enlarged "find my cursor" arrow no longer appears over the video when the mouse
  is shaken, on KDE or with Cinnamon's Mouse Shake Zoom extension. The pointer is now
  held still during playback.

## 0.2.0 (2026-12-29)

### Added
- **Cinnamon and X11 support.** The first version only worked on Wayland.
- Locking through Cinnamon's own screen locker.
- The PC is locked before it goes to sleep during playback.

## 0.1.0 (2026-12-29)

First version, for Linux desktops using Wayland.

### Added
- Silent, endless looping of videos and GIFs on every display, in sync.
- ESC locks the PC, and playback stops once the lock is confirmed.
- BACKSPACE restarts the video.
- All other keyboard and mouse input is ignored.
- Clock sync, based on each PC's own clock.
- A watchdog that locks the PC if the player crashes or freezes.
- Settings window, command line options, and an installer that doesn't need root.
