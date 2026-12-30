Loopsaver 0.3.0 for Windows 10 and 11: portable copy
====================================================

ESC LOCKS THE PC. Make sure you know your Windows password or PIN first.

Start
-----
1. Extract the zip and double-click loopsaver.exe.
2. If Windows says it protected your PC, choose More info, then Run anyway.
   It says this because the app isn't signed. Some antivirus programs may
   also object, because blocking the keyboard looks suspicious to them.
3. Choose a video or GIF and press Start.

ESC        locks the PC and stops the video
BACKSPACE  restarts it (or returns to the shared position with clock sync on)

To try it without locking, open a terminal in this folder and run:

    .\loopsaver.exe --no-lock video.mp4

If you get stuck: press Ctrl+Alt+Del and choose Lock or Sign out. Lock also
stops the video.

Until ESC is pressed this is a screen cover, not a security lock.

Nothing is installed. To remove it, delete this folder and
%APPDATA%\Loopsaver, which holds your settings. There is also an installer,
loopsaver-windows-setup.exe, which adds Start menu entries.

README.md has the full guide, and CHANGELOG.md lists what changed.

Loopsaver is free software under the GNU GPL, version 3, with no warranty.
It includes FFmpeg 7.1.1 (LGPL 2.1 or later) and dav1d 1.5.1 (BSD 2-clause),
both unmodified. Source and licences are included.
