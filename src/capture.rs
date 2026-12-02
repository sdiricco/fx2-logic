//! Acquisition: from any sigrok device (via sigrok-cli), demo data, files.

use crate::analysis::{AnalogChannel, Capture, Channel, EdgeExtractor, MAX_LOGIC, default_names};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

/// Sample rates supported by the fx2lafw firmware (Hz), used before the device
/// has been queried.
pub const RATES: &[u64] = &[
    100_000, 250_000, 500_000, 1_000_000, 2_000_000, 4_000_000, 8_000_000, 12_000_000, 16_000_000,
    24_000_000,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edge {
    Rising,
    Falling,
}

// ---- Devices ----------------------------------------------------------------------

/// A sigrok device and what it can do (from `sigrok-cli --show`).
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// Driver spec passed to `-d`, e.g. `fx2lafw`, `demo`, `rigol-ds:conn=tcp-raw/10.0.0.5/5555`.
    pub spec: String,
    /// Human-readable description.
    pub desc: String,
    pub logic: Vec<String>,
    pub analog: Vec<String>,
    /// Selectable sample rates (Hz); empty if the device has no sample rate setting.
    pub rates: Vec<u64>,
    pub triggers: bool,
    pub continuous: bool,
    /// Limits the acquisition by frames instead of samples (oscilloscopes).
    pub frames: bool,
    /// Details come from `--show` (false = defaults, not queried yet).
    pub queried: bool,
}

impl Device {
    /// The usual FX2 logic analyzer, before it has been queried.
    pub fn fx2_default() -> Self {
        Device {
            spec: "fx2lafw".into(),
            desc: "FX2 logic analyzer (fx2lafw)".into(),
            logic: default_names(8),
            analog: Vec::new(),
            rates: RATES.to_vec(),
            triggers: true,
            continuous: true,
            frames: false,
            queried: false,
        }
    }

    pub fn driver(&self) -> &str {
        self.spec.split(':').next().unwrap_or(&self.spec)
    }

    /// Devices with analog channels go through srzip files (single capture) or the
    /// text "analog" output (live); logic-only devices stream raw binary.
    pub fn has_analog(&self) -> bool {
        !self.analog.is_empty()
    }

    /// Bytes per sample in sigrok's binary output.
    pub fn unitsize(&self) -> usize {
        self.logic.len().div_ceil(8).max(1)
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

fn run_cli(args: &[&str]) -> Result<String, String> {
    let out = Command::new(sigrok_cli())
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            format!("Could not start sigrok-cli ({e}). Install it with: brew install sigrok-cli")
        })?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok(text)
}

/// Parses "20 kHz", "1 MHz", "500 Hz" into Hz.
pub fn parse_rate(s: &str) -> Option<u64> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| c.is_alphabetic())?);
    let v: f64 = num.trim().parse().ok()?;
    let mult = match unit.trim().to_ascii_lowercase().as_str() {
        "hz" => 1.0,
        "khz" => 1e3,
        "mhz" => 1e6,
        "ghz" => 1e9,
        _ => return None,
    };
    Some((v * mult).round() as u64)
}

/// Lines of `sigrok-cli --scan`: one per device, `spec - description…`.
/// USB devices are listed as `driver:conn=<bus>.<address>`, and the address changes
/// every time the device is plugged in: when a driver appears only once, the bare
/// driver name is kept so the selection keeps working after a replug.
pub fn parse_scan(text: &str) -> Vec<(String, String)> {
    let found: Vec<(String, String)> = text
        .lines()
        .filter(|l| !l.starts_with(' ') && l.contains(" - "))
        .filter_map(|l| {
            let (spec, desc) = l.split_once(" - ")?;
            let desc = desc.split(" with ").next().unwrap_or(desc);
            Some((spec.trim().to_string(), desc.trim().to_string()))
        })
        .collect();
    let driver = |s: &str| s.split(':').next().unwrap_or(s).to_string();
    found
        .iter()
        .map(|(spec, desc)| {
            let d = driver(spec);
            let unique = found.iter().filter(|(s, _)| driver(s) == d).count() == 1;
            (if unique { d } else { spec.clone() }, desc.clone())
        })
        .collect()
}

/// Devices found by `sigrok-cli --scan` (USB devices and the demo driver).
pub fn scan() -> Result<Vec<(String, String)>, String> {
    let text = run_cli(&["--scan"])?;
    Ok(parse_scan(&text))
}

/// Hardware drivers known to sigrok-cli (`-L`), as (name, description).
pub fn drivers() -> Vec<(String, String)> {
    let Ok(text) = run_cli(&["-L"]) else {
        return Vec::new();
    };
    text.lines()
        .skip_while(|l| !l.starts_with("Supported hardware drivers"))
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| {
            let l = l.trim();
            let (name, desc) = l.split_once(' ')?;
            Some((name.to_string(), desc.trim().to_string()))
        })
        .collect()
}

/// Turns `sigrok-cli --show` output into a `Device`.
pub fn parse_show(spec: &str, text: &str) -> Result<Device, String> {
    let header = text
        .lines()
        .find(|l| !l.starts_with(' ') && l.contains(" channels: "))
        .ok_or_else(|| explain_error(text, false))?;
    let desc = header
        .split_once(" - ")
        .map(|(_, d)| {
            let d = d.split(" with ").next().unwrap_or(d);
            // "Saleae Logic [S/N: …]": the serial number is noise in a menu.
            d.split(" [S/N").next().unwrap_or(d).trim().to_string()
        })
        .unwrap_or_else(|| spec.to_string());
    let all: Vec<String> = header
        .split_once(" channels: ")
        .map(|(_, c)| c.split_whitespace().map(String::from).collect())
        .unwrap_or_default();

    // Channel groups: "Logic" / "Analog" groups, or one group per analog channel (scopes).
    let mut logic_set: Vec<String> = Vec::new();
    let mut analog_set: Vec<String> = Vec::new();
    let mut in_groups = false;
    for l in text.lines() {
        if l.starts_with("Channel groups:") {
            in_groups = true;
            continue;
        }
        if in_groups {
            if !l.starts_with("    ") || l.starts_with("      ") {
                if !l.starts_with(' ') {
                    in_groups = false;
                }
                continue;
            }
            if let Some((g, chs)) = l.trim().split_once(": channels ") {
                let chs: Vec<String> = chs.split_whitespace().map(String::from).collect();
                let gl = g.to_ascii_lowercase();
                if gl.starts_with("logic") {
                    logic_set.extend(chs);
                } else if gl.starts_with("analog") || (chs.len() == 1 && chs[0] == g) {
                    analog_set.extend(chs);
                }
            }
        }
    }
    let analog: Vec<String> = all
        .iter()
        .filter(|c| analog_set.contains(c))
        .cloned()
        .collect();
    let logic: Vec<String> = all
        .iter()
        .filter(|c| logic_set.contains(c) || !analog_set.contains(c))
        .take(MAX_LOGIC)
        .cloned()
        .collect();

    // Sample rates: a list, or a range.
    let mut rates = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim();
        if t.starts_with("samplerate - supported samplerates") {
            for r in &lines[i + 1..] {
                if !r.starts_with("      ") {
                    break;
                }
                if let Some(v) = parse_rate(r.trim().trim_end_matches("(current)")) {
                    rates.push(v);
                }
            }
        } else if let Some(range) = t.strip_prefix("samplerate (") {
            // "1 Hz - 1 GHz in steps of 1 Hz)"
            let range = range.trim_end_matches(')');
            if let Some((lo, rest)) = range.split_once(" - ") {
                let hi = rest.split(" in steps").next().unwrap_or(rest);
                if let (Some(lo), Some(hi)) = (parse_rate(lo), parse_rate(hi)) {
                    rates = rates_in_range(lo, hi.min(500_000_000));
                }
            }
        }
    }
    rates.sort_unstable();
    rates.dedup();
    let opt = |name: &str| {
        lines
            .iter()
            .any(|l| l.trim_start().starts_with(name) && l.starts_with("    "))
    };
    let mut dev = Device {
        spec: spec.to_string(),
        desc,
        logic,
        analog,
        rates,
        triggers: lines
            .iter()
            .any(|l| l.trim_start().starts_with("Supported triggers:") && l.contains(" r")),
        continuous: opt("continuous"),
        frames: !opt("limit_samples") && opt("limit_frames"),
        queried: true,
    };
    if dev.driver() == "fx2lafw" {
        // Streams continuously even when the option is not listed.
        dev.continuous = true;
        if dev.rates.is_empty() {
            dev.rates = RATES.to_vec();
        }
    }
    Ok(dev)
}

/// 1-2-5 sample rates between `lo` and `hi`, from 1 kHz.
fn rates_in_range(lo: u64, hi: u64) -> Vec<u64> {
    let mut out = Vec::new();
    let mut base = 1_000u64;
    while base <= hi {
        for m in [1, 2, 5] {
            let r = base * m;
            if r >= lo && r <= hi {
                out.push(r);
            }
        }
        base *= 10;
    }
    out
}

/// Queries a device (`sigrok-cli -d <spec> --show`). Can take a second or two
/// (fx2lafw uploads its firmware first).
///
/// Right after a scan an FX2 analyzer is still re-enumerating with its new firmware
/// and is briefly "not found": retry a few times before giving up.
pub fn query(spec: &str) -> Result<Device, String> {
    let mut last = Err(String::new());
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(700));
        }
        let text = run_cli(&["-d", spec, "--show"])?;
        last = parse_show(spec, &text);
        if last.is_ok() {
            break;
        }
    }
    last
}

// ---- Acquisition --------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct CaptureRequest {
    pub device: Device,
    pub rate: u64,
    pub samples: u64,
    /// Trigger: logic channel index and edge. The capture starts at the first matching edge.
    pub trigger: Option<(usize, Edge)>,
}

fn base_command(dev: &Device, rate: u64) -> Command {
    let mut cmd = Command::new(sigrok_cli());
    cmd.args(["-d", &dev.spec]);
    if !dev.rates.is_empty() && rate > 0 {
        cmd.arg("--config").arg(format!("samplerate={rate}"));
    }
    cmd
}

/// Works around an fx2lafw quirk: a new sample rate only takes effect on the
/// *next* acquisition, so the first capture after a change would silently run at
/// the old rate (and every time and frequency would be wrong). A 1-sample capture
/// at the requested rate first (~0.1 s) makes the real one correct.
fn prime_rate(dev: &Device, rate: u64) {
    if dev.driver() != "fx2lafw" {
        return;
    }
    let _ = base_command(dev, rate)
        .args(["--samples", "1", "-O", "binary"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Streaming decoder of sigrok's output: raw binary (logic channels) or the text
/// "analog" output (`A0: 1.2345 V DC`, analog channels, used in live mode).
pub struct Decoder {
    analog_text: bool,
    unitsize: usize,
    nlogic: usize,
    ex: EdgeExtractor,
    /// Leftover bytes (partial sample or partial line).
    rest: Vec<u8>,
    /// Analog channel names, in output order.
    analog_names: Vec<String>,
    /// Base unit of each analog channel (the prefix is applied to the value).
    pub units: Vec<String>,
    /// Samples decoded per analog channel.
    counts: Vec<u64>,
}

/// One decoded batch.
#[derive(Default)]
pub struct Batch {
    pub first: Option<u64>,
    pub edges: Vec<Vec<u64>>,
    pub analog: Vec<Vec<f32>>,
}

/// Splits "mV" into (1e-3, "V"). Units without a known prefix are kept as they are.
fn split_prefix(unit: &str) -> (f64, String) {
    let mut chars = unit.chars();
    let (Some(p), rest) = (chars.next(), chars.as_str()) else {
        return (1.0, String::new());
    };
    if rest.is_empty()
        || !matches!(
            rest.chars().next(),
            Some('V' | 'A' | 'W' | 'F' | 'H' | 'Ω' | 's' | 'g')
        )
    {
        return (1.0, unit.to_string());
    }
    let m = match p {
        'p' => 1e-12,
        'n' => 1e-9,
        'µ' | 'u' => 1e-6,
        'm' => 1e-3,
        'k' => 1e3,
        'M' => 1e6,
        _ => return (1.0, unit.to_string()),
    };
    (m, rest.to_string())
}

impl Decoder {
    /// Decoder for a single capture or a live stream of `dev`.
    pub fn new(dev: &Device) -> Self {
        Decoder {
            analog_text: dev.has_analog(),
            unitsize: dev.unitsize(),
            nlogic: if dev.has_analog() { 0 } else { dev.logic.len() },
            ex: EdgeExtractor::default(),
            rest: Vec::new(),
            analog_names: if dev.has_analog() {
                dev.analog.clone()
            } else {
                Vec::new()
            },
            units: vec![
                String::new();
                if dev.has_analog() {
                    dev.analog.len()
                } else {
                    0
                }
            ],
            counts: vec![
                0;
                if dev.has_analog() {
                    dev.analog.len()
                } else {
                    0
                }
            ],
        }
    }

    /// Samples decoded so far (for analog: the shortest channel).
    pub fn len(&self) -> u64 {
        if self.analog_text {
            self.counts.iter().copied().min().unwrap_or(0)
        } else {
            self.ex.len()
        }
    }

    /// Decodes a chunk, appending to `batch`.
    pub fn feed(&mut self, data: &[u8], batch: &mut Batch) {
        if batch.edges.len() < self.nlogic {
            batch.edges.resize(self.nlogic, Vec::new());
        }
        if batch.analog.len() < self.analog_names.len() {
            batch.analog.resize(self.analog_names.len(), Vec::new());
        }
        if !self.analog_text {
            let mut buf = std::mem::take(&mut self.rest);
            buf.extend_from_slice(data);
            let whole = buf.len() / self.unitsize * self.unitsize;
            let f = self
                .ex
                .feed_units(&buf[..whole], self.unitsize, &mut batch.edges);
            if f.is_some() {
                batch.first = f;
            }
            self.rest = buf[whole..].to_vec();
            return;
        }
        self.rest.extend_from_slice(data);
        let Some(end) = self.rest.iter().rposition(|&b| b == b'\n') else {
            return;
        };
        let text = String::from_utf8_lossy(&self.rest[..end]).into_owned();
        self.rest.drain(..=end);
        for line in text.lines() {
            // "A0: -10.0000 V DC", "A1: 3.0 mV DC", "CH1: 1.2 V"
            let Some((name, rest)) = line.split_once(": ") else {
                continue;
            };
            let Some(i) = self.analog_names.iter().position(|n| n == name.trim()) else {
                continue;
            };
            let mut it = rest.split_whitespace();
            let v: f64 = it.next().and_then(|v| v.parse().ok()).unwrap_or(f64::NAN);
            let (m, unit) = split_prefix(it.next().unwrap_or(""));
            if self.units[i].is_empty() {
                self.units[i] = unit;
            }
            batch.analog[i].push((v * m) as f32);
            self.counts[i] += 1;
        }
    }

    /// Analog (name, unit) pairs.
    pub fn analog_meta(&self) -> Vec<(String, String)> {
        self.analog_names
            .iter()
            .cloned()
            .zip(self.units.iter().cloned())
            .collect()
    }
}

/// Reads a sigrok session file (.sr, srzip): metadata, logic and analog chunks.
pub fn load_sr(path: &Path) -> Result<Capture, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut zip =
        zip::ZipArchive::new(file).map_err(|e| format!("Not a sigrok session file: {e}"))?;
    let names_in_zip: Vec<String> = zip.file_names().map(String::from).collect();
    let mut read = |name: &str| -> Result<Vec<u8>, String> {
        let mut f = zip.by_name(name).map_err(|e| e.to_string())?;
        let mut v = Vec::new();
        f.read_to_end(&mut v).map_err(|e| e.to_string())?;
        Ok(v)
    };
    let meta = String::from_utf8_lossy(&read("metadata")?).into_owned();
    let get = |k: &str| {
        meta.lines().find_map(|l| {
            l.trim()
                .strip_prefix(k)?
                .strip_prefix('=')
                .map(|v| v.trim().to_string())
        })
    };
    let rate = get("samplerate").and_then(|r| parse_rate(&r)).unwrap_or(1) as f64;
    let unitsize: usize = get("unitsize").and_then(|u| u.parse().ok()).unwrap_or(1);
    let nlogic: usize = get("total probes")
        .and_then(|u| u.parse().ok())
        .unwrap_or(0);
    let nanalog: usize = get("total analog")
        .and_then(|u| u.parse().ok())
        .unwrap_or(0);
    let names: Vec<String> = (1..=nlogic)
        .map(|i| get(&format!("probe{i}")).unwrap_or_else(|| format!("D{}", i - 1)))
        .collect();
    let capfile = get("capturefile").unwrap_or_else(|| "logic-1".into());

    // Chunks are named <prefix>-<n>; numeric order matters (10 after 9).
    let mut all: Vec<String> = names_in_zip;
    all.sort();
    let chunks = |prefix: &str| -> Vec<String> {
        let mut v: Vec<(u64, String)> = all
            .iter()
            .filter_map(|n| {
                if n == prefix {
                    return Some((0, n.clone()));
                }
                let k = n.strip_prefix(prefix)?.strip_prefix('-')?.parse().ok()?;
                Some((k, n.clone()))
            })
            .collect();
        v.sort();
        v.into_iter().map(|(_, n)| n).collect()
    };
    let mut cap = Capture::new(rate, 0, Vec::new());
    if nlogic > 0 {
        let mut ex = EdgeExtractor::default();
        let mut edges = vec![Vec::new(); nlogic];
        let mut first = None;
        for c in chunks(&capfile) {
            let data = read(&c)?;
            let whole = data.len() / unitsize * unitsize;
            if let Some(f) = ex.feed_units(&data[..whole], unitsize, &mut edges) {
                first = Some(f);
            }
        }
        let first = first.unwrap_or(0);
        let channels = edges
            .into_iter()
            .enumerate()
            .map(|(ch, e)| Channel::new(first >> ch & 1 != 0, e))
            .collect();
        cap = Capture::new(rate, ex.len(), channels);
        cap.names = names;
    }
    // Analog channels are numbered after the logic ones: analog9, analog10, …
    for i in nlogic + 1..=nlogic + nanalog {
        let name = get(&format!("analog{i}")).unwrap_or_else(|| format!("A{}", i - nlogic - 1));
        let mut v: Vec<f32> = Vec::new();
        for c in chunks(&format!("analog-1-{i}")) {
            let data = read(&c)?;
            v.extend(
                data.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b)),
            );
        }
        cap.len = cap.len.max(v.len() as u64);
        cap.analog.push(AnalogChannel::new(name, String::new(), v));
    }
    if cap.len == 0 {
        return Err("The session file has no samples.".into());
    }
    Ok(cap)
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

/// Starts a single capture. sigrok-cli writes raw samples (logic only) or CSV
/// (with analog channels) to stdout; we decode them in chunks as they arrive.
pub fn start(req: CaptureRequest, repaint: impl Fn() + Send + 'static) -> CaptureJob {
    let received = Arc::new(AtomicU64::new(0));
    let child_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    let (tx, rx) = mpsc::channel();
    let dev = req.device.clone();

    let mut cmd = base_command(&dev, req.rate);
    if dev.frames {
        cmd.args(["--frames", "1"]);
    } else {
        cmd.args(["--samples", &req.samples.to_string()]);
    }
    // With analog channels sigrok-cli writes a session file (its CSV output mixes
    // up analog and logic data in version 0.5); logic only streams raw binary.
    let sr_file = std::env::temp_dir().join(format!("probescope-{}.sr", std::process::id()));
    if dev.has_analog() {
        let _ = std::fs::remove_file(&sr_file);
        cmd.args(["-O", "srzip", "-o"]).arg(&sr_file);
    } else {
        cmd.args(["-O", "binary"]);
    }
    if let Some((ch, edge)) = req.trigger
        && let Some(name) = dev.logic.get(ch)
    {
        cmd.arg("-t").arg(format!(
            "{name}={}",
            if edge == Edge::Rising { "r" } else { "f" }
        ));
    }
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null());

    let job = CaptureJob {
        expected: if dev.frames { 0 } else { req.samples },
        received: received.clone(),
        child: child_slot.clone(),
        rx,
    };

    std::thread::spawn(move || {
        let result = (|| -> Result<Capture, String> {
            prime_rate(&dev, req.rate);
            let mut child = cmd.spawn().map_err(|e| {
                format!(
                    "Could not start sigrok-cli ({e}). Install it with: brew install sigrok-cli"
                )
            })?;
            let mut stdout = child.stdout.take().unwrap();
            let mut stderr = child.stderr.take().unwrap();
            *child_slot.lock().unwrap() = Some(child);
            // Read stderr on its own thread so a chatty driver cannot block us.
            let err_thread = std::thread::spawn(move || {
                let mut err = String::new();
                let _ = stderr.read_to_string(&mut err);
                err
            });

            let mut dec = Decoder::new(&Device {
                analog: Vec::new(),
                ..dev.clone()
            });
            let mut batch = Batch::default();
            let mut buf = vec![0u8; 1 << 16];
            let t0 = std::time::Instant::now();
            loop {
                let n = stdout.read(&mut buf).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                if dev.has_analog() {
                    continue;
                }
                dec.feed(&buf[..n], &mut batch);
                received.store(dec.len(), Ordering::Relaxed);
                repaint();
            }
            if dev.has_analog() {
                // Nothing on stdout: estimate progress from the elapsed time.
                loop {
                    let done = child_slot
                        .lock()
                        .unwrap()
                        .as_mut()
                        .is_none_or(|c| c.try_wait().ok().flatten().is_some());
                    if done {
                        break;
                    }
                    let est = (t0.elapsed().as_secs_f64() * req.rate as f64) as u64;
                    received.store(est.min(req.samples * 99 / 100), Ordering::Relaxed);
                    repaint();
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            let err = err_thread.join().unwrap_or_default();
            let status = child_slot
                .lock()
                .unwrap()
                .as_mut()
                .and_then(|c| c.wait().ok());
            let ok = status.map(|s| s.success()).unwrap_or(false);
            if dev.has_analog() {
                let cap = if sr_file.exists() && ok {
                    load_sr(&sr_file)
                } else {
                    Err(explain_error(&err, ok))
                };
                let _ = std::fs::remove_file(&sr_file);
                return cap;
            }
            if dec.len() == 0 {
                return Err(explain_error(&err, ok));
            }
            let first = batch.first.unwrap_or(0);
            let channels: Vec<Channel> = batch
                .edges
                .into_iter()
                .enumerate()
                .map(|(ch, e)| Channel::new(first >> ch & 1 != 0, e))
                .collect();
            let mut cap = Capture::new(req.rate as f64, dec.len(), channels);
            cap.names = dev.logic.clone();
            Ok(cap)
        })();
        let _ = tx.send(result);
        repaint();
    });
    job
}

pub fn explain_error(stderr: &str, ok: bool) -> String {
    let s = stderr.trim();
    if s.contains("LIBUSB_ERROR_ACCESS") || s.contains("Unable to open device") {
        "The device is busy: close PulseView (or any other program using it) and try again.".into()
    } else if s.contains("No devices found") || s.contains("Failed to") || s.is_empty() && !ok {
        format!(
            "Device not found. Check the cable (and the connection string for serial/network devices). {s}"
        )
    } else if s.is_empty() {
        "Capture cancelled.".into()
    } else {
        s.to_string()
    }
}

// ---- Live (continuous) capture ------------------------------------------------------

pub enum LiveMsg {
    /// The stream has started: sample rate, first sample, logic channel names and analog (name, unit).
    Start {
        rate: f64,
        first: u64,
        names: Vec<String>,
        analog: Vec<(String, String)>,
    },
    /// New edges and analog samples; the capture is now `len` samples long.
    Data {
        len: u64,
        edges: Vec<Vec<u64>>,
        analog: Vec<Vec<f32>>,
    },
    /// The acquisition ended: `None` = stopped normally, `Some(error)` otherwise.
    End(Option<String>),
}

/// A continuous capture: sigrok-cli streams until stopped, data is decoded on the
/// background thread and sent to the UI in small batches.
pub struct LiveJob {
    pub started: std::time::Instant,
    child: Arc<Mutex<Option<Child>>>,
    rx: mpsc::Receiver<LiveMsg>,
    pub stopping: bool,
}

impl LiveJob {
    pub fn poll(&self) -> Vec<LiveMsg> {
        self.rx.try_iter().collect()
    }

    /// Stops the acquisition. sigrok-cli stops on any key on its stdin; kill as a fallback.
    pub fn stop(&mut self) {
        self.stopping = true;
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let ok = child
                .stdin
                .as_mut()
                .is_some_and(|s| s.write_all(b"\n").and_then(|_| s.flush()).is_ok());
            if !ok {
                let _ = child.kill();
            }
        }
    }
}

impl Drop for LiveJob {
    /// Never leave sigrok-cli streaming in the background.
    fn drop(&mut self) {
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }
}

pub fn start_live(dev: Device, rate: u64, repaint: impl Fn() + Send + 'static) -> LiveJob {
    let child_slot: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    let (tx, rx) = mpsc::channel();
    let job = LiveJob {
        started: std::time::Instant::now(),
        child: child_slot.clone(),
        rx,
        stopping: false,
    };

    std::thread::spawn(move || {
        prime_rate(&dev, rate);
        let mut cmd = base_command(&dev, rate);
        if dev.has_analog() {
            // Live with analog channels: the text "analog" output, analog channels only.
            cmd.arg("-C").arg(dev.analog.join(","));
        }
        cmd.args([
            "--continuous",
            "-O",
            if dev.has_analog() { "analog" } else { "binary" },
        ])
        // stdin must stay open: sigrok-cli stops at the first key (or EOF) on it.
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(LiveMsg::End(Some(format!(
                    "Could not start sigrok-cli ({e}). Install it with: brew install sigrok-cli"
                ))));
                repaint();
                return;
            }
        };
        let mut stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        *child_slot.lock().unwrap() = Some(child);
        let err_thread = std::thread::spawn(move || {
            let mut err = String::new();
            let _ = stderr.read_to_string(&mut err);
            err
        });

        let mut dec = Decoder::new(&dev);
        let mut batch = Batch::default();
        let mut started = false;
        let mut buf = vec![0u8; 1 << 16];
        let mut last_send = std::time::Instant::now();
        loop {
            let n = match stdout.read(&mut buf) {
                Ok(0) | Err(_) => 0,
                Ok(n) => n,
            };
            if n > 0 {
                dec.feed(&buf[..n], &mut batch);
            }
            // Batch updates (~30 per second) so the UI is not flooded.
            if (n == 0 || last_send.elapsed().as_millis() >= 33) && dec.len() > 0 {
                if !started {
                    started = true;
                    let _ = tx.send(LiveMsg::Start {
                        rate: (rate as f64).max(1.0),
                        first: batch.first.unwrap_or(0),
                        names: if dev.has_analog() {
                            Vec::new()
                        } else {
                            dev.logic.clone()
                        },
                        analog: dec.analog_meta(),
                    });
                }
                let b = std::mem::take(&mut batch);
                if tx
                    .send(LiveMsg::Data {
                        len: dec.len(),
                        edges: b.edges,
                        analog: b.analog,
                    })
                    .is_err()
                {
                    break;
                }
                last_send = std::time::Instant::now();
                repaint();
            }
            if n == 0 {
                break;
            }
        }
        let err = err_thread.join().unwrap_or_default();
        if let Some(c) = child_slot.lock().unwrap().as_mut() {
            let _ = c.wait();
        }
        let msg = if dec.len() == 0 {
            Some(explain_error(&err, false))
        } else {
            None
        };
        let _ = tx.send(LiveMsg::End(msg));
        repaint();
    });
    job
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
        let high =
            ((duty(start as f64 / rate).clamp(0.0, 1.0) * width as f64).round() as u64).min(width);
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
    Channel::new(
        initial,
        edges_at.iter().map(|t| (t * rate) as u64).collect(),
    )
}

/// Example signals, to try the program without a logic analyzer.
pub fn demo(rate: f64, seconds: f64) -> Capture {
    let len = (rate * seconds) as u64;
    let on = |t: f64, from: f64| t >= from;
    let channels = vec![
        // D0: 20 kHz PWM ramping 0 -> 80% in 1 s, after an enable.
        pwm(rate, len, 20_000.0, |t| {
            if on(t, 0.2) { (t - 0.2).min(0.8) } else { 0.0 }
        }),
        // D1: enable going high at 0.2 s.
        step(&[0.2], rate, false),
        // D2: 1 kHz clock, 50%.
        pwm(rate, len, 1_000.0, |_| 0.5),
        // D3: 5 kHz PWM with duty modulated between 20% and 80% (1 Hz).
        pwm(rate, len, 5_000.0, |t| {
            0.5 + 0.3 * (t * std::f64::consts::TAU).sin()
        }),
        // D4: 10 kHz clock bursts, 50 ms on every 200 ms.
        pwm(rate, len, 10_000.0, |t| {
            if (t % 0.2) < 0.05 { 0.5 } else { 0.0 }
        }),
        // D5: 50 µs pulses every 100 ms.
        pwm(rate, len, 10.0, |_| 50e-6 * 10.0),
        // D6: 50 kHz PWM at 25%.
        pwm(rate, len, 50_000.0, |_| 0.25),
    ];
    let mut cap = Capture::new(rate, len, channels);
    let tau = std::f64::consts::TAU;
    // A0: 50 Hz sine, 2 V amplitude, 1 V offset, with a little noise.
    let a0: Vec<f32> = (0..len)
        .map(|i| {
            let t = i as f64 / rate;
            let noise = ((i.wrapping_mul(2_654_435_761) >> 7) % 1000) as f64 / 1000.0 - 0.5;
            (1.0 + 2.0 * (tau * 50.0 * t).sin() + 0.05 * noise) as f32
        })
        .collect();
    // A1: motor current following the D0 ramp (first-order lag, 50 ms), in amps.
    let mut i_mot = 0.0f64;
    let a1: Vec<f32> = (0..len)
        .map(|i| {
            let t = i as f64 / rate;
            let target = if t >= 0.2 {
                4.0 * (t - 0.2).min(0.8) / 0.8
            } else {
                0.0
            };
            i_mot += (target - i_mot) / (0.05 * rate);
            i_mot as f32
        })
        .collect();
    cap.analog = vec![
        AnalogChannel::new("A0".into(), "V".into(), a0),
        AnalogChannel::new("A1".into(), "A".into(), a1),
    ];
    cap
}

// ---- File ------------------------------------------------------------------------

/// Capture files (.psc; .fx2l from FX2 Logic, the old name, use the same format).
/// Version 1: logic channels only. Version 2 adds channel names and analog channels.
const MAGIC: &[u8; 8] = b"FX2LOGIC";
const MAGIC2: &[u8; 8] = b"FX2LOGI2";

fn write_str(f: &mut impl Write, s: &str) -> std::io::Result<()> {
    f.write_all(&(s.len() as u32).to_le_bytes())?;
    f.write_all(s.as_bytes())
}

/// Saves the capture (logic: edges only, so files stay small; analog: samples).
pub fn save(cap: &Capture, path: &Path) -> std::io::Result<()> {
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    f.write_all(MAGIC2)?;
    f.write_all(&cap.rate.to_le_bytes())?;
    f.write_all(&cap.len.to_le_bytes())?;
    f.write_all(&(cap.channels.len() as u64).to_le_bytes())?;
    for (i, ch) in cap.channels.iter().enumerate() {
        write_str(&mut f, cap.names.get(i).map_or("", |s| s.as_str()))?;
        f.write_all(&[ch.initial as u8])?;
        f.write_all(&(ch.edges.len() as u64).to_le_bytes())?;
        for e in &ch.edges {
            f.write_all(&e.to_le_bytes())?;
        }
    }
    f.write_all(&(cap.analog.len() as u64).to_le_bytes())?;
    for a in &cap.analog {
        write_str(&mut f, &a.name)?;
        write_str(&mut f, &a.unit)?;
        f.write_all(&(a.samples.len() as u64).to_le_bytes())?;
        for v in &a.samples {
            f.write_all(&v.to_le_bytes())?;
        }
    }
    f.flush()
}

pub fn load(path: &Path) -> Result<Capture, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let v2 = bytes.starts_with(MAGIC2);
    if !v2 && !bytes.starts_with(MAGIC) {
        return Err(
            "Unrecognised format (expected a .psc or .fx2l file saved by this program)".into(),
        );
    }
    let mut pos = MAGIC.len();
    let take = |p: &mut usize, n: usize| -> Result<&[u8], String> {
        let s = bytes.get(*p..*p + n).ok_or("Truncated file")?;
        *p += n;
        Ok(s)
    };
    let u64_at = |p: &mut usize| -> Result<u64, String> {
        Ok(u64::from_le_bytes(take(p, 8)?.try_into().unwrap()))
    };
    let str_at = |p: &mut usize| -> Result<String, String> {
        let n = u32::from_le_bytes(take(p, 4)?.try_into().unwrap()) as usize;
        Ok(String::from_utf8_lossy(take(p, n)?).into_owned())
    };
    let rate = f64::from_bits(u64_at(&mut pos)?);
    let len = u64_at(&mut pos)?;
    let n = u64_at(&mut pos)? as usize;
    let mut channels = Vec::with_capacity(n);
    let mut names = Vec::with_capacity(n);
    for i in 0..n {
        let name = if v2 { str_at(&mut pos)? } else { String::new() };
        names.push(if name.is_empty() {
            format!("D{i}")
        } else {
            name
        });
        let initial = take(&mut pos, 1)?[0] != 0;
        let ne = u64_at(&mut pos)? as usize;
        let mut edges = Vec::with_capacity(ne);
        for _ in 0..ne {
            edges.push(u64_at(&mut pos)?);
        }
        channels.push(Channel::new(initial, edges));
    }
    let mut cap = Capture::new(rate, len, channels);
    cap.names = names;
    if v2 {
        let na = u64_at(&mut pos)? as usize;
        for _ in 0..na {
            let name = str_at(&mut pos)?;
            let unit = str_at(&mut pos)?;
            let ns = u64_at(&mut pos)? as usize;
            let raw = take(&mut pos, ns * 4)?;
            let v: Vec<f32> = raw
                .as_chunks::<4>()
                .0
                .iter()
                .map(|c| f32::from_le_bytes(*c))
                .collect();
            cap.analog.push(AnalogChannel::new(name, unit, v));
        }
    }
    Ok(cap)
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
        let path = std::env::temp_dir().join("probescope_test.psc");
        save(&c, &path).unwrap();
        let l = load(&path).unwrap();
        assert_eq!(l.len, c.len);
        assert_eq!(l.rate, c.rate);
        for (a, b) in l.channels.iter().zip(&c.channels) {
            assert_eq!(a.initial, b.initial);
            assert_eq!(a.edges, b.edges);
        }
        assert_eq!(l.names, c.names);
        assert_eq!(l.analog.len(), c.analog.len());
        for (a, b) in l.analog.iter().zip(&c.analog) {
            assert_eq!((&a.name, &a.unit), (&b.name, &b.unit));
            assert_eq!(a.samples, b.samples);
        }
        let _ = std::fs::remove_file(path);
    }

    const SHOW_DEMO: &str = "Driver functions:
    Demo device
    Logic analyzer
    Oscilloscope
Scan options:
    logic_channels
    analog_channels
    limit_frames
demo - Demo device with 13 channels: D0 D1 D2 D3 D4 D5 D6 D7 A0 A1 A2 A3 A4
Channel groups:
    Logic: channels D0 D1 D2 D3 D4 D5 D6 D7
    Analog: channels A0 A1 A2 A3 A4
    A0: channel A0
    A1: channel A1
Supported configuration options across all channel groups:
    continuous: on, off
    limit_samples: 0 (current)
    limit_time: 0 (current)
    limit_frames: 0 (current)
    samplerate (1 Hz - 1 GHz in steps of 1 Hz)
    Supported triggers: 0 1 r f e 
    captureratio: 20 (current)
";

    /// Real output of an AZ-Delivery FX2 analyzer (sigrok-cli 0.7, libsigrok 0.5.2).
    const SHOW_FX2: &str = "Driver functions:
    Logic analyzer
Scan options:
    conn
fx2lafw:conn=2.2 - Saleae Logic [S/N: Saleae Logic] with 8 channels: D0 D1 D2 D3 D4 D5 D6 D7
Channel groups:
    Logic: channels D0 D1 D2 D3 D4 D5 D6 D7
Supported configuration options across all channel groups:
    continuous: on, off
    limit_samples: 0 (current)
    conn: 2.2 (current)
    samplerate - supported samplerates:
      20 kHz (current)
      25 kHz
      50 kHz
      100 kHz
      200 kHz
      250 kHz
      500 kHz
      1 MHz
      2 MHz
      3 MHz
      4 MHz
      6 MHz
      8 MHz
      12 MHz
      16 MHz
      24 MHz
      48 MHz
    Supported triggers: 0 1 r f e 
    captureratio: 0 (current)
";

    #[test]
    fn parses_show_output() {
        let d = parse_show("demo", SHOW_DEMO).unwrap();
        assert_eq!(d.desc, "Demo device");
        assert_eq!(d.logic.len(), 8);
        assert_eq!(d.analog, vec!["A0", "A1", "A2", "A3", "A4"]);
        assert!(d.triggers && d.continuous && !d.frames);
        assert!(d.rates.contains(&1_000_000) && d.rates.contains(&2_000));
        let f = parse_show("fx2lafw", SHOW_FX2).unwrap();
        assert_eq!(f.desc, "Saleae Logic");
        assert_eq!(f.logic.len(), 8);
        assert!(f.analog.is_empty());
        assert_eq!(f.rates.len(), 17);
        assert_eq!((f.rates[0], f.rates[16]), (20_000, 48_000_000));
        assert!(f.triggers && f.continuous && !f.frames);
        assert!(!f.has_analog());
        assert!(parse_show("x", "sr: No devices found.").is_err());
    }

    #[test]
    fn parses_scan_output() {
        let s = parse_scan(
            "The following devices were found:\ndemo - Demo device with 13 channels: D0 A0\nfx2lafw:conn=1.7 - Saleae Logic with 8 channels: D0 D1\n",
        );
        assert_eq!(s[0], ("demo".into(), "Demo device".into()));
        // A single FX2: the bare driver name (the USB address changes on replug).
        assert_eq!(s[1], ("fx2lafw".into(), "Saleae Logic".into()));
        // Two FX2s: keep the addresses to tell them apart.
        let two = parse_scan(
            "fx2lafw:conn=1.7 - Saleae Logic with 8 channels: D0\nfx2lafw:conn=1.9 - Saleae Logic with 8 channels: D0\n",
        );
        assert_eq!(two[0].0, "fx2lafw:conn=1.7");
        assert_eq!(two[1].0, "fx2lafw:conn=1.9");
    }

    #[test]
    fn decodes_analog_text_in_chunks() {
        let dev = parse_show("demo", SHOW_DEMO).unwrap();
        let text = "A0: -10.0000 V DC\nA0: -9.0000 V DC\nA1: 0.0 mV DC\nA1: 3.0902 V DC\nA2: 1.5 V DC\nA2: 2 V DC\nA3: 1 V\nA3: 1 V\nA4: 0 V\nA4: 0 V\nA1: 500 mV DC\n";
        let mut dec = Decoder::new(&dev);
        let mut batch = Batch::default();
        for c in text.as_bytes().chunks(5) {
            dec.feed(c, &mut batch);
        }
        assert_eq!(dec.len(), 2);
        assert_eq!(batch.analog[0], vec![-10.0, -9.0]);
        assert_eq!(batch.analog[1], vec![0.0, 3.0902, 0.5]);
        assert_eq!(dec.analog_meta()[1], ("A1".into(), "V".into()));
        assert_eq!(split_prefix("mA"), (1e-3, "A".into()));
        assert_eq!(split_prefix("°C"), (1.0, "°C".into()));
        assert_eq!(split_prefix("m"), (1.0, "m".into()));
    }

    #[test]
    fn decodes_binary_two_bytes_split_mid_sample() {
        let mut dev = Device::fx2_default();
        dev.logic = default_names(16);
        let data: Vec<u8> = [0x0001u16, 0x0100, 0x0101, 0x0000]
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        let mut dec = Decoder::new(&dev);
        let mut batch = Batch::default();
        dec.feed(&data[..3], &mut batch);
        dec.feed(&data[3..], &mut batch);
        assert_eq!(dec.len(), 4);
        assert_eq!(batch.edges[0], vec![1, 2, 3]);
        assert_eq!(batch.edges[8], vec![1, 3]);
    }
}
