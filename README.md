# FX2 Logic

A fast desktop front-end for **cheap Cypress FX2 based logic analyzers** (the common
8-channel / 24 MHz Saleae clones). Written in **Rust + egui**: smooth at any zoom level even
with millions of edges, with automatic frequency and duty-cycle measurements.

## Features

- **Single capture** from FX2 logic analyzers through `sigrok-cli` (`fx2lafw` driver),
  100 kHz to 24 MHz, with an optional **trigger** on the rising or falling edge of any channel.
- **Live recording**: streams continuously until you press Stop. The view follows the newest
  data and the measurements update in real time; scroll back at any time (Follow resumes).
- **Waveforms** that stay fluid at any zoom. In dense regions (e.g. a PWM seen from far
  away) the fill height is the duty cycle, so ramps and modulation are visible at a glance.
- **Automatic measurements** per channel: state (always high/low, PWM/clock, pulses),
  frequency, duty cycle, min/max period (jitter), high pulse width, edge count. Over the
  visible area, between the two cursors, or over the whole capture.
- **Duty over time**: plots the average duty cycle per time window (ramps, soft starts,
  modulation).
- **Cursors** A and B with Δt and 1/Δt; levels of every channel under the mouse.
- **Editable channel names**, show/hide channels.
- **Save / Open** captures (`.fx2l` files store only the edges, so they stay small).
- **Demo** signals to try everything without hardware.

## Install (macOS)

```bash
brew install sigrok-cli         # logic analyzer driver (includes the fx2lafw firmware)
cargo run --release             # build and start
```

Requires Rust (https://rustup.rs). No other drivers are needed: sigrok uploads the firmware
to the device automatically when it is plugged in. On Linux, install `sigrok-cli` from your
package manager (and the sigrok udev rules for USB access).

> The logic analyzer can only be used by **one program at a time**: close PulseView before
> capturing.

## Wiring

The device labels its inputs **CH1…CH8**; the program calls them **D0…D7**
(CH1 = D0, CH2 = D1, …). Always connect **GND** to the ground of the circuit under test.
Inputs are 3.3/5 V logic: never connect them to motor outputs or higher voltages.

A disconnected input usually reads **high**: if a channel shows "always HIGH" when you do not
expect it, check the probe and the ground.

## Usage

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
```

| File | Contents |
|---|---|
| `src/analysis.rs` | edges, prefix sums, block index, measurements, duty over time |
| `src/capture.rs` | sigrok-cli capture, demo signals, `.fx2l` save/open |
| `src/wave.rs` | waveform view, ruler, cursors, zoom |
| `src/app.rs` | window: toolbar, channels, measurements, duty plot |

## Limitations

- Hardware limits: 8 digital channels, 24 MHz max, no analog inputs.
- At 24 MHz the USB link may not keep up for long captures: prefer 4–12 MHz.
- No protocol decoders (UART, I2C, SPI) yet.
- No trigger in live mode.
