//! Finestra principale.

use crate::analysis::{duty_series, overlap_samples, stats, Capture, Stats, CHANNELS};
use crate::capture::{self, CaptureJob, CaptureRequest, Edge, RATES};
use crate::wave::{self, fmt_freq, fmt_time, Cursors, Row, View, COLORS};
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
enum Tab {
    Measures,
    Ramp,
}

#[derive(PartialEq, Clone, Copy)]
enum Preset {
    Generic,
    Sparapalle,
}

struct ChannelCfg {
    name: String,
    visible: bool,
}

pub struct App {
    cap: Option<Capture>,
    /// Cambia a ogni nuova cattura: invalida le cache.
    generation: u64,
    channels: Vec<ChannelCfg>,
    preset: Preset,

    rate: u64,
    duration: f64,
    trigger: Option<(usize, Edge)>,
    job: Option<CaptureJob>,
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
    ramp_cache: Option<((u64, usize, u64), Vec<[f64; 2]>)>,

    /// Modalita' di prova da riga di comando (vedi `TestArgs`).
    test: TestArgs,
}

/// Argomenti per provare l'interfaccia senza logic analyzer:
/// `--demo`, `--capture`, `--trigger none|D<n>r|D<n>f`, `--view <ms_inizio>,<ms_fine>`,
/// `--tab ramp`, `--screenshot <file.png>`.
#[derive(Default)]
struct TestArgs {
    view_ms: Option<(f64, f64)>,
    screenshot: Option<std::path::PathBuf>,
    frames: u32,
    /// Avvia una cattura vera all'apertura; lo screenshot arriva a cattura finita.
    capture: bool,
    frames_with_data: u32,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let mut app = App {
            cap: None,
            generation: 0,
            channels: (0..CHANNELS).map(|i| ChannelCfg { name: format!("D{i}"), visible: true }).collect(),
            preset: Preset::Sparapalle,
            rate: 4_000_000,
            duration: 3.0,
            trigger: None,
            job: None,
            status: "Pronto. Collega il logic analyzer e premi Cattura, oppure prova la Demo.".into(),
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
        app.apply_preset();
        let args: Vec<String> = std::env::args().collect();
        let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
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
        if let Some(t) = arg("--trigger") {
            app.trigger = (|| {
                let ch: usize = t.get(1..2)?.parse().ok()?;
                let e = if t.ends_with('f') { Edge::Falling } else { Edge::Rising };
                Some((ch, e))
            })();
        }
        app
    }

    fn apply_preset(&mut self) {
        let names: [(&str, bool); CHANNELS] = match self.preset {
            Preset::Generic => [("D0", true), ("D1", true), ("D2", true), ("D3", true), ("D4", true), ("D5", true), ("D6", true), ("D7", true)],
            Preset::Sparapalle => [
                ("PWM ruote · GPIO25", true),
                ("EN ruote · GPIO27", true),
                ("Alim. avanti · GPIO18", true),
                ("Alim. indietro · GPIO19", true),
                ("Oscillatore · GPIO32", true),
                ("D5", false),
                ("D6", false),
                ("D7", false),
            ],
        };
        for (cfg, (n, v)) in self.channels.iter_mut().zip(names) {
            cfg.name = n.into();
            cfg.visible = v;
        }
        if self.preset == Preset::Sparapalle {
            self.trigger = Some((1, Edge::Rising));
        }
    }

    fn set_capture(&mut self, cap: Capture, what: &str) {
        self.status = format!(
            "{what}: {} campioni a {} ({}).",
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
        let req = CaptureRequest { rate: self.rate, samples: (self.rate as f64 * self.duration) as u64, trigger: self.trigger };
        let ctx = ctx.clone();
        self.job = Some(capture::start(req, move || ctx.request_repaint()));
        self.status = match self.trigger {
            Some((ch, e)) => format!("In attesa del trigger su D{ch} ({})…", if e == Edge::Rising { "salita" } else { "discesa" }),
            None => "Cattura in corso…".into(),
        };
        self.error = false;
    }

    fn poll_job(&mut self) {
        let Some(job) = &self.job else { return };
        if let Some(res) = job.poll() {
            self.job = None;
            match res {
                Ok(cap) => self.set_capture(cap, "Cattura"),
                Err(e) => {
                    self.status = e;
                    self.error = true;
                }
            }
        }
    }

    // ---- Barra in alto ---------------------------------------------------------
    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let busy = self.job.is_some();
            ui.add_enabled_ui(!busy, |ui| {
                ui.label("Frequenza");
                egui::ComboBox::from_id_salt("rate").selected_text(fmt_freq(self.rate as f64)).show_ui(ui, |ui| {
                    for &r in RATES {
                        ui.selectable_value(&mut self.rate, r, fmt_freq(r as f64));
                    }
                });
                ui.label("Durata");
                egui::ComboBox::from_id_salt("dur").selected_text(fmt_time(self.duration)).show_ui(ui, |ui| {
                    for &d in DURATIONS {
                        ui.selectable_value(&mut self.duration, d, fmt_time(d));
                    }
                });
                ui.label("Trigger");
                let trig_txt = |t: Option<(usize, Edge)>, names: &[ChannelCfg]| match t {
                    None => "Nessuno".to_string(),
                    Some((ch, e)) => format!("{} {}", names[ch].name, if e == Edge::Rising { "↑" } else { "↓" }),
                };
                egui::ComboBox::from_id_salt("trig").selected_text(trig_txt(self.trigger, &self.channels)).width(190.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.trigger, None, "Nessuno");
                    for ch in 0..CHANNELS {
                        for e in [Edge::Rising, Edge::Falling] {
                            let t = Some((ch, e));
                            ui.selectable_value(&mut self.trigger, t, trig_txt(t, &self.channels));
                        }
                    }
                });
            });

            let samples = self.rate as f64 * self.duration;
            if samples > 250e6 {
                ui.label(RichText::new("⚠ troppi campioni").color(Color32::from_rgb(0xF2, 0x99, 0x4A)));
            }

            if let Some(job) = &self.job {
                if ui.button(RichText::new("■ Annulla").strong()).clicked() {
                    job.cancel();
                }
                ui.add(egui::ProgressBar::new(job.progress()).desired_width(140.0).show_percentage());
            } else if ui.button(RichText::new("● Cattura").strong().color(Color32::from_rgb(0x6F, 0xCF, 0x97))).clicked() {
                let ctx = ui.ctx().clone();
                self.start_capture(&ctx);
            }

            ui.separator();
            if ui.add_enabled(!busy, egui::Button::new("Demo")).on_hover_text("Avvio simulato dello sparapalle").clicked() {
                self.set_capture(capture::demo(4e6, 3.0), "Demo");
            }
            if ui.add_enabled(!busy, egui::Button::new("Apri…")).clicked() {
                if let Some(path) = rfd::FileDialog::new().add_filter("Cattura", &["fx2l"]).pick_file() {
                    match capture::load(&path) {
                        Ok(c) => self.set_capture(c, &format!("Aperto {}", path.display())),
                        Err(e) => {
                            self.status = e;
                            self.error = true;
                        }
                    }
                }
            }
            if ui.add_enabled(self.cap.is_some() && !busy, egui::Button::new("Salva…")).clicked() {
                if let (Some(cap), Some(path)) =
                    (&self.cap, rfd::FileDialog::new().add_filter("Cattura", &["fx2l"]).set_file_name("cattura.fx2l").save_file())
                {
                    match capture::save(cap, &path) {
                        Ok(()) => self.status = format!("Salvato {}", path.display()),
                        Err(e) => {
                            self.status = e.to_string();
                            self.error = true;
                        }
                    }
                }
            }
            ui.separator();
            ui.label("Nomi");
            let before = self.preset;
            egui::ComboBox::from_id_salt("preset")
                .selected_text(if self.preset == Preset::Sparapalle { "Sparapalle" } else { "Generici" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.preset, Preset::Sparapalle, "Sparapalle");
                    ui.selectable_value(&mut self.preset, Preset::Generic, "Generici");
                });
            if self.preset != before {
                self.apply_preset();
            }
            if ui.add_enabled(self.cap.is_some(), egui::Button::new("Adatta ⤢")).on_hover_text("Mostra tutta la cattura (F o doppio clic)").clicked() {
                self.fit_pending = true;
            }
        });
        let color = if self.error { Color32::from_rgb(0xEB, 0x57, 0x57) } else { Color32::from_gray(160) };
        ui.label(RichText::new(&self.status).color(color));
        // In attesa del trigger: spiega perche' potrebbe non arrivare mai.
        if let (Some(job), Some((ch, e))) = (&self.job, self.trigger) {
            if job.progress() == 0.0 {
                let dir = if e == Edge::Rising { "salga (basso → alto)" } else { "scenda (alto → basso)" };
                ui.label(
                    RichText::new(format!(
                        "⏳ La cattura parte quando {} {dir}. Se è già in quello stato (macchina già avviata) o la sonda non è collegata, non parte: premi Annulla e scegli Trigger «Nessuno».",
                        self.channels[ch].name
                    ))
                    .color(Color32::from_rgb(0xF2, 0xC9, 0x4C)),
                );
            }
        }
    }

    // ---- Canali -----------------------------------------------------------------------
    fn channel_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Canali");
        ui.add_space(4.0);
        for (i, cfg) in self.channels.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.checkbox(&mut cfg.visible, "");
                ui.label(RichText::new(format!("D{i}")).monospace().color(COLORS[i]));
                ui.add(egui::TextEdit::singleline(&mut cfg.name).desired_width(f32::INFINITY));
            });
        }
        ui.add_space(8.0);
        ui.label(RichText::new("Sul logic analyzer D0 = CH1, D1 = CH2, … Collega sempre anche GND.").small().weak());
        ui.add_space(12.0);
        ui.heading("Comandi");
        ui.label(RichText::new(
            "Rotella / due dita su e giù: zoom\nDue dita a lato o trascina: sposta\nClic: cursore A · clic destro: cursore B\nDoppio clic o F: tutta la cattura\nEsc: togli i cursori",
        ).small());
    }

    fn scope_range(&self, cap: &Capture) -> (u64, u64) {
        match self.scope {
            Scope::All => (0, cap.len),
            Scope::Visible => self.view.sample_range(cap.len),
            Scope::Cursors => match (self.cursors.a, self.cursors.b) {
                (Some(a), Some(b)) => {
                    let (a, b) = (a.min(b).max(0.0) as u64, (a.max(b).max(0.0) as u64).min(cap.len));
                    (a.min(cap.len), b)
                }
                _ => self.view.sample_range(cap.len),
            },
        }
    }

    // ---- Misure ---------------------------------------------------------------------------
    fn measures(&mut self, ui: &mut egui::Ui) {
        let Some(cap) = &self.cap else {
            ui.label("Nessuna cattura.");
            return;
        };
        let range = self.scope_range(cap);
        let key = (self.generation, range.0, range.1);
        if self.stats_cache.as_ref().map(|c| c.0) != Some(key) {
            let st = cap.channels.iter().map(|ch| stats(ch, cap.rate, range.0, range.1)).collect();
            self.stats_cache = Some((key, st));
        }
        let st = &self.stats_cache.as_ref().unwrap().1;

        ui.horizontal(|ui| {
            ui.label("Misura su:");
            ui.selectable_value(&mut self.scope, Scope::Visible, "area visibile");
            ui.selectable_value(&mut self.scope, Scope::Cursors, "tra i cursori A–B");
            ui.selectable_value(&mut self.scope, Scope::All, "tutta la cattura");
            ui.separator();
            ui.label(RichText::new(format!(
                "{} → {}  ({})",
                fmt_time(range.0 as f64 / cap.rate),
                fmt_time(range.1 as f64 / cap.rate),
                fmt_time(range.1.saturating_sub(range.0) as f64 / cap.rate)
            )).weak());
        });

        // Ponte H dell'alimentatore: avanti e indietro mai insieme.
        if self.preset == Preset::Sparapalle {
            let ov = overlap_samples(&cap.channels[2], &cap.channels[3], range.0, range.1);
            let floating = st[2].constant == Some(true) && st[3].constant == Some(true);
            if ov > 0 && floating {
                ui.label(RichText::new(
                    "⚠ Alimentatore avanti e indietro sempre alti: probabilmente le sonde CH3/CH4 non sono collegate (un ingresso scollegato si legge alto).",
                ).color(Color32::from_rgb(0xF2, 0x99, 0x4A)));
            } else if ov > 0 {
                ui.label(RichText::new(format!(
                    "⚠ Alimentatore avanti e indietro attivi insieme per {}: errore nel firmware!",
                    fmt_time(ov as f64 / cap.rate)
                )).color(Color32::from_rgb(0xEB, 0x57, 0x57)).strong());
            } else {
                ui.label(RichText::new("✔ Alimentatore: avanti e indietro mai attivi insieme").color(Color32::from_rgb(0x6F, 0xCF, 0x97)));
            }
        }

        ui.add_space(4.0);
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("stats").striped(true).spacing([18.0, 6.0]).show(ui, |ui| {
                for h in ["Canale", "Stato", "Frequenza", "Duty", "Periodo min / max", "Impulso alto", "Fronti"] {
                    ui.label(RichText::new(h).strong());
                }
                ui.end_row();
                for (i, s) in st.iter().enumerate() {
                    if !self.channels[i].visible {
                        continue;
                    }
                    ui.label(RichText::new(&self.channels[i].name).color(COLORS[i]));
                    match s.constant {
                        Some(true) => ui.label("sempre ALTO"),
                        Some(false) => ui.label("sempre BASSO"),
                        None if s.freq.is_some() => ui.label("PWM / clock"),
                        None => ui.label("impulsi"),
                    };
                    ui.label(s.freq.map(fmt_freq).unwrap_or_else(|| "—".into()));
                    ui.label(RichText::new(format!("{:.2} %", s.duty * 100.0)).monospace().strong());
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

    // ---- Rampa: duty nel tempo ---------------------------------------------------------
    fn ramp(&mut self, ui: &mut egui::Ui) {
        let Some(cap) = &self.cap else {
            ui.label("Nessuna cattura.");
            return;
        };
        ui.horizontal(|ui| {
            ui.label("Canale");
            egui::ComboBox::from_id_salt("ramp_ch").selected_text(self.channels[self.ramp_ch].name.clone()).show_ui(ui, |ui| {
                for i in 0..CHANNELS {
                    ui.selectable_value(&mut self.ramp_ch, i, self.channels[i].name.clone());
                }
            });
            ui.label("Finestra");
            egui::ComboBox::from_id_salt("ramp_w").selected_text(format!("{} ms", self.ramp_window_ms)).show_ui(ui, |ui| {
                for &w in RAMP_WINDOWS_MS {
                    ui.selectable_value(&mut self.ramp_window_ms, w, format!("{w} ms"));
                }
            });
            ui.label(RichText::new("Duty medio per ogni finestra di tempo: la rampa delle ruote deve essere una retta.").weak());
        });
        let key = (self.generation, self.ramp_ch, (self.ramp_window_ms * 1000.0) as u64);
        if self.ramp_cache.as_ref().map(|c| c.0) != Some(key) {
            let s = duty_series(&cap.channels[self.ramp_ch], cap.rate, cap.len, self.ramp_window_ms / 1000.0);
            self.ramp_cache = Some((key, s));
        }
        let pts = self.ramp_cache.as_ref().unwrap().1.clone();
        let color = COLORS[self.ramp_ch];
        Plot::new("ramp_plot")
            .x_axis_label("tempo (s)")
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
                // Livelli sotto il mouse.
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
                ui.label(RichText::new(format!("A {}", t(a))).monospace().color(Color32::from_rgb(0xFF, 0xD1, 0x66)));
            }
            if let Some(b) = self.cursors.b {
                ui.label(RichText::new(format!("B {}", t(b))).monospace().color(Color32::from_rgb(0x66, 0xE0, 0xFF)));
            }
            if let (Some(a), Some(b)) = (self.cursors.a, self.cursors.b) {
                let dt = (b - a).abs() / cap.rate;
                ui.label(RichText::new(format!("Δ {}", fmt_time(dt))).monospace().strong());
                if dt > 0.0 {
                    ui.label(RichText::new(format!("1/Δ {}", fmt_freq(1.0 / dt))).monospace());
                }
            }
            if self.cursors.a.is_none() && self.cursors.b.is_none() {
                ui.label(RichText::new("clic = cursore A, clic destro = cursore B").weak());
            }
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_job();

        // Tastiera.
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
        egui::Panel::left("channels").resizable(true).default_size(250.0).show(ui, |ui| {
            self.channel_panel(ui);
        });
        egui::Panel::bottom("bottom").resizable(true).default_size(260.0).show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Measures, RichText::new("Misure").strong());
                ui.selectable_value(&mut self.tab, Tab::Ramp, RichText::new("Rampa (duty nel tempo)").strong());
            });
            ui.separator();
            match self.tab {
                Tab::Measures => self.measures(ui),
                Tab::Ramp => self.ramp(ui),
            }
        });
        // Prova automatica: imposta la vista, aspetta qualche frame, salva lo schermo ed esce.
        if let Some(path) = self.test.screenshot.clone() {
            self.test.frames += 1;
            if self.test.capture {
                if self.test.frames == 2 {
                    let ctx = ui.ctx().clone();
                    self.start_capture(&ctx);
                }
                if self.error {
                    eprintln!("errore: {}", self.status);
                    std::process::exit(1);
                }
                // Lo screenshot conta i frame solo da quando la cattura e' arrivata.
                if self.cap.is_some() {
                    self.test.frames_with_data += 1;
                }
                self.test.frames = if self.test.frames_with_data > 0 { self.test.frames_with_data.max(3) } else { 3.min(self.test.frames) };
            }
            if let (Some((a, b)), Some(cap)) = (self.test.view_ms, &self.cap) {
                if self.test.frames == 3 {
                    self.view.start = a / 1000.0 * cap.rate;
                    self.view.spp = (b - a) / 1000.0 * cap.rate / self.view.width as f64;
                    self.fit_pending = false;
                }
            }
            if self.test.frames == 8 {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                    let file = std::fs::File::create(&path).expect("screenshot");
                    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.size[0] as u32, img.size[1] as u32);
                    enc.set_color(png::ColorType::Rgba);
                    enc.set_depth(png::BitDepth::Eight);
                    let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                    enc.write_header().unwrap().write_image_data(&bytes).unwrap();
                    std::process::exit(0);
                })));
            }
            ui.ctx().request_repaint();
        }

        egui::CentralPanel::default().show(ui, |ui| {
            self.cursor_bar(ui);
            let Some(cap) = &self.cap else {
                ui.centered_and_justified(|ui| ui.label(RichText::new("Nessuna cattura").size(18.0).weak()));
                return;
            };
            let rows: Vec<Row> = (0..CHANNELS)
                .filter(|&i| self.channels[i].visible)
                .map(|i| Row { ch: i, name: &self.channels[i].name, color: COLORS[i] })
                .collect();
            if self.fit_pending {
                self.view.width = (ui.available_width() - wave::LABEL_W).max(1.0);
                self.view.fit(cap.len);
                self.fit_pending = false;
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                wave::show(ui, cap, &mut self.view, &rows, &mut self.cursors);
            });
        });
    }
}
