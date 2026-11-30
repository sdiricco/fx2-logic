//! Acquisition: from the logic analyzer (via sigrok-cli), demo data, files.

use crate::analysis::{Capture, Channel};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};

/// Sample rates supported by the fx2lafw firmware (Hz).
pub const RATES: &[u64] = &[
    100_000, 250_000, 500_000, 1_000_000, 2_000_000, 4_000_000, 8_000_000, 12_000_000, 16_000_000,
    24_000_000,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edge {
    Rising,
    Falling,
}

#[derive(Clone, Debug)]
pub struct CaptureRequest {
    pub rate: u64,
    pub samples: u64,
    /// Trigger: channel and edge. The capture starts at the first matching edge.
    pub trigger: Option<(usize, Edge)>,
}

/// A capture running on a background thread.
pub struct CaptureJob {
    pub expected: u64,
    pub received: Arc<AtomicU64>,
    child: Arc<Mutex<Option<Child>>>,
    rx: mpsc::Receiver<Result<Capture, String>>,
}

impl CaptureJob {
    pub fn progress(&self) -> f32 {
        (self.received.load(Ordering::Relaxed) as f64 / self.expected.max(1) as f64) as f32
    }

    /// The result, if the capture has finished.
    pub fn poll(&self) -> Option<Result<Capture, String>> {
        self.rx.try_recv().ok()
    }

    pub fn cancel(&self) {
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }
}

/// Finds sigrok-cli in the Homebrew locations or on the PATH.
pub fn sigrok_cli() -> PathBuf {
    for p in ["/opt/homebrew/bin/sigrok-cli", "/usr/local/bin/sigrok-cli"] {
        if Path::new(p).exists() {
            return PathBuf::from(p);
        }
    }
    PathBuf::from("sigrok-cli")
}

/// Starts a capture: sigrok-cli writes raw samples (1 byte = 8 channels) to
/// stdout; we read them in chunks and then extract the edges.
pub fn start(req: CaptureRequest, repaint: impl Fn() + Send + 'static) -> CaptureJob {
    let received = Arc::new(AtomicU64::new(0));
    let child_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    let (tx, rx) = mpsc::channel();

    let mut cmd = Command::new(sigrok_cli());
    cmd.args(["-d", "fx2lafw", "--config"])
        .arg(format!("samplerate={}", req.rate))
        .args(["--samples", &req.samples.to_string(), "-O", "binary"]);
    if let Some((ch, edge)) = req.trigger {
        cmd.arg("-t").arg(format!("D{}={}", ch, if edge == Edge::Rising { "r" } else { "f" }));
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::null());

    let job = CaptureJob { expected: req.samples, received: received.clone(), child: child_slot.clone(), rx };

    std::thread::spawn(move || {
        let result = (|| -> Result<Capture, String> {
            let mut child = cmd.spawn().map_err(|e| {
                format!("Could not start sigrok-cli ({e}). Install it with: brew install sigrok-cli")
            })?;
            let mut stdout = child.stdout.take().unwrap();
            let mut stderr = child.stderr.take().unwrap();
            *child_slot.lock().unwrap() = Some(child);

            let mut data = Vec::with_capacity(req.samples as usize);
            let mut buf = vec![0u8; 1 << 16];
            loop {
                let n = stdout.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                data.extend_from_slice(&buf[..n]);
                received.store(data.len() as u64, Ordering::Relaxed);
                repaint();
            }
            let mut err = String::new();
            let _ = stderr.read_to_string(&mut err);
            let status = child_slot.lock().unwrap().as_mut().and_then(|c| c.wait().ok());
            if data.is_empty() {
                return Err(explain_error(&err, status.map(|s| s.success()).unwrap_or(false)));
            }
            Ok(Capture::from_samples(req.rate as f64, &data))
        })();
        let _ = tx.send(result);
        repaint();
    });
    job
}

fn explain_error(stderr: &str, ok: bool) -> String {
    let s = stderr.trim();
    if s.contains("LIBUSB_ERROR_ACCESS") || s.contains("Unable to open device") {
        "The logic analyzer is busy: close PulseView (or any other program using it) and try again.".into()
    } else if s.contains("No devices found") || s.contains("Failed to") || s.is_empty() && !ok {
        format!("Logic analyzer not found. Check the USB cable. {s}")
    } else if s.is_empty() {
        "Capture cancelled.".into()
    } else {
        s.to_string()
    }
}

// ---- Demo data -------------------------------------------------------------------

/// Generates a PWM signal whose duty cycle may vary over time.
fn pwm(rate: f64, len: u64, freq: f64, duty: impl Fn(f64) -> f64) -> Channel {
    let period = rate / freq;
    let mut edges = Vec::new();
    let mut level = false;
    let mut k = 0u64;
    loop {
        let start = (k as f64 * period).round() as u64;
        if start >= len {
            break;
        }
        let end = ((k + 1) as f64 * period).round() as u64;
        let width = end - start;
        let high = ((duty(start as f64 / rate).clamp(0.0, 1.0) * width as f64).round() as u64).min(width);
        // Each period: high for `high` samples, then low.
        if high > 0 && !level {
            edges.push(start);
            level = true;
        }
        if high < width && level {
            edges.push(start + high);
            level = false;
        }
        k += 1;
    }
    edges.retain(|&e| e < len);
    // An edge at sample 0 becomes the initial level.
    let initial = edges.first() == Some(&0);
    if initial {
        edges.remove(0);
    }
    Channel::new(initial, edges)
}

fn step(edges_at: &[f64], rate: f64, initial: bool) -> Channel {
    Channel::new(initial, edges_at.iter().map(|t| (t * rate) as u64).collect())
}

/// Example signals, to try the program without a logic analyzer.
pub fn demo(rate: f64, seconds: f64) -> Capture {
    let len = (rate * seconds) as u64;
    let on = |t: f64, from: f64| t >= from;
    let channels = vec![
        // D0: 20 kHz PWM ramping 0 -> 80% in 1 s, after an enable.
        pwm(rate, len, 20_000.0, |t| if on(t, 0.2) { (t - 0.2).min(0.8) } else { 0.0 }),
        // D1: enable going high at 0.2 s.
        step(&[0.2], rate, false),
        // D2: 1 kHz clock, 50%.
        pwm(rate, len, 1_000.0, |_| 0.5),
        // D3: 5 kHz PWM with duty modulated between 20% and 80% (1 Hz).
        pwm(rate, len, 5_000.0, |t| 0.5 + 0.3 * (t * std::f64::consts::TAU).sin()),
        // D4: 10 kHz clock bursts, 50 ms on every 200 ms.
        pwm(rate, len, 10_000.0, |t| if (t % 0.2) < 0.05 { 0.5 } else { 0.0 }),
        // D5: 50 µs pulses every 100 ms.
        pwm(rate, len, 10.0, |_| 50e-6 * 10.0),
        // D6: 50 kHz PWM at 25%.
        pwm(rate, len, 50_000.0, |_| 0.25),
    ];
    Capture::new(rate, len, channels)
}

// ---- File ------------------------------------------------------------------------

const MAGIC: &[u8; 8] = b"FX2LOGIC";

/// Saves the capture (edges only: small files even for long captures).
pub fn save(cap: &Capture, path: &Path) -> std::io::Result<()> {
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    f.write_all(MAGIC)?;
    f.write_all(&cap.rate.to_le_bytes())?;
    f.write_all(&cap.len.to_le_bytes())?;
    f.write_all(&(cap.channels.len() as u64).to_le_bytes())?;
    for ch in &cap.channels {
        f.write_all(&[ch.initial as u8])?;
        f.write_all(&(ch.edges.len() as u64).to_le_bytes())?;
        for e in &ch.edges {
            f.write_all(&e.to_le_bytes())?;
        }
    }
    f.flush()
}

pub fn load(path: &Path) -> Result<Capture, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if !bytes.starts_with(MAGIC) {
        return Err("Unrecognised format (expected an .fx2l file saved by this program)".into());
    }
    let mut pos = MAGIC.len();
    let u64_at = |p: &mut usize| -> Result<u64, String> {
        let s = bytes.get(*p..*p + 8).ok_or("Truncated file")?;
        *p += 8;
        Ok(u64::from_le_bytes(s.try_into().unwrap()))
    };
    let rate = f64::from_bits(u64_at(&mut pos)?);
    let len = u64_at(&mut pos)?;
    let n = u64_at(&mut pos)? as usize;
    let mut channels = Vec::with_capacity(n);
    for _ in 0..n {
        let initial = *bytes.get(pos).ok_or("Truncated file")? != 0;
        pos += 1;
        let ne = u64_at(&mut pos)? as usize;
        let mut edges = Vec::with_capacity(ne);
        for _ in 0..ne {
            edges.push(u64_at(&mut pos)?);
        }
        channels.push(Channel::new(initial, edges));
    }
    Ok(Capture::new(rate, len, channels))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::stats;

    #[test]
    fn demo_has_expected_signals() {
        let c = demo(4e6, 3.0);
        let len = c.len;
        // D0 in steady state: 80% at 20 kHz.
        let a = (2.0 * c.rate) as u64;
        let st = stats(&c.channels[0], c.rate, a, len);
        assert!((st.freq.unwrap() - 20_000.0).abs() < 1.0);
        assert!((st.duty - 0.8).abs() < 0.01, "duty {}", st.duty);
        // D1 low at the start, high at the end.
        assert!(!c.channels[1].level_at(0));
        assert!(c.channels[1].level_at(len - 1));
        // D2: 1 kHz clock, 50%.
        let st = stats(&c.channels[2], c.rate, 0, len);
        assert!((st.freq.unwrap() - 1_000.0).abs() < 0.01);
        assert!((st.duty - 0.5).abs() < 1e-6);
    }

    #[test]
    fn save_and_load_roundtrip() {
        let c = demo(1e6, 1.0);
        let path = std::env::temp_dir().join("fx2logic_test.fx2l");
        save(&c, &path).unwrap();
        let l = load(&path).unwrap();
        assert_eq!(l.len, c.len);
        assert_eq!(l.rate, c.rate);
        for (a, b) in l.channels.iter().zip(&c.channels) {
            assert_eq!(a.initial, b.initial);
            assert_eq!(a.edges, b.edges);
        }
        let _ = std::fs::remove_file(path);
    }
}
