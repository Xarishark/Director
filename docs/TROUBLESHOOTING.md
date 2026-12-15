# Troubleshooting, logs and backups

## When a scene fails

**Options → View logs** opens the Logs page. A banner at the top shows the latest scene run, from the window or the CLI: red when it failed, with the step and the reason, green when it applied. Below it, each time Director ran (the window or a command line) is listed by day, newest first, with one card per thing it did. Failed actions are marked red and open by themselves; select any card to see its steps, their timings and details. Quiet, successful reads are folded into one "Routine activity" card. **Problems only** hides everything that went fine, the filter box finds a TV, scene or error by text, and **Copy** puts the entries shown on the clipboard for an issue. Look for the step that failed and whether the restore of your previous settings succeeded.

Turn on **Notify when CLI scenes fail** in Options to get a Windows notification when a scene started from a shortcut, script or Stream Deck fails. The notification names the scene, gives the reason and the step it stopped at; choosing it or **View details** opens that run's result in Director. With **Do not disturb** on, Windows only files it in the notification centre; to let it pop up anyway, add Director under **Settings → System → Notifications → Set priority notifications**.

Common causes:

- **A device didn't appear in time.** A TV's HDMI audio, or a screen that's slow to wake, can take longer than the device wait. Raise **Device wait (seconds)** in Options (up to 120 seconds).
- **RTSS isn't running.** A scene with an RTSS FPS limit stops at "Checking current settings" before changing anything. Open RTSS, or turn on **Skip the FPS limit if it can't be set** in Options to apply the rest of the scene without the limit. The same option covers an NVIDIA limit the driver refuses.
- **A display preset no longer matches your hardware.** A new cable, port or driver can change a screen's Windows device path. Edit the preset, or capture it again.
- **A saved audio device has a new ID.** Use **Relink device…** in the scene's Sound step. See [Sound](SOUND.md).
- **The TV didn't respond.** Check that it's on the same network, has the same IP address, and has network standby or mobile power-on enabled for Wake. See [TVs](TVS.md).
- **Wake works without a VPN but not with it.** Some VPNs block local network traffic while connected (often called a kill switch or "block LAN"). Turn on the VPN's option to allow local network access, or disconnect it to wake the TV. Director names the VPN as a likely cause when Windows refuses the wake packets. Many VPNs drop them silently instead, so Director can't always tell.

## Logs

**Options → Open logs folder** opens `%LOCALAPPDATA%\Director\Logs`. The app and the CLI both write there.

- `director.log` is the current file; up to four older files (`director.1.log` to `director.4.log`) are kept, each about 1 MiB.
- Each line is a JSON record with the time (UTC), process ID, operation ID, step, outcome and details. Open them in a text editor, or parse them as JSON lines.
- Logs contain device names and IDs, TV input IDs and Windows error codes. They never contain pairing keys, tokens, certificates, MAC addresses or raw TV messages.
- Logging never holds up a device change: if the disk is busy or full, records can be dropped, and the next record says how many.

A "request sent" record only means the command left Director; look for the acknowledgment and the final result separately. For TV controls, the original command error is kept apart from any later status check, so a timeout afterwards doesn't hide why the command failed.

## Crash reports

If Director closes unexpectedly, it saves a report in `Logs\Crashes` with the error, a backtrace, the Director and Windows versions and the last 40 log records. The next time it starts, it offers the report once:

- **Report on GitHub** opens a new issue in your browser with the summary, version and backtrace filled in. Nothing is sent until you submit it. The log lines stay in the file; attach it if you're happy to share them.
- **Report a problem** in Options opens a new issue for anything else.

Native crashes that bypass Rust's error handling appear only in Windows' Event Viewer, under Windows Logs → Application.

## TV compatibility reports

For Samsung and TCL TVs, **Export report…** in the TV editor (or `director tv report <tv>`) saves an allowlisted JSON report to `%LOCALAPPDATA%\Director\Reports`. It contains no keys, addresses or raw logs. See [Test a Samsung or TCL TV](TV_TESTING.md).

## Backups

**Options → Export backup** saves your scenes and display presets to one `.director-backup` file. **Restore backup** shows what it will replace before you confirm, and flags device links to review afterwards.

TV pairing keys are encrypted for your Windows account on this PC, so they're never included: after restoring on another PC, pair each TV again. Scene app paths and links come back as they were saved; review them before applying a scene.

To back up everything by hand, copy the `%LOCALAPPDATA%\Director` folder while Director is closed. TV pairings in that copy only work for the same Windows account on the same PC.
