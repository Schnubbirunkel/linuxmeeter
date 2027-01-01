# linuxmeeter

A VoiceMeeter-style virtual audio mixer for Linux, built natively on
**PipeWire**. Route any app or microphone through gated, compressed, EQ'd
channel strips into hardware outputs and virtual microphones that Discord,
OBS, or any recorder can use.

This is a fork of [dslapelis/linuxmeeter](https://github.com/dslapelis/linuxmeeter)
with as many strips and buses as you need, renaming, profile switching, a
12-point EQ (also on the speaker and headphone outputs), gain-reduction displays, global shortcuts, a phone remote, desktop
notifications, a microphone warning tone, volume keys that follow the profile's
hardware output, a helper for crackling wireless headsets, backups, in-app updates, and packages for Arch, Debian and Fedora.

![linuxmeeter](docs/screenshot.png)

More looks to choose from in Settings → Theme:

| Silver 82 (dark) | Phosphor terminal |
|---|---|
| ![Silver 82 (dark)](docs/screenshot-theme-silver.png) | ![Phosphor terminal](docs/screenshot-theme-phosphor.png) |
| **RGB night** | **Console 78** |
| ![RGB night](docs/screenshot-theme-rgb.png) | ![Console 78](docs/screenshot-theme-console.png) |

## Install

Download the package for your system from the
[Releases page](https://github.com/Schnubbirunkel/linuxmeeter/releases).

**Arch Linux** — `linuxmeeter-*.pkg.tar.zst`:

```sh
sudo pacman -U linuxmeeter-*.pkg.tar.zst
```

**Debian 13 (trixie)** — `linuxmeeter_*_amd64.deb`:

```sh
sudo apt install ./linuxmeeter_*_amd64.deb
```

**Fedora 44 and newer** — `linuxmeeter-*.x86_64.rpm`:

```sh
sudo dnf install ./linuxmeeter-*.x86_64.rpm
```

They pull in what they need (PipeWire, WirePlumber, `lsp-plugins-lv2`,
WebKitGTK 4.1, GTK 3, the Ayatana tray library). Other distributions: build
from source (below).

## Features

### Mixer

- **Input strips** — hardware strips capture real devices (mic, line in);
  virtual strips appear as output devices apps can play into
  (System / Music / Chat out of the box)
- **Add and remove strips and buses** — "+" beside Hardware / Virtual /
  Buses, × in a strip's header (click twice). Up to 16 strips; buses A1–A4
  play to hardware outputs, B1–B3 are **virtual microphones** (post-limiter)
  for Discord, OBS and others
- **Rename anything** — double-click a strip or bus name. The new name is
  also what other programs show for the device (Discord, OBS, KDE's volume
  control); programs using it are moved back after the device is re-created
- **Shown in KDE's volume applet** — the virtual devices appear like sound
  cards, without "Show virtual devices"
- **Routing matrix** — one button per bus on every strip, applied as live
  PipeWire links; mute/solo; peak/RMS metering with clip latch at 30 fps
- **Default-output takeover** — one click makes the System strip your
  default sink so *all* desktop audio flows through the mixer

### Sound

- **Noise suppression** — RNNoise on any input strip, one switch in the dynamics
  panel: removes fans, hum and hiss behind a voice. Built in, no extra package
- **Per-strip DSP** — gate, compressor (with transfer-curve editor), EQ and a
  VoiceMeeter-style **voice color** XY pad, all [LSP](https://lsp-plug.in)
  LV2 plugins inside PipeWire filter-chains; a limiter on every bus
- **EQ with up to 12 points** — double-click the curve to add one, double-click
  a point (or ×) to remove it, click its name to switch between peak, low/high
  shelf, low cut and high cut; drag for frequency and gain, mouse wheel for Q.
  *COPY TO…* gives another strip (or all of them) the same EQ
- **Output EQ for your speakers and headphones** — every hardware bus (A1–A4)
  has its own EQ to correct how that device sounds to you; the virtual
  microphones (what OBS or Discord get) are not affected

  ![Output EQ](docs/screenshot-output-eq.png)

  ![EQ panel](docs/screenshot-eq.png)

- **See what the dynamics do** — a gain-reduction bar under every bus limiter;
  in the dynamics panel the live input level moves along the compressor
  curve, next to its gain reduction, and the gate shows the level against its
  threshold and whether it is open

  ![Dynamics panel](docs/screenshot-dyn.png)

### Control

- **Profiles** — switch, save as new and delete from the menu in the top bar
  or the tray. Profiles with the same strips switch without interrupting
  audio. Everything persists to `~/.config/linuxmeeter/` (TOML,
  hand-editable)

  ![Profile menu](docs/screenshot-profiles.png)

- **Volume keys per profile** — choose which hardware output the keyboard's
  volume keys and a headset's volume wheel control (onboard, USB headset,
  HDMI …) or leave them with the desktop; switching profile switches the
  device. On KDE Plasma linuxmeeter borrows the keys from Plasma's volume
  control while needed (with its volume display) and gives them back on quit

- **Global shortcuts** — set keys in Settings (gear icon): mute and ±5 % per
  strip and bus, mute all microphones, next/previous profile. On KDE Plasma
  they work everywhere, also with the window hidden, and show up in System
  Settings → Shortcuts. On other desktops, bind the `linuxmeeter ctl …`
  commands Settings lists to keys in the desktop's own shortcut settings
- **Phone remote** — Settings → Phone remote, scan the QR code: your phone's
  browser becomes a second screen for the mixer, upright or on its side, with
  live meters and the theme of the window. Faders, mute, solo, routing, EQ,
  dynamics, limiter, devices, app routing, profiles and settings all work from
  there. Add the page to the home screen and it opens without an address bar and
  stays paired. An optional screen saver protects OLED screens from burn-in while
  the faders stay in view. No app; runs in current phone browsers and back to iOS 12. Only
  devices on your network with the code's key connect. The connection is not
  encrypted, so others on the same network could read along (device, profile and
  program names); switch it on only in networks you trust

  <img src="docs/screenshot-phone.png" alt="Phone remote" width="600">

- **Any window size** — the window fits itself to the channels until you resize or
  maximize it; then it keeps your size (Settings → Window size → FIT goes back)
- **Updates in the app** — a banner in the window tells you when there is a new
  version, and one click installs it (Arch, Debian and Fedora, but not
  Fedora's Atomic editions; password prompt, then a restart). Settings → Updates
  checks by hand and picks what to follow: the releases, or every push to main
- **Clock helper** — a device that crackles or sounds like a robot because it
  follows another device's clock (common with wireless USB headsets) is
  detected; one click lets it set the clock instead — or, if what it follows
  already sets the clock on purpose, gives it a larger buffer (Settings →
  Clock to undo)
- **Microphone warning tone** — two short notes on your speakers when the
  microphones are muted (falling) or go live (rising), however you did it;
  played straight to the hardware, never into a virtual mic (can be turned off)
- **Desktop notifications** — profile switches and shortcut actions show a
  notification even while the window is hidden (can be turned off)
- **Tray** — left click shows the mixer; the right-click menu mutes all
  microphones, switches profile or quits; close-to-tray and optional autostart keep your devices alive from login
- **Themes** — the standard look, a dark hi-fi rack with a spectrum per channel,
  a green terminal, RGB light, a studio desk with VU needles, Catppuccin Mocha
  and Tokyo Night. Animations stop in silence and while the window is hidden
- **Backup** — export / import every profile and setting as one file
- **Command line** — `linuxmeeter ctl` controls the running mixer:
  `toggle-mute`, `volume-up|down <channel> [percent]`, `toggle-mute-mics`,
  `toggle-denoise`, `profile <name>`, `profile-next`, `rename`, `add-strip`, `add-bus`,
  `export <file>`, `import <file>`, `list` … (`linuxmeeter ctl help`)

  ![Settings](docs/screenshot-settings.png)

- **Clean by design** — all virtual devices live in-process and vanish
  completely when the app exits; WirePlumber is never left managing our
  volumes

### Remember where apps play

Start playback and open **APPS**. Choose a virtual strip to move all streams
with that exact `application.name` (or `node.name` if absent). Browser profiles
can share a name. **Shared** also finds similar spellings, which stay separate.
**Current output** comes from graph links. **Off route** finds missing strips
and streams outside their saved destination. Use **Reapply** after a manual move,
or **No rule** to hand the stream back to session policy.

With **Settings → Same app routing in all profiles** the rules follow you
through every profile switch (strips are matched by number, else by name).
Otherwise rules belong to the active profile. They apply even when a program returns
minutes later. Switching to a profile without a rule releases the previous
assignment on open streams. Closed apps have no stream to reset. Clearing a
closed rule or changing profiles while the app is closed leaves WirePlumber's
own remembered output intact, which can be the same strip. To reset that
choice too, clear the rule during playback or move the stream manually.

WirePlumber remembers outputs by `media.role` where a program sets one, so a
program without a rule can start on the strip of another with the same role.

A missing strip stays listed until you restore,
replace or clear it. Linuxmeeter does not choose a substitute. WirePlumber
may select its own default or remembered output.

The mixer hints the target on stream creation and checks again after startup
(about 400 ms). Manual moves then stand until reapply, stream or sink recreation,
profile load or service restart. Session policy can still override a request,
and a stream may briefly play elsewhere. When the session manager goes away
or returns, the mixer releases its own links for about half a second so the
manager can reconfigure the ports, then restores the current routing matrix. This is not an isolation guarantee.
A dead client may need restarting before it creates a stream. Recording streams
and unassigned playback keep the existing 60-second reconnect behavior.

Older profiles load with no rules. Profile files and backups include saved app
names. The phone remote shows and changes them too. Back up before downgrading,
since older versions can discard assignments on save.

## Requirements

- PipeWire ≥ 1.0 with WirePlumber and filter-chain LV2 support (Arch:
  `pipewire-audio`; Debian: `libspa-0.2-modules`; Fedora:
  `pipewire-module-filter-chain-lv2`)
- `lsp-plugins-lv2` (gate/compressor/EQ/limiter DSP)
- `webkit2gtk-4.1`, `gtk3`, `libayatana-appindicator` (UI shell + tray)
- For in-app global shortcuts: KDE Plasma (its `kglobalaccel` service)

## Building

```sh
pnpm install
pnpm tauri dev          # development (mixer runs against your live graph)
pnpm tauri build --no-bundle   # release binary at target/release/linuxmeeter
```

Arch users: see `packaging/PKGBUILD` (git build) or `packaging/release/PKGBUILD`.

## Development notes

- `make test-policy` optionally checks routing with a private PipeWire daemon,
  WirePlumber 0.5 policy (no hardware monitors), pipewire-pulse and D-Bus.
  Requires `pw-cat`, `pw-dump`, `pw-metadata`, `pacat`, `pactl` and
  `dbus-run-session`. Allow two minutes for the late playback test.

- `pnpm dev` in a plain browser runs the full UI against a **mock backend**
  with simulated meters — the design-iteration environment.
- The workspace splits into `lm-protocol` (shared types), `lm-engine`
  (all PipeWire code, testable headless — see `examples/`), and `src-tauri`
  (shell + IPC).
- `cargo run --example graph -p lm-engine` drives the full audio topology
  from a REPL without the UI.
- CI runs the unit tests and `make test-audio` (real PipeWire, real LSP
  plugins) in an Arch container on every push, and on Debian trixie builds
  the `.deb` (`packaging/debian/build-deb.sh`), installs it with apt and
  smoke-tests it with WirePlumber (`packaging/debian/smoke-test.sh`). The `.rpm` is built on Fedora 44
  (`packaging/fedora/build-rpm.sh`) and tested the same way on 44 and 45. A push
  to `main` with a new version in `packaging/release/PKGBUILD` publishes a
  release with all three packages.

## Local control

Local scripts and hardware controllers can control the running mixer's gain,
mute, solo and routing over a private Unix socket, and read the live state —
including each strip's input device and routes, which `linuxmeeter ctl list`
does not show. It is separate from `linuxmeeter ctl` (own socket, JSON
request/reply); both drive the same engine. No separate audio engine or
network service is started. See [the control API](docs/control-api.md) for the
protocol and a Python client example.

```sh
python3 scripts/control-client.py '{"op":"adjust_gain","target":{"strip":3},"deltaDb":1}'
```

## License

GPL-3.0-or-later. Bundled fonts (Inter, JetBrains Mono) are under the SIL
Open Font License.
