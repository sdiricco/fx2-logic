//! Main window.

use crate::analysis::{AnalogStats, Capture, Stats, analog_stats, duty_series, stats};
use crate::capture::{self, CaptureJob, CaptureRequest, Device, Edge, LiveJob, LiveMsg};
use crate::wave::{self, ACOLORS, COLORS, Cursors, Kind, Row, View, fmt_freq, fmt_time, fmt_value};
use egui::{Color32, RichText};
use egui_plot::{Line, Plot};
use std::sync::mpsc;

const DURATIONS: &[f64] = &[0.01, 0.1, 0.5, 1.0, 2.0, 3.0, 5.0, 10.0];
const RAMP_WINDOWS_MS: &[f64] = &[1.0, 5.0, 10.0, 50.0, 100.0];

#[derive(PartialEq, Clone, Copy)]
enum Scope {
    Visible,
    Cursors,
    All,
}

#[derive(PartialEq, Clone, Copy)]
enum Mode {
    /// Fixed duration, optional trigger.
    Single,
    /// Continuous recording until Stop.
    Live,
}

/// Live recording stops by itself above this many edges (~16 bytes each).
const LIVE_MAX_EDGES: usize = 120_000_000;

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Measures,
    Ramp,
}

struct ChannelCfg {
    kind: Kind,
    /// Device name (D0, A1, CH2…).
    id: String,
    /// User name (editable).
    name: String,
    visible: bool,
}

impl ChannelCfg {
    fn color(&self) -> Color32 {
        match self.kind {
            Kind::Logic(i) => COLORS[i % COLORS.len()],
            Kind::Analog(i) => ACOLORS[i % ACOLORS.len()],
        }
    }
}

/// Results of device scans and queries, which run on background threads.
enum DevMsg {
    Scanned(Result<Vec<(String, String)>, String>),
    Queried(Result<Device, String>),
}

/// Cached measurements: (generation, range), logic and analog stats.
type StatsCache = ((u64, u64, u64), Vec<Stats>, Vec<Option<AnalogStats>>);

/// Generation, channel and window of the cached duty-over-time series.
type RampKey = (u64, usize, u64, u64);

pub struct App {
    cap: Option<Capture>,
    /// Bumped on every new capture: invalidates the caches.
    generation: u64,
    channels: Vec<ChannelCfg>,

    /// Selected device and what it can do.
    device: Device,
    /// Devices found by the last scan: (spec, description).
    devices: Vec<(String, String)>,
    dev_rx: Option<mpsc::Receiver<DevMsg>>,
    /// What the device thread is doing ("Scanning…"), if anything.
    dev_busy: Option<String>,
    /// "Other device" form: driver spec typed by the user.
    other_open: bool,
    other_spec: String,
    drivers: Vec<(String, String)>,

    rate: u64,
    duration: f64,
    trigger: Option<(usize, Edge)>,
    job: Option<CaptureJob>,
    mode: Mode,
    live: Option<LiveJob>,
    /// Live: keep the view on the newest data.
    follow: bool,
    status: String,
    error: bool,

    view: View,
    fit_pending: bool,
    cursors: Cursors,

    tab: Tab,
    scope: Scope,
    stats_cache: Option<StatsCache>,
    ramp_ch: usize,
    ramp_window_ms: f64,
    ramp_cache: Option<(RampKey, Vec<[f64; 2]>)>,

    /// Command-line test mode (see `TestArgs`).
    test: TestArgs,
}

/// Arguments to exercise the UI without a logic analyzer:
/// `--demo`, `--open <file.psc|file.fx2l|file.sr>`, `--device <spec>`, `--rate <Hz>`, `--capture`, `--trigger none|D<n>r|D<n>f`,
/// `--view <start_ms>,<end_ms>`, `--tab ramp`, `--screenshot <file.png>`.
#[derive(Default)]
struct TestArgs {
    view_ms: Option<(f64, f64)>,
    screenshot: Option<std::path::PathBuf>,
    frames: u32,
    /// Start a real capture on launch; the screenshot is taken once it has finished.
    capture: bool,
    /// `--live <s>`: record live for this many seconds, screenshot while recording.
    live_secs: Option<f64>,
    frames_with_data: u32,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let mut app = App {
            cap: None,
            generation: 0,
            channels: Vec::new(),
            device: Device::fx2_default(),
            devices: Vec::new(),
            dev_rx: None,
            dev_busy: None,
            other_open: false,
            other_spec: String::new(),
            drivers: Vec::new(),
            rate: 4_000_000,
            duration: 3.0,
            trigger: None,
            job: None,
            mode: Mode::Single,
            live: None,
            follow: true,
            status: "Ready. Connect a device and press Capture, or try the Demo.".into(),
            error: false,
            view: View::default(),
            fit_pending: true,
            cursors: Cursors::default(),
            tab: Tab::Measures,
            scope: Scope::Visible,
            stats_cache: None,
            ramp_ch: 0,
            ramp_window_ms: 10.0,
            ramp_cache: None,
            test: TestArgs::default(),
        };
        let args: Vec<String> = std::env::args().collect();
        let arg = |name: &str| {
            args.iter()
                .position(|a| a == name)
                .and_then(|i| args.get(i + 1))
                .cloned()
        };
        app.sync_channels();
        if let Some(spec) = arg("--device") {
            match capture::query(&spec) {
                Ok(d) => app.set_device(d),
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            }
        } else {
            app.scan(&cc.egui_ctx);
        }
        if let Some(r) = arg("--rate").and_then(|r| r.parse().ok()) {
            app.rate = r;
        }
        if args.iter().any(|a| a == "--demo") {
            app.set_capture(capture::demo(4e6, 3.0), "Demo");
        }
        if let Some(f) = arg("--open") {
            let path = std::path::PathBuf::from(&f);
            let loaded = if path.extension().is_some_and(|e| e == "sr") {
                capture::load_sr(&path)
            } else {
                capture::load(&path)
            };
            match loaded {
                Ok(c) => app.set_capture(c, &format!("Opened {f}")),
                Err(e) => {
                    app.status = e;
                    app.error = true;
                }
            }
        }
        if let Some(v) = arg("--view") {
            let p: Vec<f64> = v.split(',').filter_map(|x| x.parse().ok()).collect();
            if p.len() == 2 {
                app.test.view_ms = Some((p[0], p[1]));
            }
        }
        if arg("--tab").as_deref() == Some("ramp") {
            app.tab = Tab::Ramp;
        }
        app.test.screenshot = arg("--screenshot").map(Into::into);
        app.test.capture = args.iter().any(|a| a == "--capture");
        app.test.live_secs = arg("--live").and_then(|s| s.parse().ok());
        if app.test.live_secs.is_some() {
            app.mode = Mode::Live;
        }
        if let Some(t) = arg("--trigger") {
            app.trigger = (|| {
                let ch: usize = t.get(1..2)?.parse().ok()?;
                let e = if t.ends_with('f') {
                    Edge::Falling
                } else {
                    Edge::Rising
                };
                Some((ch, e))
            })();
        }
        app
    }

    /// Rebuilds the channel list from the capture (or the device, without one),
    /// keeping the names the user gave to channels that are still there.
    fn sync_channels(&mut self) {
        let wanted: Vec<(Kind, String)> = match &self.cap {
            Some(c) => c
                .names
                .iter()
                .enumerate()
                .map(|(i, n)| (Kind::Logic(i), n.clone()))
                .chain(
                    c.analog
                        .iter()
                        .enumerate()
                        .map(|(i, a)| (Kind::Analog(i), a.name.clone())),
                )
                .collect(),
            None => self
                .device
                .logic
                .iter()
                .enumerate()
                .map(|(i, n)| (Kind::Logic(i), n.clone()))
                .chain(
                    self.device
                        .analog
                        .iter()
                        .enumerate()
                        .map(|(i, n)| (Kind::Analog(i), n.clone())),
                )
                .collect(),
        };
        let same = wanted.len() == self.channels.len()
            && wanted
                .iter()
                .zip(&self.channels)
                .all(|((k, id), c)| *k == c.kind && *id == c.id);
        if same {
            return;
        }
        let old = std::mem::take(&mut self.channels);
        self.channels = wanted
            .into_iter()
            .map(|(kind, id)| {
                let prev = old.iter().find(|c| c.id == id);
                ChannelCfg {
                    kind,
                    name: prev.map_or_else(|| id.clone(), |c| c.name.clone()),
                    visible: prev.is_none_or(|c| c.visible),
                    id,
                }
            })
            .collect();
        self.ramp_ch = 0;
    }

    /// User name of a logic channel of the selected device.
    fn logic_name(&self, i: usize) -> String {
        let id = self
            .device
            .logic
            .get(i)
            .cloned()
            .unwrap_or_else(|| format!("D{i}"));
        self.channels
            .iter()
            .find(|c| c.id == id)
            .map_or(id, |c| c.name.clone())
    }

    // ---- Devices ---------------------------------------------------------------------
    fn dev_thread(
        &mut self,
        ctx: &egui::Context,
        busy: &str,
        f: impl FnOnce() -> DevMsg + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
        self.dev_rx = Some(rx);
        self.dev_busy = Some(busy.into());
    }

    fn scan(&mut self, ctx: &egui::Context) {
        self.dev_thread(ctx, "Scanning for devices…", || {
            DevMsg::Scanned(capture::scan())
        });
    }

    fn query(&mut self, ctx: &egui::Context, spec: String) {
        self.dev_thread(ctx, &format!("Opening {spec}…"), move || {
            DevMsg::Queried(capture::query(&spec))
        });
    }

    fn set_device(&mut self, d: Device) {
        if !d.rates.is_empty() && !d.rates.contains(&self.rate) {
            // Closest rate not above 4 MHz, or the lowest one.
            self.rate = d
                .rates
                .iter()
                .copied()
                .filter(|&r| r <= 4_000_000)
                .max()
                .unwrap_or(d.rates[0]);
        }
        if self.trigger.is_some_and(|(ch, _)| ch >= d.logic.len()) || !d.triggers {
            self.trigger = None;
        }
        if !d.continuous {
            self.mode = Mode::Single;
        }
        self.status = format!(
            "Device: {} · {} logic, {} analog channels.",
            d.desc,
            d.logic.len(),
            d.analog.len()
        );
        self.error = false;
        self.device = d;
        if self.cap.is_none() {
            self.sync_channels();
        }
    }

    fn poll_devices(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.dev_rx else { return };
        let Ok(msg) = rx.try_recv() else { return };
        self.dev_rx = None;
        self.dev_busy = None;
        match msg {
            DevMsg::Scanned(Ok(list)) => {
                self.devices = list;
                // Open the first real device found (the demo driver is always there).
                if !self.device.queried
                    && let Some((spec, _)) = self
                        .devices
                        .iter()
                        .find(|(s, _)| !s.starts_with("demo"))
                        .cloned()
                {
                    self.query(ctx, spec);
                }
            }
            DevMsg::Scanned(Err(e)) | DevMsg::Queried(Err(e)) => {
                self.status = e;
                self.error = true;
            }
            DevMsg::Queried(Ok(d)) => self.set_device(d),
        }
    }

    fn set_capture(&mut self, cap: Capture, what: &str) {
        self.status = format!(
            "{what}: {} samples at {} ({}).",
            cap.len,
            fmt_freq(cap.rate),
            fmt_time(cap.duration_s())
        );
        self.error = false;
        self.cap = Some(cap);
        self.generation += 1;
        self.fit_pending = true;
        self.cursors = Cursors::default();
        self.sync_channels();
    }

    fn start_capture(&mut self, ctx: &egui::Context) {
        let req = CaptureRequest {
            device: self.device.clone(),
            rate: self.rate,
            samples: (self.rate as f64 * self.duration) as u64,
            trigger: self.trigger,
        };
        let ctx = ctx.clone();
        self.job = Some(capture::start(req, move || ctx.request_repaint()));
        self.status = match self.trigger {
            Some((ch, e)) => format!(
                "Waiting for trigger on {} ({} edge)…",
                self.logic_name(ch),
                if e == Edge::Rising {
                    "rising"
                } else {
                    "falling"
                }
            ),
            None => "Capturing…".into(),
        };
        self.error = false;
    }

    fn start_live(&mut self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        self.live = Some(capture::start_live(
            self.device.clone(),
            self.rate,
            move || ctx.request_repaint(),
        ));
        self.follow = true;
        self.status = "Live: starting…".into();
        self.error = false;
    }

    fn poll_live(&mut self) {
        let Some(job) = &mut self.live else { return };
        let mut ended = None;
        let mut started = false;
        for msg in job.poll() {
            match msg {
                LiveMsg::Start {
                    rate,
                    first,
                    names,
                    analog,
                } => {
                    self.cap = Some(Capture::live(rate, first, names, &analog));
                    self.generation += 1;
                    self.cursors = Cursors::default();
                    // Start with a 1 s window that follows the newest data.
                    self.view.spp = rate / self.view.width.max(1.0) as f64;
                    self.fit_pending = false;
                    started = true;
                }
                LiveMsg::Data { len, edges, analog } => {
                    if let Some(cap) = &mut self.cap {
                        cap.append(len, edges, analog);
                    }
                }
                LiveMsg::End(err) => ended = Some(err),
            }
        }
        if let Some(cap) = &self.cap {
            let secs = job.started.elapsed().as_secs_f64();
            let mb = cap.memory() as f64 / 1e6;
            let amount = if cap.channels.is_empty() {
                format!("{} samples", cap.len)
            } else {
                format!("{} edges", cap.edge_count())
            };
            self.status = format!(
                "Live: {} recorded · {amount} · {:.0} MB",
                fmt_time(cap.duration_s()),
                mb
            );
            // The device streams at the real sample rate: much less data than expected
            // means the USB link cannot keep up and the recording has gaps.
            let expected = (secs - 0.5).max(0.0) * cap.rate;
            if expected > 2.0 * cap.rate && (cap.len as f64) < 0.85 * expected {
                self.status += " · ⚠ USB too slow for this sample rate: lower it";
            }
            if cap.memory() > LIVE_MAX_EDGES * 16 && !job.stopping {
                job.stop();
                self.status += " · stopped: memory limit reached";
            }
        }
        if started {
            self.sync_channels();
        }
        if let Some(err) = ended {
            self.live = None;
            if let Some(cap) = &mut self.cap {
                cap.finish();
                self.generation += 1;
            }
            match err {
                Some(e) => {
                    self.status = e;
                    self.error = true;
                }
                None => {
                    if let Some(cap) = &self.cap {
                        self.status = format!(
                            "Live recording stopped: {} recorded.",
                            fmt_time(cap.duration_s())
                        );
                    }
                }
            }
        }
    }

    fn poll_job(&mut self) {
        let Some(job) = &self.job else { return };
        if let Some(res) = job.poll() {
            self.job = None;
            match res {
                Ok(cap) => self.set_capture(cap, "Capture"),
                Err(e) => {
                    self.status = e;
                    self.error = true;
                }
            }
        }
    }

    // ---- Toolbar -------------------------------------------------------------------
    fn device_row(&mut self, ui: &mut egui::Ui) {
        let busy = self.job.is_some() || self.live.is_some() || self.dev_busy.is_some();
        ui.horizontal_wrapped(|ui| {
            ui.label("Device");
            let mut pick: Option<String> = None;
            ui.add_enabled_ui(!busy, |ui| {
                egui::ComboBox::from_id_salt("device")
                    .selected_text(&self.device.desc)
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        if self.devices.is_empty() {
                            ui.label(RichText::new("No devices found: press Scan").weak());
                        }
                        for (spec, desc) in &self.devices {
                            let sel = *spec == self.device.spec;
                            if ui
                                .selectable_label(sel, format!("{desc}  ({spec})"))
                                .clicked()
                            {
                                pick = Some(spec.clone());
                            }
                        }
                        ui.separator();
                        if ui
                            .selectable_label(self.other_open, "Other device…")
                            .clicked()
                        {
                            self.other_open = !self.other_open;
                            if self.drivers.is_empty() {
                                self.drivers = capture::drivers();
                            }
                        }
                    });
                if ui
                    .button("⟳ Scan")
                    .on_hover_text("Look for USB devices again")
                    .clicked()
                {
                    let ctx = ui.ctx().clone();
                    self.scan(&ctx);
                }
            });
            if let Some(spec) = pick {
                let ctx = ui.ctx().clone();
                self.query(&ctx, spec);
            }
            if let Some(msg) = &self.dev_busy {
                ui.spinner();
                ui.label(RichText::new(msg).weak());
            } else {
                let d = &self.device;
                let mut caps = vec![format!("{} logic", d.logic.len())];
                if !d.analog.is_empty() {
                    caps.push(format!("{} analog", d.analog.len()));
                }
                if let (Some(lo), Some(hi)) = (d.rates.first(), d.rates.last()) {
                    caps.push(format!("{}–{}", fmt_freq(*lo as f64), fmt_freq(*hi as f64)));
                }
                if !d.queried {
                    caps.push("not detected yet".into());
                }
                ui.label(RichText::new(caps.join(" · ")).weak());
            }
        });
        if self.other_open {
            ui.horizontal_wrapped(|ui| {
                ui.label("Driver");
                egui::ComboBox::from_id_salt("driver")
                    .selected_text(
                        self.other_spec
                            .split(':')
                            .next()
                            .filter(|s| !s.is_empty())
                            .unwrap_or("choose…"),
                    )
                    .height(400.0)
                    .show_ui(ui, |ui| {
                        for (name, desc) in &self.drivers {
                            if ui.selectable_label(false, format!("{name} — {desc}")).clicked() {
                                self.other_spec = name.clone();
                            }
                        }
                    });
                ui.add(
                    egui::TextEdit::singleline(&mut self.other_spec)
                        .hint_text("rigol-ds:conn=tcp-raw/192.168.1.10/5555")
                        .desired_width(320.0),
                )
                .on_hover_text(
                    "Driver name, plus :conn=… for serial (conn=/dev/cu.usbserial-1) or network devices",
                );
                if ui
                    .add_enabled(!busy && !self.other_spec.trim().is_empty(), egui::Button::new("Connect"))
                    .clicked()
                {
                    let ctx = ui.ctx().clone();
                    let spec = self.other_spec.trim().to_string();
                    self.query(&ctx, spec);
                }
            });
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        self.device_row(ui);
        ui.horizontal_wrapped(|ui| {
            let busy = self.job.is_some() || self.live.is_some() || self.dev_busy.is_some();
            ui.add_enabled_ui(!busy, |ui| {
                ui.selectable_value(&mut self.mode, Mode::Single, "Single")
                    .on_hover_text("Capture a fixed duration, optionally on a trigger");
                ui.add_enabled_ui(self.device.continuous, |ui| {
                    ui.selectable_value(&mut self.mode, Mode::Live, "Live")
                        .on_hover_text("Record continuously until Stop")
                        .on_disabled_hover_text(
                            "This device does not support continuous streaming",
                        );
                });
                ui.separator();
                ui.label("Sample rate");
                if self.device.rates.is_empty() {
                    ui.label(RichText::new("set by the device").weak());
                } else {
                    egui::ComboBox::from_id_salt("rate")
                        .selected_text(fmt_freq(self.rate as f64))
                        .height(400.0)
                        .show_ui(ui, |ui| {
                            for &r in &self.device.rates {
                                ui.selectable_value(&mut self.rate, r, fmt_freq(r as f64));
                            }
                        });
                }
                if self.mode == Mode::Live {
                    return;
                }
                ui.label("Duration");
                if self.device.frames {
                    ui.label(RichText::new("1 frame").weak());
                } else {
                    egui::ComboBox::from_id_salt("dur")
                        .selected_text(fmt_time(self.duration))
                        .show_ui(ui, |ui| {
                            for &d in DURATIONS {
                                ui.selectable_value(&mut self.duration, d, fmt_time(d));
                            }
                        });
                }
                if !self.device.triggers || self.device.logic.is_empty() {
                    return;
                }
                ui.label("Trigger");
                let names: Vec<String> = (0..self.device.logic.len())
                    .map(|i| self.logic_name(i))
                    .collect();
                let trig_txt = |t: Option<(usize, Edge)>| match t {
                    None => "None".to_string(),
                    Some((ch, e)) => format!(
                        "{} {}",
                        names[ch],
                        if e == Edge::Rising { "↑" } else { "↓" }
                    ),
                };
                egui::ComboBox::from_id_salt("trig")
                    .selected_text(trig_txt(self.trigger))
                    .width(190.0)
                    .height(400.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.trigger, None, "None");
                        for ch in 0..names.len() {
                            for e in [Edge::Rising, Edge::Falling] {
                                let t = Some((ch, e));
                                ui.selectable_value(&mut self.trigger, t, trig_txt(t));
                            }
                        }
                    });
            });

            let samples = self.rate as f64 * self.duration;
            if self.mode == Mode::Live && self.device.driver() == "fx2lafw" && self.rate > 8_000_000
            {
                ui.label(
                    RichText::new("⚠ live above 8 MHz may lose data")
                        .color(Color32::from_rgb(0xF2, 0x99, 0x4A)),
                );
            }
            if self.mode == Mode::Single && samples > 250e6 {
                ui.label(
                    RichText::new("⚠ too many samples").color(Color32::from_rgb(0xF2, 0x99, 0x4A)),
                );
            }

            let green = Color32::from_rgb(0x6F, 0xCF, 0x97);
            if let Some(job) = &self.job {
                if ui.button(RichText::new("■ Cancel").strong()).clicked() {
                    job.cancel();
                }
                ui.add(
                    egui::ProgressBar::new(job.progress())
                        .desired_width(140.0)
                        .show_percentage(),
                );
            } else if let Some(live) = &mut self.live {
                if ui
                    .button(
                        RichText::new("■ Stop")
                            .strong()
                            .color(Color32::from_rgb(0xEB, 0x57, 0x57)),
                    )
                    .clicked()
                {
                    live.stop();
                }
                ui.toggle_value(&mut self.follow, "⇥ Follow")
                    .on_hover_text("Keep the view on the newest data");
            } else if self.mode == Mode::Live {
                if ui
                    .button(RichText::new("● Start live").strong().color(green))
                    .clicked()
                {
                    let ctx = ui.ctx().clone();
                    self.start_live(&ctx);
                }
            } else if ui
                .button(RichText::new("● Capture").strong().color(green))
                .clicked()
            {
                let ctx = ui.ctx().clone();
                self.start_capture(&ctx);
            }

            ui.separator();
            if ui
                .add_enabled(!busy, egui::Button::new("Demo"))
                .on_hover_text(
                    "Example signals: ramping PWM, clock, bursts, pulses, two analog channels",
                )
                .clicked()
            {
                self.set_capture(capture::demo(4e6, 3.0), "Demo");
            }
            if ui.add_enabled(!busy, egui::Button::new("Open…")).clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Capture", &["psc", "fx2l", "sr"])
                    .pick_file()
            {
                let loaded = if path.extension().is_some_and(|e| e == "sr") {
                    capture::load_sr(&path)
                } else {
                    capture::load(&path)
                };
                match loaded {
                    Ok(c) => self.set_capture(c, &format!("Opened {}", path.display())),
                    Err(e) => {
                        self.status = e;
                        self.error = true;
                    }
                }
            }
            if ui
                .add_enabled(self.cap.is_some() && !busy, egui::Button::new("Save…"))
                .clicked()
                && let (Some(cap), Some(path)) = (
                    &self.cap,
                    rfd::FileDialog::new()
                        .add_filter("Capture", &["psc"])
                        .set_file_name("capture.psc")
                        .save_file(),
                )
            {
                match capture::save(cap, &path) {
                    Ok(()) => self.status = format!("Saved {}", path.display()),
                    Err(e) => {
                        self.status = e.to_string();
                        self.error = true;
                    }
                }
            }
            if ui
                .add_enabled(self.cap.is_some(), egui::Button::new("Fit ⤢"))
                .on_hover_text("Show the whole capture (F or double-click)")
                .clicked()
            {
                self.fit_pending = true;
            }
        });
        let color = if self.error {
            Color32::from_rgb(0xEB, 0x57, 0x57)
        } else {
            Color32::from_gray(160)
        };
        ui.label(RichText::new(&self.status).color(color));
        // Waiting for the trigger: explain why it might never come.
        if let (Some(job), Some((ch, e))) = (&self.job, self.trigger)
            && job.progress() == 0.0
        {
            let dir = if e == Edge::Rising {
                "goes low → high"
            } else {
                "goes high → low"
            };
            ui.label(
                    RichText::new(format!(
                        "⏳ The capture starts when {} {dir}. If the signal is already in that state or the probe is not connected, it never starts: press Cancel and set Trigger to None.",
                        self.logic_name(ch)
                    ))
                    .color(Color32::from_rgb(0xF2, 0xC9, 0x4C)),
                );
        }
    }

    // ---- Channels --------------------------------------------------------------------
    fn channel_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Channels");
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .max_height(ui.available_height() * 0.6)
            .show(ui, |ui| {
                for cfg in self.channels.iter_mut() {
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut cfg.visible, "");
                        ui.label(RichText::new(&cfg.id).monospace().color(cfg.color()));
                        ui.add(
                            egui::TextEdit::singleline(&mut cfg.name).desired_width(f32::INFINITY),
                        );
                    });
                }
            });
        ui.add_space(8.0);
        if self.device.driver() == "fx2lafw" {
            ui.label(
                RichText::new("On FX2 analyzers D0 = CH1, D1 = CH2, … Always connect GND too.")
                    .small()
                    .weak(),
            );
        } else {
            ui.label(RichText::new("Always connect GND too.").small().weak());
        }
        ui.add_space(12.0);
        ui.heading("Controls");
        ui.label(RichText::new(
            "Wheel / two-finger vertical: zoom\nTwo-finger horizontal or drag: pan\nClick: cursor A · right-click: cursor B\nDouble-click or F: fit capture\nEsc: clear cursors",
        ).small());
    }

    fn scope_range(&self, cap: &Capture) -> (u64, u64) {
        match self.scope {
            Scope::All => (0, cap.len),
            Scope::Visible => self.view.sample_range(cap.len),
            Scope::Cursors => match (self.cursors.a, self.cursors.b) {
                (Some(a), Some(b)) => {
                    let (a, b) = (
                        a.min(b).max(0.0) as u64,
                        (a.max(b).max(0.0) as u64).min(cap.len),
                    );
                    (a.min(cap.len), b)
                }
                _ => self.view.sample_range(cap.len),
            },
        }
    }

    // ---- Measurements ------------------------------------------------------------------
    fn measures(&mut self, ui: &mut egui::Ui) {
        let Some(cap) = &self.cap else {
            ui.label("No capture.");
            return;
        };
        let range = self.scope_range(cap);
        let key = (self.generation, range.0, range.1);
        if self.stats_cache.as_ref().map(|c| c.0) != Some(key) {
            let st = cap
                .channels
                .iter()
                .map(|ch| stats(ch, cap.rate, range.0, range.1))
                .collect();
            let ast = cap
                .analog
                .iter()
                .map(|ch| analog_stats(ch, cap.rate, range.0, range.1))
                .collect();
            self.stats_cache = Some((key, st, ast));
        }
        let (_, st, ast) = self.stats_cache.as_ref().unwrap();
        let has_logic = self
            .channels
            .iter()
            .any(|c| matches!(c.kind, Kind::Logic(_)));

        ui.horizontal(|ui| {
            ui.label("Measure over:");
            ui.selectable_value(&mut self.scope, Scope::Visible, "visible area");
            ui.selectable_value(&mut self.scope, Scope::Cursors, "cursors A–B");
            ui.selectable_value(&mut self.scope, Scope::All, "whole capture");
            ui.separator();
            ui.label(
                RichText::new(format!(
                    "{} → {}  ({})",
                    fmt_time(range.0 as f64 / cap.rate),
                    fmt_time(range.1 as f64 / cap.rate),
                    fmt_time(range.1.saturating_sub(range.0) as f64 / cap.rate)
                ))
                .weak(),
            );
        });

        ui.add_space(4.0);
        egui::ScrollArea::vertical().show(ui, |ui| {
            if has_logic {
            egui::Grid::new("stats")
                .striped(true)
                .spacing([18.0, 6.0])
                .show(ui, |ui| {
                    for h in [
                        "Channel",
                        "State",
                        "Frequency",
                        "Duty",
                        "Period min / max",
                        "High pulse",
                        "Edges",
                    ] {
                        ui.label(RichText::new(h).strong());
                    }
                    ui.end_row();
                    for cfg in &self.channels {
                        let Kind::Logic(i) = cfg.kind else { continue };
                        let Some(s) = st.get(i) else { continue };
                        if !cfg.visible {
                            continue;
                        }
                        ui.label(RichText::new(&cfg.name).color(cfg.color()));
                        match s.constant {
                            Some(true) => ui.label("always HIGH").on_hover_text(
                                "A disconnected input reads high: check the probe and GND",
                            ),
                            Some(false) => ui.label("always LOW"),
                            None if s.freq.is_some() => ui.label("PWM / clock"),
                            None if s.edges == 1 => ui.label("single edge"),
                            None => ui.label("pulses"),
                        };
                        ui.label(s.freq.map(fmt_freq).unwrap_or_else(|| "—".into()));
                        ui.label(
                            RichText::new(format!("{:.2} %", s.duty * 100.0))
                                .monospace()
                                .strong(),
                        );
                        ui.label(match (s.period_min, s.period_max) {
                            (Some(a), Some(b)) => format!("{} / {}", fmt_time(a), fmt_time(b)),
                            _ => "—".into(),
                        });
                        ui.label(s.high_width.map(fmt_time).unwrap_or_else(|| "—".into()));
                        ui.label(s.edges.to_string());
                        ui.end_row();
                    }
                });
            }
            let analog: Vec<&ChannelCfg> = self
                .channels
                .iter()
                .filter(|c| c.visible && matches!(c.kind, Kind::Analog(_)))
                .collect();
            if analog.is_empty() {
                return;
            }
            ui.add_space(10.0);
            egui::Grid::new("astats")
                .striped(true)
                .spacing([18.0, 6.0])
                .show(ui, |ui| {
                    for h in ["Analog", "Min", "Max", "Peak-peak", "Mean", "RMS", "Frequency"] {
                        ui.label(RichText::new(h).strong());
                    }
                    ui.end_row();
                    for cfg in analog {
                        let Kind::Analog(i) = cfg.kind else { continue };
                        let unit = &cap.analog[i].unit;
                        ui.label(RichText::new(&cfg.name).color(cfg.color()));
                        match ast.get(i).cloned().flatten() {
                            Some(a) => {
                                let v = |x: f64| fmt_value(x, unit);
                                ui.label(v(a.min as f64));
                                ui.label(v(a.max as f64));
                                ui.label(RichText::new(v((a.max - a.min) as f64)).monospace().strong());
                                ui.label(v(a.mean));
                                ui.label(v(a.rms));
                                let f = a.freq.map(fmt_freq).unwrap_or_else(|| "—".into());
                                if a.approx {
                                    ui.label(f + " ≈").on_hover_text(
                                        "Long range: mean, RMS and frequency use a subset of the samples",
                                    );
                                } else {
                                    ui.label(f);
                                }
                            }
                            None => {
                                for _ in 0..6 {
                                    ui.label("—");
                                }
                            }
                        }
                        ui.end_row();
                    }
                });
        });
    }

    // ---- Duty over time ----------------------------------------------------------------
    fn ramp(&mut self, ui: &mut egui::Ui) {
        let Some(cap) = &self.cap else {
            ui.label("No capture.");
            return;
        };
        if cap.channels.is_empty() {
            ui.label("No logic channels in this capture.");
            return;
        }
        self.ramp_ch = self.ramp_ch.min(cap.channels.len() - 1);
        let name_of = |i: usize| {
            self.channels
                .iter()
                .find(|c| c.kind == Kind::Logic(i))
                .map_or_else(|| format!("D{i}"), |c| c.name.clone())
        };
        let mut ramp_ch = self.ramp_ch;
        ui.horizontal(|ui| {
            ui.label("Channel");
            egui::ComboBox::from_id_salt("ramp_ch")
                .selected_text(name_of(ramp_ch))
                .height(400.0)
                .show_ui(ui, |ui| {
                    for i in 0..cap.channels.len() {
                        ui.selectable_value(&mut ramp_ch, i, name_of(i));
                    }
                });
            ui.label("Window");
            egui::ComboBox::from_id_salt("ramp_w")
                .selected_text(format!("{} ms", self.ramp_window_ms))
                .show_ui(ui, |ui| {
                    for &w in RAMP_WINDOWS_MS {
                        ui.selectable_value(&mut self.ramp_window_ms, w, format!("{w} ms"));
                    }
                });
            ui.label(
                RichText::new(
                    "Average duty per time window: shows ramps and modulation of a PWM signal.",
                )
                .weak(),
            );
        });
        self.ramp_ch = ramp_ch;
        // Live: refresh ~5 times per second. Long captures: wider windows so the
        // plot never has more than ~4000 points.
        let tick = cap.len / (cap.rate as u64 / 5).max(1);
        let key = (
            self.generation,
            self.ramp_ch,
            (self.ramp_window_ms * 1000.0) as u64,
            tick,
        );
        if self.ramp_cache.as_ref().map(|c| c.0) != Some(key) {
            let window = (self.ramp_window_ms / 1000.0).max(cap.duration_s() / 4000.0);
            let s = duty_series(&cap.channels[self.ramp_ch], cap.rate, cap.len, window);
            self.ramp_cache = Some((key, s));
        }
        let pts = self.ramp_cache.as_ref().unwrap().1.clone();
        let color = COLORS[self.ramp_ch % COLORS.len()];
        Plot::new("ramp_plot")
            .x_axis_label("time (s)")
            .y_axis_label("duty (%)")
            .include_y(0.0)
            .include_y(100.0)
            .show(ui, |p| {
                p.line(Line::new("duty", pts).color(color).width(2.0));
            });
    }

    fn cursor_bar(&self, ui: &mut egui::Ui) {
        let Some(cap) = &self.cap else { return };
        ui.horizontal(|ui| {
            let t = |s: f64| fmt_time(s / cap.rate);
            if let Some(h) = self.cursors.hover {
                ui.label(RichText::new(format!("↔ {}", t(h))).monospace().weak());
                // Levels under the mouse.
                let s = h.max(0.0) as u64;
                if s < cap.len {
                    let lv: String = self
                        .channels
                        .iter()
                        .filter(|c| c.visible)
                        .map(|c| match c.kind {
                            Kind::Logic(i) => {
                                format!("{}={} ", c.id, cap.channels[i].level_at(s) as u8)
                            }
                            Kind::Analog(i) => {
                                let a = &cap.analog[i];
                                a.value_at(s).map_or(String::new(), |v| {
                                    format!("{}={} ", c.id, fmt_value(v as f64, &a.unit))
                                })
                            }
                        })
                        .collect();
                    ui.label(RichText::new(lv).monospace().weak());
                }
            }
            ui.separator();
            if let Some(a) = self.cursors.a {
                ui.label(
                    RichText::new(format!("A {}", t(a)))
                        .monospace()
                        .color(Color32::from_rgb(0xFF, 0xD1, 0x66)),
                );
            }
            if let Some(b) = self.cursors.b {
                ui.label(
                    RichText::new(format!("B {}", t(b)))
                        .monospace()
                        .color(Color32::from_rgb(0x66, 0xE0, 0xFF)),
                );
            }
            if let (Some(a), Some(b)) = (self.cursors.a, self.cursors.b) {
                let dt = (b - a).abs() / cap.rate;
                ui.label(
                    RichText::new(format!("Δ {}", fmt_time(dt)))
                        .monospace()
                        .strong(),
                );
                if dt > 0.0 {
                    ui.label(RichText::new(format!("1/Δ {}", fmt_freq(1.0 / dt))).monospace());
                }
            }
            if self.cursors.a.is_none() && self.cursors.b.is_none() {
                ui.label(RichText::new("click = cursor A, right-click = cursor B").weak());
            }
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_job();
        self.poll_live();
        let ctx = ui.ctx().clone();
        self.poll_devices(&ctx);

        // Keyboard.
        let typing = ui.ctx().text_edit_focused();
        let (fit, esc, zin, zout) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::F) && !typing,
                i.key_pressed(egui::Key::Escape),
                !typing && (i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals)),
                !typing && i.key_pressed(egui::Key::Minus),
            )
        });
        if fit {
            self.fit_pending = true;
        }
        if esc {
            self.cursors.a = None;
            self.cursors.b = None;
        }
        if let Some(cap) = &self.cap {
            let w = self.view.width / 2.0;
            if zin {
                self.view.zoom_at(0.5, w, cap.len);
            }
            if zout {
                self.view.zoom_at(2.0, w, cap.len);
            }
        }

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(2.0);
        });
        egui::Panel::left("channels")
            .resizable(true)
            .default_size(250.0)
            .show(ui, |ui| {
                self.channel_panel(ui);
            });
        egui::Panel::bottom("bottom")
            .resizable(true)
            .default_size(260.0)
            .show(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.selectable_value(
                        &mut self.tab,
                        Tab::Measures,
                        RichText::new("Measurements").strong(),
                    );
                    ui.selectable_value(
                        &mut self.tab,
                        Tab::Ramp,
                        RichText::new("Duty over time").strong(),
                    );
                });
                ui.separator();
                match self.tab {
                    Tab::Measures => self.measures(ui),
                    Tab::Ramp => self.ramp(ui),
                }
            });
        // Automated test: set the view, wait a few frames, save a screenshot and exit.
        if let Some(path) = self.test.screenshot.clone() {
            self.test.frames += 1;
            if let Some(secs) = self.test.live_secs {
                if self.test.frames == 2 {
                    let ctx = ui.ctx().clone();
                    self.start_live(&ctx);
                }
                if self.error {
                    eprintln!("error: {}", self.status);
                    std::process::exit(1);
                }
                let recorded = self.cap.as_ref().map_or(0.0, |c| c.duration_s());
                if recorded >= secs {
                    self.test.frames_with_data += 1;
                }
                self.test.frames = if self.test.frames_with_data > 0 {
                    self.test.frames_with_data.max(3)
                } else {
                    3.min(self.test.frames)
                };
            }
            if self.test.capture {
                if self.test.frames == 2 {
                    let ctx = ui.ctx().clone();
                    self.start_capture(&ctx);
                }
                if self.error {
                    eprintln!("error: {}", self.status);
                    std::process::exit(1);
                }
                // Only count frames for the screenshot once the capture has arrived.
                if self.cap.is_some() {
                    self.test.frames_with_data += 1;
                }
                self.test.frames = if self.test.frames_with_data > 0 {
                    self.test.frames_with_data.max(3)
                } else {
                    3.min(self.test.frames)
                };
            }
            if let (Some((a, b)), Some(cap)) = (self.test.view_ms, &self.cap)
                && self.test.frames == 3
            {
                self.view.start = a / 1000.0 * cap.rate;
                self.view.spp = (b - a) / 1000.0 * cap.rate / self.view.width as f64;
                self.fit_pending = false;
            }
            if self.test.frames == 8 {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Screenshot(
                        egui::ScreenshotCallback::new(move |img| {
                            let file = std::fs::File::create(&path).expect("screenshot");
                            let mut enc = png::Encoder::new(
                                std::io::BufWriter::new(file),
                                img.size[0] as u32,
                                img.size[1] as u32,
                            );
                            enc.set_color(png::ColorType::Rgba);
                            enc.set_depth(png::BitDepth::Eight);
                            let bytes: Vec<u8> =
                                img.pixels.iter().flat_map(|c| c.to_array()).collect();
                            enc.write_header()
                                .unwrap()
                                .write_image_data(&bytes)
                                .unwrap();
                            std::process::exit(0);
                        }),
                    ));
            }
            ui.ctx().request_repaint();
        }

        egui::CentralPanel::default().show(ui, |ui| {
            self.cursor_bar(ui);
            let Some(cap) = &self.cap else {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("No capture").size(18.0).weak())
                });
                return;
            };
            let rows: Vec<Row> = self
                .channels
                .iter()
                .filter(|c| {
                    c.visible
                        && match c.kind {
                            Kind::Logic(i) => i < cap.channels.len(),
                            Kind::Analog(i) => i < cap.analog.len(),
                        }
                })
                .map(|c| Row {
                    kind: c.kind,
                    name: &c.name,
                    tag: &c.id,
                    color: c.color(),
                })
                .collect();
            if self.fit_pending {
                self.view.width = (ui.available_width() - wave::LABEL_W).max(1.0);
                self.view.fit(cap.len);
                self.fit_pending = false;
            }
            let live = self.live.is_some();
            if live && self.follow {
                // Newest data at the right edge (or from 0 until the window is full).
                let span = self.view.width as f64 * self.view.spp;
                self.view.start = (cap.len as f64 - span).max(0.0);
            }
            let panned = egui::ScrollArea::vertical()
                .show(ui, |ui| {
                    wave::show(ui, cap, &mut self.view, &rows, &mut self.cursors)
                })
                .inner;
            if live && panned {
                self.follow = false;
            }
        });
    }
}
