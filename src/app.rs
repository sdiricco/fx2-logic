//! Main window.

use crate::analysis::{CHANNELS, Capture, Stats, duty_series, stats};
use crate::capture::{self, CaptureJob, CaptureRequest, Edge, LiveJob, LiveMsg, RATES};
use crate::wave::{self, COLORS, Cursors, Row, View, fmt_freq, fmt_time};
use egui::{Color32, RichText};
use egui_plot::{Line, Plot};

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
    name: String,
    visible: bool,
}

/// Generation, channel and window of the cached duty-over-time series.
type RampKey = (u64, usize, u64, u64);

pub struct App {
    cap: Option<Capture>,
    /// Bumped on every new capture: invalidates the caches.
    generation: u64,
    channels: Vec<ChannelCfg>,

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
    stats_cache: Option<((u64, u64, u64), Vec<Stats>)>,
    ramp_ch: usize,
    ramp_window_ms: f64,
    ramp_cache: Option<(RampKey, Vec<[f64; 2]>)>,

    /// Command-line test mode (see `TestArgs`).
    test: TestArgs,
}

/// Arguments to exercise the UI without a logic analyzer:
/// `--demo`, `--capture`, `--trigger none|D<n>r|D<n>f`, `--view <start_ms>,<end_ms>`,
/// `--tab ramp`, `--screenshot <file.png>`.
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
            channels: (0..CHANNELS)
                .map(|i| ChannelCfg {
                    name: format!("D{i}"),
                    visible: true,
                })
                .collect(),
            rate: 4_000_000,
            duration: 3.0,
            trigger: None,
            job: None,
            mode: Mode::Single,
            live: None,
            follow: true,
            status: "Ready. Connect the logic analyzer and press Capture, or try the Demo.".into(),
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
        if args.iter().any(|a| a == "--demo") {
            app.set_capture(capture::demo(4e6, 3.0), "Demo");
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
    }

    fn start_capture(&mut self, ctx: &egui::Context) {
        let req = CaptureRequest {
            rate: self.rate,
            samples: (self.rate as f64 * self.duration) as u64,
            trigger: self.trigger,
        };
        let ctx = ctx.clone();
        self.job = Some(capture::start(req, move || ctx.request_repaint()));
        self.status = match self.trigger {
            Some((ch, e)) => format!(
                "Waiting for trigger on D{ch} ({} edge)…",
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
        self.live = Some(capture::start_live(self.rate, move || {
            ctx.request_repaint()
        }));
        self.follow = true;
        self.status = "Live: starting…".into();
        self.error = false;
    }

    fn poll_live(&mut self) {
        let Some(job) = &mut self.live else { return };
        let mut ended = None;
        for msg in job.poll() {
            match msg {
                LiveMsg::Data { first, len, edges } => {
                    if let Some(first) = first {
                        self.cap = Some(Capture::live(job.rate as f64, first));
                        self.generation += 1;
                        self.cursors = Cursors::default();
                        // Start with a 1 s window that follows the newest data.
                        self.view.spp = job.rate as f64 / self.view.width.max(1.0) as f64;
                        self.fit_pending = false;
                    }
                    if let Some(cap) = &mut self.cap {
                        cap.append(len, edges);
                    }
                }
                LiveMsg::End(err) => ended = Some(err),
            }
        }
        if let Some(cap) = &self.cap {
            let secs = job.started.elapsed().as_secs_f64();
            let mb = cap.edge_count() as f64 * 16.0 / 1e6;
            self.status = format!(
                "Live: {} recorded · {} edges · {:.0} MB",
                fmt_time(cap.duration_s()),
                cap.edge_count(),
                mb
            );
            // The device streams at the real sample rate: much less data than expected
            // means the USB link cannot keep up and the recording has gaps.
            let expected = (secs - 0.5).max(0.0) * job.rate as f64;
            if expected > 2.0 * job.rate as f64 && (cap.len as f64) < 0.85 * expected {
                self.status += " · ⚠ USB too slow for this sample rate: lower it";
            }
            if cap.edge_count() > LIVE_MAX_EDGES && !job.stopping {
                job.stop();
                self.status += " · stopped: memory limit reached";
            }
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
    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let busy = self.job.is_some() || self.live.is_some();
            ui.add_enabled_ui(!busy, |ui| {
                ui.selectable_value(&mut self.mode, Mode::Single, "Single")
                    .on_hover_text("Capture a fixed duration, optionally on a trigger");
                ui.selectable_value(&mut self.mode, Mode::Live, "Live")
                    .on_hover_text("Record continuously until Stop");
                ui.separator();
                ui.label("Sample rate");
                egui::ComboBox::from_id_salt("rate")
                    .selected_text(fmt_freq(self.rate as f64))
                    .show_ui(ui, |ui| {
                        for &r in RATES {
                            ui.selectable_value(&mut self.rate, r, fmt_freq(r as f64));
                        }
                    });
                if self.mode == Mode::Live {
                    return;
                }
                ui.label("Duration");
                egui::ComboBox::from_id_salt("dur")
                    .selected_text(fmt_time(self.duration))
                    .show_ui(ui, |ui| {
                        for &d in DURATIONS {
                            ui.selectable_value(&mut self.duration, d, fmt_time(d));
                        }
                    });
                ui.label("Trigger");
                let trig_txt = |t: Option<(usize, Edge)>, names: &[ChannelCfg]| match t {
                    None => "None".to_string(),
                    Some((ch, e)) => format!(
                        "{} {}",
                        names[ch].name,
                        if e == Edge::Rising { "↑" } else { "↓" }
                    ),
                };
                egui::ComboBox::from_id_salt("trig")
                    .selected_text(trig_txt(self.trigger, &self.channels))
                    .width(190.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.trigger, None, "None");
                        for ch in 0..CHANNELS {
                            for e in [Edge::Rising, Edge::Falling] {
                                let t = Some((ch, e));
                                ui.selectable_value(
                                    &mut self.trigger,
                                    t,
                                    trig_txt(t, &self.channels),
                                );
                            }
                        }
                    });
            });

            let samples = self.rate as f64 * self.duration;
            if self.mode == Mode::Live && self.rate > 8_000_000 {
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
                .on_hover_text("Example signals: ramping PWM, clock, bursts, pulses")
                .clicked()
            {
                self.set_capture(capture::demo(4e6, 3.0), "Demo");
            }
            if ui.add_enabled(!busy, egui::Button::new("Open…")).clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Capture", &["fx2l"])
                    .pick_file()
            {
                match capture::load(&path) {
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
                        .add_filter("Capture", &["fx2l"])
                        .set_file_name("capture.fx2l")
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
                        self.channels[ch].name
                    ))
                    .color(Color32::from_rgb(0xF2, 0xC9, 0x4C)),
                );
        }
    }

    // ---- Channels --------------------------------------------------------------------
    fn channel_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Channels");
        ui.add_space(4.0);
        for (i, cfg) in self.channels.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.checkbox(&mut cfg.visible, "");
                ui.label(RichText::new(format!("D{i}")).monospace().color(COLORS[i]));
                ui.add(egui::TextEdit::singleline(&mut cfg.name).desired_width(f32::INFINITY));
            });
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new("On the device D0 = CH1, D1 = CH2, … Always connect GND too.")
                .small()
                .weak(),
        );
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
            self.stats_cache = Some((key, st));
        }
        let st = &self.stats_cache.as_ref().unwrap().1;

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
                    for (i, s) in st.iter().enumerate() {
                        if !self.channels[i].visible {
                            continue;
                        }
                        ui.label(RichText::new(&self.channels[i].name).color(COLORS[i]));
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
        });
    }

    // ---- Duty over time ----------------------------------------------------------------
    fn ramp(&mut self, ui: &mut egui::Ui) {
        let Some(cap) = &self.cap else {
            ui.label("No capture.");
            return;
        };
        ui.horizontal(|ui| {
            ui.label("Channel");
            egui::ComboBox::from_id_salt("ramp_ch")
                .selected_text(self.channels[self.ramp_ch].name.clone())
                .show_ui(ui, |ui| {
                    for i in 0..CHANNELS {
                        ui.selectable_value(&mut self.ramp_ch, i, self.channels[i].name.clone());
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
        let color = COLORS[self.ramp_ch];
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
                    let lv: String = (0..CHANNELS)
                        .filter(|&i| self.channels[i].visible)
                        .map(|i| format!("D{i}={} ", cap.channels[i].level_at(s) as u8))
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
            let rows: Vec<Row> = (0..CHANNELS)
                .filter(|&i| self.channels[i].visible)
                .map(|i| Row {
                    ch: i,
                    name: &self.channels[i].name,
                    color: COLORS[i],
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
