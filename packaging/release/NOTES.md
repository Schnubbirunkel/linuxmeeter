Fork of [dslapelis/linuxmeeter](https://github.com/dslapelis/linuxmeeter).

## New in 0.6.15

- **Minimized means off.** Minimizing the window now stops the animations and the level data completely, as closing it to the tray already did. Before, they kept running, on Wayland at almost the full cost. The same happens on Wayland when the desktop does not show the window for another reason, for example on another virtual desktop. Everything runs again as soon as the window is back. Audio is not affected.
- With the phone remote connected, a hidden window no longer receives level data either.

## New in 0.6.14

- **Themes.** Settings → Theme has four new looks besides the standard one: **Silver 82 (dark)**, a hi-fi rack in dark brushed metal with a spectrum display per channel (measured from the audio, not made up), **Phosphor terminal**, a green tube monitor with a level trace in the title bar, **RGB night**, where every channel has its own colour and light behind it that follows the level, and **Console 78**, a studio desk with wooden cheeks, lit buttons and swinging VU needles. The choice applies at once and is remembered.
- **A little more motion in the standard theme.** Faders glide when a profile, a shortcut or the phone moves them, panels, menus and new strips fade in, and the clip lamp glows with the signal.
- Animations stop in silence and while the window is hidden.

## New in 0.6.13

- **Linuxmeeter tells you about updates.** It looks for a new version shortly after starting and every three hours, on the channel chosen in Settings, and shows a banner at the top of the window. UPDATE installs it right there, NOTES opens the release page, LATER hides that version until the next start. While the window is hidden you get one desktop notification per version instead (if notifications are on).

## New in 0.6.12

- **Programs stay on their strip when PipeWire restarts.** They come back a moment before Linuxmeeter's devices do, so a browser you had put on the second strip landed on the default one until it started a new stream. Linuxmeeter now remembers which of its devices each program was on and moves it back within the first minute after reconnecting.

## New in 0.6.11

- **Linuxmeeter reconnects when PipeWire restarts.** Until now the mixer was dead after a PipeWire restart or crash until you restarted the app. It now shows its channels as offline, tries again every second, and comes back with the same devices, routes, levels, mutes and solo as before. Changes you make in the meantime are applied once it is back, and DEFAULT OUT is taken again. Programs that were playing may have to reconnect on their own.
- **It can be started before PipeWire is running** and waits for it.

## New in 0.6.10

A round of bug fixes.

- **A fader pulled all the way down is silent.** The bottom position (-∞) never reached the mixer, so the channel stayed at the last level before it, or did not change at all when you clicked straight to the bottom.
- **Phone remote: "NEW CODE" works.** It failed with "port is already in use", or phones with the old code could stay connected. Switching the remote off and on again quickly had the same problem. A phone on a slow connection no longer gets stuck on an old mixer state.
- **Sound on mono outputs.** A bus playing to a mono device (a Bluetooth headset in call mode), or set to the same channel for left and right, was silent. It now gets both sides.
- **Gate, compressor and limiter changes are saved right away** (within 5 s) instead of only on exit or with the next other change.
- **Profiles are safer.** An unreadable profile is kept as `<name>.toml.damaged` instead of being overwritten, and it no longer costs you the "Default" profile. "Save as new profile" refuses a name that already exists.
- **First start uses your default output and microphone**, not an arbitrary device, and the mixer also comes up when the sound card appears later.
- **Restoring a backup** no longer loses Plasma's own volume-key bindings, and applies the phone remote's settings at once.
- Smaller fixes: `ctl export` / `import` paths are relative to where you run the command; autostart switched on right after a package update points to the right program; DEFAULT OUT keeps working after WirePlumber restarts; the clock helper survives a PipeWire hiccup; a shortcut that is refused keeps its old keys; the window no longer freezes while the mixer starts.

## New in 0.6.9

- **Hide the channel selectors** (contributed by Ohems). Settings has a new "Channel selectors" switch. Set it to OFF and the `L:` / `R:` buttons and the Mono / Stereo / Error badges disappear from the strip and bus headers right away. It is ON by default, so nothing changes unless you turn it off, and it is included in backups.

## New in 0.6.8

- **Pick the channels of a multi-channel interface** (contributed by Ohems). Hardware inputs and A buses on a device with more than two channels (for example a TASCAM US-16x08, or a Pro Audio card) show `L:` / `R:` buttons: click to choose which device channel feeds left and right, the same channel on both for mono, or `-` to leave a side unconnected. Stereo and mono devices show a "Stereo" / "Mono" badge instead.
- **Hardware inputs are connected by Linuxmeeter itself**, like the outputs since 0.6.6, so the chosen channels are really what you hear. Changing an input's device or channels no longer reloads it, and changing a bus's channels no longer causes a dropout.
- Buses are now as wide as input strips, so the window is a little wider.

## New in 0.6.7

- **Sound on Pro Audio devices.** A bus can now play to a device whose card is set to the "Pro Audio" profile (for example the TV, which needs it to detect the source correctly). Pro Audio numbers its channels `AUX0`, `AUX1`, … instead of left/right, so Linuxmeeter connected nothing and the TV stayed silent. Left now goes to `AUX0` and right to `AUX1`; a Pro Audio microphone feeds a hardware input the same way.
- **Buses follow the card's profile switch.** When the TV's card switches between its normal HDMI profile and Pro Audio, the bus stays on the same HDMI port (`hdmi-stereo-extra2` ↔ `pro-output-8`) instead of guessing by name.

## New in 0.6.6

- **No more crash when switching profiles** after an output device went missing. When a bus's device was not there (for example the TV on a different HDMI port), the session manager removed that whole bus, and the next profile switch crashed Linuxmeeter.
- **Outputs are connected by Linuxmeeter itself.** A buses no longer depend on the session manager: they always play to their own device, reconnect when it comes back, and follow a renamed port of the same card (DisplayPort `hdmi-stereo` → HDMI `hdmi-stereo-extra2`). Without the TV bus, the clock had moved to another device and the speakers dropped out; that is gone too.
- **Bus outputs apply to every profile.** Picking a device for a bus (Speakers, Headphones, TV…) now holds in all profiles, not just the current one.

## New in 0.6.5

- **Virtual channels keep their volume across profiles.** Switching profiles (window, tray, shortcut, phone or `ctl`) no longer resets the faders of the virtual channels: each one keeps the level it had. Hardware inputs and buses still come from the profile.

## New in 0.6.4

- **Tray: left click opens the mixer**, right click opens the menu. Before, a left click could only open the menu.
- **Starts without a tray**: on a desktop with no system tray (no StatusNotifier service) linuxmeeter now starts anyway. Closing the window then quits, since nothing could bring it back.
- **Safer updates**: the in-app updater only installs packages from this repository's GitHub releases, for your system, with a sha256 checksum that is checked again as root right before installing.
- **Safer phone remote**: constant-time key check, WebSocket origin check, at most 8 phones, carrier-grade-NAT addresses only over Tailscale, and phones can switch only to saved profiles. `app.toml`, which holds the remote key, is now readable by you only.

## New in 0.6.3

- **Clock helper: no more false alarms at start.** Building the mixer, PipeWire restarting or a device waking up (a TV over HDMI, for example) makes followers count a short burst of errors. That was enough for a warning — every start. Now a device is only reported when its errors keep climbing for 30 s, and never in the first minute after start.
- **Reset buffers**: Settings → Clock shows the devices by name and has *RESET BUFFERS*, which removes every larger-buffer rule at once (clock rules stay). Single rules still have *UNDO*. Command line: `linuxmeeter ctl clock-reset-buffers`.

## New in 0.6.2

- **Clock helper: no more tie between two leaders.** When a device drops out following a device that already sets the clock on purpose (e.g. a wireless lavalier following a headset that was given the clock), giving it the clock too would only tie the two — one of them would drop out again. The helper now offers a **larger buffer** for that device instead (ALSA period and headroom 1024): it keeps following, cleanly, with a little more delay on that device only. The banner also names the device it follows. Settings → Clock lists both kinds of rule; `ctl clock-buffer <card>` does it from the command line.

## New in 0.6.1

- **Fix: changes in an input strip's EQ window did nothing in 0.6.0** (the window called itself instead of sending the change). The output EQ was not affected.

## New in 0.6.0

- **Output EQ on the speaker / headphone buses (A1–A4)**: the new *EQ* button under a hardware bus's limiter opens the familiar EQ window for that output. Use it when your speakers or headset don't sound right: it changes only what you hear on that device. The virtual microphones (B buses) — what OBS, Discord and recordings get — stay untouched, and so do the input strips. Every output has its own correction, saved per profile; *COPY TO…* copies it to the other outputs. The bus limiter comes after the EQ, so a boost cannot clip.

## New in 0.5.3

- **Copy an EQ to other strips**: in the EQ panel, *COPY TO…* gives another strip — or all strips — this strip's complete EQ: every point, the voice color and on/off. Set it up once, use it everywhere.

## New in 0.5.2

- **Volume keys per profile**: Settings → Volume keys picks which hardware output the keyboard's volume keys and a headset's volume wheel control in the current profile — onboard sound, USB headset, HDMI … — or, as before, whatever the desktop uses. Switch profile and the keys follow. With DEFAULT OUT on, the keys used to move linuxmeeter's System strip; now they can turn the headset itself up and down, with KDE's volume display. On KDE Plasma linuxmeeter takes the keys over from Plasma's volume control while a profile has a main output, and gives them back when it has none or linuxmeeter quits (also on logout). `linuxmeeter ctl volume-keys <output|default>` and `ctl device-volume up|down|mute` do the same from scripts or other desktops.

## New in 0.5.1

- **Clock helper for crackling / robot voice**: when devices play or record together, one sets the clock and the others follow. Some — wireless USB headsets above all — cannot follow cleanly and crackle or sound like a robot. linuxmeeter now notices (it reads the same error counters as `pw-top`), shows a banner and a desktop notification, and with one click lets that device set the clock instead (a WirePlumber rule; PipeWire and linuxmeeter restart). Settings → Clock lists these devices and can undo it.

## New in 0.5.0

- **Phone remote**: Settings → Phone remote → scan the QR code. Your phone's browser becomes a remote: faders, mute, "microphones live/muted" and profiles for every strip and bus, with live level meters. No app needed. Only devices on your home network that scanned the code (it contains a random key) can connect; "New code" locks out every phone that had the old one.
- **Updates from inside the app**: Settings → Updates shows your version, checks GitHub, and installs with one click (Arch and Debian; asks for your password, then restarts linuxmeeter). Choose *Releases* or *Every push* — the latter follows every change pushed to main as soon as it is built.

## New in 0.4.1

- **Fix: the microphone warning tone did not play** on real hardware. The tone's stream was closed after a fixed 0.8 s — before a sound card waking from standby (or a Bluetooth headset) was ready. It now stays until the tone has actually played.
- **Bus limiter ON/OFF button** next to its knob. Moving the knob no longer switches the limiter back on.
- **Fix: buses were about 2 dB quieter than set.** LSP's limiter defaults (automatic level regulation and gain boost) changed the level even far below the threshold. Below the threshold the limiter is now transparent; it only acts on peaks above it.

## New in 0.4.0

- **Debian package**: `linuxmeeter_0.4.0_amd64.deb` for Debian 13 (trixie). Built, installed with apt and smoke-tested on trixie with PipeWire, WirePlumber and the real LSP plugins.
- **Microphone warning tone**: two short notes on your speakers when the microphones are muted (falling) or go live again (rising) — from the tray, a shortcut, the command line or the M button. Played straight to the speakers, never into a virtual mic. Can be turned off in Settings.
- **Fix: stereo could collapse to mono (+6 dB)**: when PipeWire reported no channel names on a route, every output was linked to every input. Channels are now always declared and paired correctly.
- **Fix: profile-switch notifications on KDE**: Plasma silently swallowed notifications that replaced an expired one, so later switches showed nothing.

## In 0.3.0

Add/remove strips and buses (up to 16 strips, A1–A4, B1–B3), devices visible in KDE's volume applet, EQ with up to 12 points incl. low/high cut, gain-reduction displays for limiter, compressor and gate, global shortcuts set inside the app, tray menu (mute all mics, profiles), backup export/import.

## Install

**Arch Linux**

    sudo pacman -U linuxmeeter-*-x86_64.pkg.tar.zst

**Debian 13 (trixie)**

    sudo apt install ./linuxmeeter_*_amd64.deb

Both pull in PipeWire, WirePlumber, `lsp-plugins-lv2` and the WebKitGTK / tray libraries.
