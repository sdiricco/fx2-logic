//! Acquisizione: dal logic analyzer (tramite sigrok-cli), dati demo, file.

use crate::analysis::{Capture, Channel};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};

/// Frequenze supportate dal firmware fx2lafw (Hz).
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
    /// Trigger: canale e fronte. La cattura parte al primo fronte.
    pub trigger: Option<(usize, Edge)>,
}

/// Cattura in corso in un thread separato.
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

    /// Risultato, se la cattura e' finita.
    pub fn poll(&self) -> Option<Result<Capture, String>> {
        self.rx.try_recv().ok()
    }

    pub fn cancel(&self) {
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }
}

/// Cerca sigrok-cli nel PATH o nei percorsi di Homebrew.
pub fn sigrok_cli() -> PathBuf {
    for p in ["/opt/homebrew/bin/sigrok-cli", "/usr/local/bin/sigrok-cli"] {
        if Path::new(p).exists() {
            return PathBuf::from(p);
        }
    }
    PathBuf::from("sigrok-cli")
}

/// Avvia una cattura: sigrok-cli scrive i campioni grezzi (1 byte = 8 canali)
/// su stdout, li leggiamo a blocchi e poi estraiamo i fronti.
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
                format!("Impossibile avviare sigrok-cli ({e}). Installalo con: brew install sigrok-cli")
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
        "Il logic analyzer e' occupato: chiudi PulseView (o altri programmi che lo usano) e riprova.".into()
    } else if s.contains("No devices found") || s.contains("Failed to") || s.is_empty() && !ok {
        format!("Logic analyzer non trovato. Controlla il cavo USB. {s}")
    } else if s.is_empty() {
        "Cattura annullata.".into()
    } else {
        s.to_string()
    }
}

// ---- Dati demo ----------------------------------------------------------------

/// Genera un PWM: fronti per un canale con duty variabile nel tempo.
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
        // Ogni periodo: alto per `high` campioni, poi basso.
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
    // Un fronte al campione 0 diventa il livello iniziale.
    let initial = edges.first() == Some(&0);
    if initial {
        edges.remove(0);
    }
    Channel::new(initial, edges)
}

fn step(edges_at: &[f64], rate: f64, initial: bool) -> Channel {
    Channel::new(initial, edges_at.iter().map(|t| (t * rate) as u64).collect())
}

/// Un avvio dello sparapalle: abilitazione, rampa delle ruote, alimentatore che
/// parte a regime, uno sblocco palla e l'oscillatore.
pub fn demo(rate: f64, seconds: f64) -> Capture {
    let len = (rate * seconds) as u64;
    let t_start = 0.2;
    let ramp = 1.5 * 0.575; // rampa 0 -> 57,5% a pendenza 100%/1,5 s
    let t_run = t_start + ramp + 0.4;
    let unjam = (t_run + 0.8, t_run + 1.4);
    let wheels = pwm(rate, len, 20_000.0, |t| if t < t_start { 0.0 } else { ((t - t_start) / 1.5).min(0.575) });
    let en = step(&[t_start], rate, false);
    let feed_fwd = pwm(rate, len, 20_000.0, |t| {
        if t >= t_run && !(unjam.0..unjam.1).contains(&t) { 0.576 } else { 0.0 }
    });
    let feed_rev = pwm(rate, len, 20_000.0, |t| if (unjam.0..unjam.1).contains(&t) { 0.6 } else { 0.0 });
    let osc = pwm(rate, len, 20_000.0, |t| if t >= t_run { 0.505 } else { 0.0 });
    Capture::new(rate, len, vec![wheels, en, feed_fwd, feed_rev, osc])
}

// ---- File ------------------------------------------------------------------------

const MAGIC: &[u8; 8] = b"FX2LOGIC";

/// Salva la cattura (solo fronti: file piccoli anche per catture lunghe).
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
    // File grezzo di sigrok-cli (-O binary): 1 byte per campione.
    if !bytes.starts_with(MAGIC) {
        return Err("Formato non riconosciuto (attesi file .fx2l salvati da questo programma)".into());
    }
    let mut pos = MAGIC.len();
    let u64_at = |p: &mut usize| -> Result<u64, String> {
        let s = bytes.get(*p..*p + 8).ok_or("File troncato")?;
        *p += 8;
        Ok(u64::from_le_bytes(s.try_into().unwrap()))
    };
    let rate = f64::from_bits(u64_at(&mut pos)?);
    let len = u64_at(&mut pos)?;
    let n = u64_at(&mut pos)? as usize;
    let mut channels = Vec::with_capacity(n);
    for _ in 0..n {
        let initial = *bytes.get(pos).ok_or("File troncato")? != 0;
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
        // A regime le ruote sono al 57,5% a 20 kHz.
        let a = (2.0 * c.rate) as u64;
        let st = stats(&c.channels[0], c.rate, a, len);
        assert!((st.freq.unwrap() - 20_000.0).abs() < 1.0);
        assert!((st.duty - 0.575).abs() < 0.01, "duty {}", st.duty);
        // Abilitazione bassa prima dell'avvio, alta dopo.
        assert!(!c.channels[1].level_at(0));
        assert!(c.channels[1].level_at(len - 1));
        // Avanti e indietro dell'alimentatore mai insieme.
        assert_eq!(crate::analysis::overlap_samples(&c.channels[2], &c.channels[3], 0, len), 0);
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
