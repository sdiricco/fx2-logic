# Probescope

[![CI](https://github.com/sdiricco/probescope/actions/workflows/ci.yml/badge.svg)](https://github.com/sdiricco/probescope/actions/workflows/ci.yml)
![macOS](https://img.shields.io/badge/macOS-11%2B-success)
![License: MIT](https://img.shields.io/badge/license-MIT-blue)

**Website: [sdiricco.github.io/probescope](https://sdiricco.github.io/probescope/)**

*Formerly FX2 Logic.*

<img alt="Probescope" src="docs/assets/overview.png" width="900">

A fast desktop front-end for logic analyzers and oscilloscopes, built for the **cheap Cypress
FX2 based logic analyzers** (the common 8-channel / 24 MHz Saleae clones) and working with
**any device supported by sigrok**. Written in **Rust + egui**: smooth at any zoom level even
with millions of edges, with automatic frequency, duty-cycle and voltage measurements.

## Features

- **Any sigrok device**: FX2 analyzers (`fx2lafw`) are found automatically; the Device menu
  lists every USB device sigrok detects, and "Other device…" connects serial or network
  instruments with a driver spec (e.g. `rigol-ds:conn=tcp-raw/192.168.1.10/5555`). Sample
  rates, channels, trigger and streaming support are read from the device.
- **Single capture** with an optional **trigger** on the rising or falling edge of any channel.
- **Logic and analog channels**: up to 64 logic channels; analog channels (oscilloscopes,
  mixed-signal devices) are drawn with a min/max envelope that stays fast at any zoom.
- **Live recording**: streams continuously until you press Stop. The view follows the newest
  data and the measurements update in real time; scroll back at any time (Follow resumes).
- **Waveforms** that stay fluid at any zoom. In dense regions (e.g. a PWM seen from far
  away) the fill height is the duty cycle, so ramps and modulation are visible at a glance.
- **Automatic measurements** per channel: state (always high/low, PWM/clock, pulses),
  frequency, duty cycle, min/max period (jitter), high pulse width, edge count; for analog
  channels min, max, peak-peak, mean, RMS and frequency. Over the visible area, between the
  two cursors, or over the whole capture.
- **Duty over time**: plots the average duty cycle per time window (ramps, soft starts,
  modulation).
- **Cursors** A and B with Δt and 1/Δt; levels of every channel under the mouse.
- **Editable channel names**, show/hide channels.
- **Save / Open** captures (`.psc` files store only the edges of logic channels, so they
  stay small; `.fx2l` files from FX2 Logic still open) and
  **open sigrok / PulseView session files** (`.sr`).
- **Demo** signals to try everything without hardware.

## Install (macOS)

```bash
brew trust sdiricco/probescope     # once, Homebrew requires it for third-party taps
brew install --cask sdiricco/probescope/probescope
```

This installs the app and `sigrok-cli` (the logic analyzer driver, which includes the
`fx2lafw` firmware). Upgrade with `brew upgrade --cask probescope`. Coming from FX2 Logic 0.1.0?
Homebrew follows the rename, but the renamed tap must be trusted again:
`brew trust sdiricco/probescope && brew upgrade --cask fx2-logic`. Alternatively download
the `.dmg` from [Releases](https://github.com/sdiricco/probescope/releases) and run
`brew install sigrok-cli`. The app is signed with a Developer ID and notarized by Apple.
No other drivers are needed: sigrok uploads the firmware to the device automatically.

From source (requires Rust, https://rustup.rs):

```bash
brew install sigrok-cli
cargo run --release
```

> The logic analyzer can only be used by **one program at a time**: close PulseView before
> capturing.

## Wiring

The device labels its inputs **CH1…CH8**; the program calls them **D0…D7**
(CH1 = D0, CH2 = D1, …). Always connect **GND** to the ground of the circuit under test.
Inputs are 3.3/5 V logic: never connect them to motor outputs or higher voltages.

A disconnected input usually reads **high**: if a channel shows "always HIGH" when you do not
expect it, check the probe and the ground.

## Usage

**Device**: the first FX2 analyzer found is selected at start; press **⟳ Scan** after
plugging in another device, or use **Other device…** for serial/network instruments
(driver name plus `:conn=…`, as in `sigrok-cli -d`). sigrok's own *Demo device* is always
listed and is handy to try analog channels without hardware.

**Single**: choose the **Sample rate** (4 MHz is fine for signals up to a few tens of kHz)
and the **Duration**, optionally a **Trigger** (e.g. "D1 ↑"), then press **● Capture**.
With a trigger the capture starts at the first matching edge; if the signal is already in
the target state it waits forever — press Cancel and use "None".

**Live**: choose the sample rate and press **● Start live**; press **■ Stop** when done.
Scrolling sideways pauses following, **⇥ Follow** resumes it. Keep live recording at
**8 MHz or less**: above that the USB link may not keep up (the status bar warns when data
is lost). Memory use is ~16 bytes per edge (shown in the status bar); recording stops by
itself at 120 million edges.

Read the **Measurements** at the bottom, or open **Duty over time**.

| Input | Action |
|---|---|
| Wheel / two-finger vertical | zoom around the mouse |
| Two-finger horizontal, drag | pan |
| Click / right-click | cursor A / cursor B |
| Double-click, `F`, "Fit" | show the whole capture |
| `+` / `−` | zoom |
| `Esc` | clear cursors |

## How it works (and why it is fast)

- **Acquisition**: `sigrok-cli -d fx2lafw --config samplerate=… --samples … -O binary` writes
  raw samples (1 byte = 8 channels) to stdout; a background thread reads them in chunks,
  with progress and cancel.
- **Devices**: `sigrok-cli --scan` lists them, `sigrok-cli -d <spec> --show` tells channels,
  sample rates and options. Logic-only devices stream raw binary (1 to 8 bytes per sample).
  With analog channels a single capture is written as a sigrok session file (`-O srzip`)
  and read back, because sigrok-cli 0.5's CSV output mixes up analog and logic data; live
  recording uses the text `analog` output.
- **Live**: `sigrok-cli --continuous` with its stdin kept open (it stops on the first key
  or EOF on stdin, which is also how Stop works). Edges are extracted on the background
  thread and sent to the UI ~30 times per second; the prefix sums and the block index are
  extended incrementally, so a long recording stays as fast as a short one.
- **Sample-rate quirk**: with fx2lafw a new sample rate only takes effect on the *next*
  acquisition, so the first capture after a change silently runs at the old rate (and every
  time and frequency is wrong). The program always runs a 1-sample "priming" acquisition at
  the requested rate first (~0.1 s).
- **No raw samples in memory**: each channel keeps only its initial level and the list of
  **edges**. A 20 kHz PWM captured at 4 MHz is ~100× smaller.
- **Prefix sums** of the high time: the duty cycle of any range costs two binary searches,
  regardless of its length.
- **Per-pixel-column rendering**: when few edges are visible they are drawn one by one;
  otherwise each pixel column gets its edge count and duty from exponential searches that
  resume from the previous column, and identical neighbouring columns are merged.
- **Block index** (16 bytes per 1024 samples, cache friendly): when zoomed far out, rendering
  reads only this index and never touches the edge list.
- **Analog min/max pyramid**: each level summarises 16 entries of the one below, so the
  min/max of any pixel column costs a few dozen reads.

Result (`big_capture_is_fast` test, 10 million edges on one channel): measurements in ~20 µs,
a 2400-column frame in ~30 µs per channel.

## Development

```bash
cargo test --release            # tests (checked against brute force) + performance test
cargo run --release -- --demo   # start with the demo loaded
```

Automated UI check without a device (renders, saves a screenshot and exits):

```bash
cargo run --release -- --demo --screenshot /tmp/shot.png               # whole capture
cargo run --release -- --demo --view 2400,2400.25 --screenshot z.png   # zoom 2400–2400.25 ms
cargo run --release -- --demo --tab ramp --screenshot r.png            # duty over time
cargo run --release -- --capture --trigger none --screenshot c.png     # real capture
cargo run --release -- --live 5 --screenshot l.png                     # 5 s live recording
cargo run --release -- --device demo --rate 100000 --capture --screenshot a.png  # sigrok demo, analog
cargo run --release -- --open capture.sr --screenshot s.png            # PulseView session file
cargo run --release -- --measure fx2lafw 4000000 3                     # no window: print measurements
```

### Release

Bump `version` in `Cargo.toml`, commit, then either:

- `scripts/release-macos.sh` — builds the universal app on this Mac, signs it with the
  Developer ID, notarizes and staples the `.dmg`, creates the GitHub release `vX.Y.Z` and
  updates the Homebrew cask ([sdiricco/homebrew-probescope](https://github.com/sdiricco/homebrew-probescope)).
  Apple credentials are read from `~/.private_keys/rustnotes-notarize.env`, never from the repo.
- or push a `vX.Y.Z` tag: `.github/workflows/release.yml` does the same in GitHub Actions
  (secrets `APPLE_*`), then run `scripts/update-tap.sh X.Y.Z path/to.dmg` for the cask.

`scripts/bundle-macos.sh` alone builds an unsigned `.app` and `.dmg` in `target/dist/`.
The landing page is `docs/index.html` (GitHub Pages, `master` branch, `/docs`).

| File | Contents |
|---|---|
| `src/analysis.rs` | edges, prefix sums, block index, analog min/max pyramid, measurements |
| `src/capture.rs` | devices, sigrok-cli capture and live, `.sr` reader, demo signals, `.psc` save/open |
| `src/wave.rs` | waveform view, ruler, cursors, zoom |
| `src/app.rs` | window: toolbar, channels, measurements, duty plot |

## Limitations

- Tested on a real FX2 analyzer (AZ-Delivery, 8 channels) and with sigrok's demo driver
  (logic, analog, 16 channels, live, `.sr` files). Other devices use the same sigrok drivers
  as PulseView but have not been tried; some need extra firmware (e.g. DSLogic).
- FX2 analyzers: 8 digital channels, 24 MHz max, no analog inputs. At 24 MHz the USB link
  may not keep up for long captures: prefer 4–12 MHz.
- Live recording on devices with analog channels records the analog channels only.
- Analog units are shown when the device reports them (not available from `.sr` files).
- No protocol decoders (UART, I2C, SPI) yet.
- No trigger in live mode.
- Released and tested on macOS only (it builds elsewhere, but there is no package yet).

## License

MIT, see [LICENSE](LICENSE).
