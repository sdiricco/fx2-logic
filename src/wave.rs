//! Waveform view.
//!
//! Drawing cost does not depend on the capture length:
//! - with few edges in view (fewer than 2 per pixel) every edge is drawn exactly;
//! - otherwise each pixel column asks "how many edges and how much high time do I
//!   have?" through the channel indexes, and neighbouring identical columns are
//!   merged into one segment or block.
//!
//! Either way it is at most a few thousand shapes per channel.
//!
//! Analog channels are drawn the same way: one min/max segment per pixel column
//! from the channel's min/max pyramid, or the samples themselves when zoomed in.

use crate::analysis::{AnalogChannel, BLOCK, Capture, Column};
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Vec2};

pub const LABEL_W: f32 = 170.0;
pub const RULER_H: f32 = 26.0;
pub const ROW_H: f32 = 44.0;
pub const ANALOG_H: f32 = 110.0;

pub const COLORS: [Color32; 8] = [
    Color32::from_rgb(0xF2, 0xC9, 0x4C),
    Color32::from_rgb(0x56, 0xCC, 0xF2),
    Color32::from_rgb(0x6F, 0xCF, 0x97),
    Color32::from_rgb(0xEB, 0x57, 0x57),
    Color32::from_rgb(0xBB, 0x6B, 0xD9),
    Color32::from_rgb(0xF2, 0x99, 0x4A),
    Color32::from_rgb(0x4F, 0x9D, 0xEB),
    Color32::from_rgb(0xA0, 0xA0, 0xA0),
];
/// Analog channel colours.
pub const ACOLORS: [Color32; 4] = [
    Color32::from_rgb(0xFF, 0x8A, 0x65),
    Color32::from_rgb(0x4D, 0xD0, 0xE1),
    Color32::from_rgb(0xD4, 0xE1, 0x57),
    Color32::from_rgb(0xF4, 0x8F, 0xB1),
];
const CURSOR_A: Color32 = Color32::from_rgb(0xFF, 0xD1, 0x66);
const CURSOR_B: Color32 = Color32::from_rgb(0x66, 0xE0, 0xFF);

/// Visible window: sample at the left edge and samples per pixel.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub start: f64,
    pub spp: f64,
    /// Width of the signal area at the last draw (px).
    pub width: f32,
}

impl Default for View {
    fn default() -> Self {
        View {
            start: 0.0,
            spp: 1.0,
            width: 800.0,
        }
    }
}

impl View {
    pub fn fit(&mut self, len: u64) {
        self.start = 0.0;
        self.spp = (len as f64 / self.width.max(1.0) as f64).max(1e-3);
    }
    pub fn end(&self) -> f64 {
        self.start + self.width as f64 * self.spp
    }
    /// Zooms keeping the sample under `x` (px from the left edge) fixed.
    pub fn zoom_at(&mut self, factor: f64, x: f32, len: u64) {
        let s = self.start + x as f64 * self.spp;
        let max_spp = (len as f64 / self.width.max(1.0) as f64) * 1.5;
        self.spp = (self.spp * factor).clamp(1.0 / 64.0, max_spp.max(1.0 / 64.0));
        self.start = s - x as f64 * self.spp;
        self.clamp(len);
    }
    pub fn pan(&mut self, dx_px: f32, len: u64) {
        self.start -= dx_px as f64 * self.spp;
        self.clamp(len);
    }
    fn clamp(&mut self, len: u64) {
        let vis = self.width as f64 * self.spp;
        let margin = vis * 0.25;
        self.start = self
            .start
            .clamp(-margin, (len as f64 - vis + margin).max(-margin));
    }
    /// Visible range in whole samples, clamped to the capture.
    pub fn sample_range(&self, len: u64) -> (u64, u64) {
        let a = self.start.max(0.0).floor() as u64;
        let b = (self.end().ceil().max(0.0) as u64).min(len);
        (a.min(len), b)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Index into `Capture::channels`.
    Logic(usize),
    /// Index into `Capture::analog`.
    Analog(usize),
}

impl Kind {
    pub fn height(self) -> f32 {
        match self {
            Kind::Logic(_) => ROW_H,
            Kind::Analog(_) => ANALOG_H,
        }
    }
}

/// A row to display: channel, user name, device name, colour.
pub struct Row<'a> {
    pub kind: Kind,
    pub name: &'a str,
    pub tag: &'a str,
    pub color: Color32,
}

#[derive(Default, Clone, Copy)]
pub struct Cursors {
    pub a: Option<f64>,
    pub b: Option<f64>,
    pub hover: Option<f64>,
}

/// A "round" step (1, 2, 5 x 10^k) close to `raw`.
pub fn nice_step(raw: f64) -> f64 {
    let exp = raw.log10().floor();
    let base = 10f64.powf(exp);
    let m = raw / base;
    let n = if m <= 1.0 {
        1.0
    } else if m <= 2.0 {
        2.0
    } else if m <= 5.0 {
        5.0
    } else {
        10.0
    };
    n * base
}

/// Time with a suitable unit.
pub fn fmt_time(t: f64) -> String {
    let a = t.abs();
    if a == 0.0 {
        "0".into()
    } else if a >= 1.0 {
        trim(format!("{:.4}", t)) + " s"
    } else if a >= 1e-3 {
        trim(format!("{:.3}", t * 1e3)) + " ms"
    } else if a >= 1e-6 {
        trim(format!("{:.3}", t * 1e6)) + " µs"
    } else {
        trim(format!("{:.1}", t * 1e9)) + " ns"
    }
}

fn trim(s: String) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

/// Ruler label: unit and decimals are chosen from the step, so neighbouring
/// ticks never show the same text.
pub fn fmt_tick(t: f64, step: f64) -> String {
    if t.abs() < step * 1e-6 {
        return "0".into();
    }
    let m = t.abs().max(step);
    let (unit, name) = if m >= 1.0 {
        (1.0, "s")
    } else if m >= 1e-3 {
        (1e-3, "ms")
    } else if m >= 1e-6 {
        (1e-6, "µs")
    } else {
        (1e-9, "ns")
    };
    let decimals = (-(step / unit).log10()).ceil().clamp(0.0, 9.0) as usize;
    format!("{:.*} {}", decimals, t / unit, name)
}

/// A value with an SI prefix: 0.0123 V -> "12.3 mV".
pub fn fmt_value(v: f64, unit: &str) -> String {
    let a = v.abs();
    let (m, p) = if a == 0.0 || !a.is_finite() {
        (1.0, "")
    } else if a >= 1e6 {
        (1e-6, "M")
    } else if a >= 1e3 {
        (1e-3, "k")
    } else if a >= 1.0 {
        (1.0, "")
    } else if a >= 1e-3 {
        (1e3, "m")
    } else {
        (1e6, "µ")
    };
    // Units reported with a prefix already (mV) are shown as they are.
    if unit.len() > 1 && (unit.starts_with('m') || unit.starts_with('k')) && unit != "mol" {
        return format!("{} {unit}", trim(format!("{:.3}", v)));
    }
    format!("{} {p}{unit}", trim(format!("{:.3}", v * m)))
}

pub fn fmt_freq(f: f64) -> String {
    if f >= 1e6 {
        trim(format!("{:.3}", f / 1e6)) + " MHz"
    } else if f >= 1e3 {
        trim(format!("{:.3}", f / 1e3)) + " kHz"
    } else {
        trim(format!("{:.2}", f)) + " Hz"
    }
}

/// Draws the view and handles zoom, pan and cursors. Returns true if the user panned
/// (scrolled sideways, dragged or fitted): in live mode that stops following the end.
pub fn show(
    ui: &mut egui::Ui,
    cap: &Capture,
    view: &mut View,
    rows: &[Row],
    cur: &mut Cursors,
) -> bool {
    let avail = ui.available_size();
    let height = (RULER_H + rows.iter().map(|r| r.kind.height()).sum::<f32>()).max(avail.y);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail.x, height), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    let plot = Rect::from_min_max(Pos2::new(rect.left() + LABEL_W, rect.top()), rect.max);
    view.width = plot.width().max(1.0);
    let mut panned = false;
    let len = cap.len;

    // ---- Interaction ---------------------------------------------------------
    let pointer = resp.hover_pos().filter(|p| p.x >= plot.left());
    if let Some(p) = pointer {
        let x = p.x - plot.left();
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta()));
        // Wheel / two-finger vertical = zoom, horizontal = pan.
        if scroll.y != 0.0 {
            view.zoom_at((-scroll.y as f64 * 0.004).exp(), x, len);
        }
        if scroll.x != 0.0 {
            view.pan(scroll.x, len);
            panned = true;
        }
        if zoom != 1.0 {
            view.zoom_at(1.0 / zoom as f64, x, len);
        }
        cur.hover = Some(view.start + x as f64 * view.spp);
    } else {
        cur.hover = None;
    }
    if resp.dragged_by(egui::PointerButton::Primary) || resp.dragged_by(egui::PointerButton::Middle)
    {
        view.pan(resp.drag_delta().x, len);
        panned = true;
    }
    if let Some(p) = pointer {
        let s = view.start + (p.x - plot.left()) as f64 * view.spp;
        if resp.clicked() {
            cur.a = Some(s);
        }
        if resp.secondary_clicked() {
            cur.b = Some(s);
        }
        if resp.double_clicked() {
            view.fit(len);
            panned = true;
        }
    }

    // ---- Background, ruler, grid ---------------------------------------------
    let bg = Color32::from_rgb(0x14, 0x17, 0x1c);
    painter.rect_filled(rect, 0.0, bg);
    painter.rect_filled(
        Rect::from_min_max(rect.min, Pos2::new(plot.left(), rect.bottom())),
        0.0,
        Color32::from_rgb(0x1b, 0x1f, 0x26),
    );
    let ruler = Rect::from_min_max(
        Pos2::new(plot.left(), rect.top()),
        Pos2::new(rect.right(), rect.top() + RULER_H),
    );
    painter.rect_filled(ruler, 0.0, Color32::from_rgb(0x1b, 0x1f, 0x26));

    let x_of = |s: f64| plot.left() + ((s - view.start) / view.spp) as f32;
    let step_s = nice_step(110.0 * view.spp / cap.rate);
    let t0 = view.start / cap.rate;
    let t1 = view.end() / cap.rate;
    let grid = Color32::from_rgb(0x26, 0x2b, 0x33);
    let mut t = (t0 / step_s).floor() * step_s;
    while t <= t1 {
        let x = x_of(t * cap.rate);
        if x >= plot.left() {
            painter.vline(
                x,
                plot.top() + RULER_H * 0.55..=plot.bottom(),
                Stroke::new(1.0, grid),
            );
            painter.text(
                Pos2::new(x + 3.0, rect.top() + 4.0),
                Align2::LEFT_TOP,
                fmt_tick(t, step_s),
                FontId::monospace(11.0),
                Color32::from_gray(170),
            );
        }
        t += step_s;
    }
    // Capture boundaries.
    for s in [0.0, len as f64] {
        let x = x_of(s);
        if x >= plot.left() && x <= plot.right() {
            painter.vline(
                x,
                plot.top()..=plot.bottom(),
                Stroke::new(1.0, Color32::from_rgb(0x55, 0x30, 0x30)),
            );
        }
    }

    // ---- Signals -------------------------------------------------------------------
    let (va, vb) = view.sample_range(len);
    let mut top = rect.top() + RULER_H;
    for row in rows {
        let h = row.kind.height();
        painter.hline(
            rect.left()..=rect.right(),
            top + h,
            Stroke::new(1.0, Color32::from_rgb(0x22, 0x26, 0x2d)),
        );
        painter.text(
            Pos2::new(rect.left() + 10.0, top + h / 2.0),
            Align2::LEFT_CENTER,
            row.name,
            FontId::proportional(13.0),
            row.color,
        );
        if row.name != row.tag {
            painter.text(
                Pos2::new(plot.left() - 8.0, top + h / 2.0),
                Align2::RIGHT_CENTER,
                row.tag,
                FontId::monospace(11.0),
                Color32::from_gray(110),
            );
        }
        if vb > va {
            match row.kind {
                Kind::Logic(ch) => draw_channel(
                    &painter,
                    cap,
                    ch,
                    row.color,
                    view,
                    plot,
                    va,
                    vb,
                    top + 9.0,
                    top + h - 9.0,
                ),
                Kind::Analog(ch) => draw_analog(
                    &painter,
                    &cap.analog[ch],
                    row.color,
                    view,
                    plot,
                    va,
                    vb,
                    top,
                    h,
                ),
            }
        }
        top += h;
    }

    // ---- Cursors ---------------------------------------------------------------------
    let cursor_line = |s: f64, color: Color32, label: &str| {
        let x = x_of(s);
        if x >= plot.left() && x <= plot.right() {
            painter.vline(x, plot.top()..=plot.bottom(), Stroke::new(1.5, color));
            painter.text(
                Pos2::new(x + 3.0, plot.top() + RULER_H - 2.0),
                Align2::LEFT_BOTTOM,
                label,
                FontId::proportional(12.0),
                color,
            );
        }
    };
    if let Some(h) = cur.hover {
        let x = x_of(h);
        painter.vline(
            x,
            plot.top() + RULER_H..=plot.bottom(),
            Stroke::new(1.0, Color32::from_white_alpha(40)),
        );
    }
    if let Some(a) = cur.a {
        cursor_line(a, CURSOR_A, "A");
    }
    if let Some(b) = cur.b {
        cursor_line(b, CURSOR_B, "B");
    }
    painter.rect_stroke(
        rect,
        0.0,
        Stroke::new(1.0, Color32::from_rgb(0x2a, 0x2f, 0x38)),
        StrokeKind::Inside,
    );

    panned
}

#[allow(clippy::too_many_arguments)]
fn draw_channel(
    painter: &egui::Painter,
    cap: &Capture,
    ch: usize,
    color: Color32,
    view: &View,
    plot: Rect,
    va: u64,
    vb: u64,
    y_hi: f32,
    y_lo: f32,
) {
    let ch = &cap.channels[ch];
    let stroke = Stroke::new(1.5, color);
    let x_of = |s: f64| plot.left() + ((s - view.start) / view.spp) as f32;
    let x_start = x_of(va as f64).max(plot.left());
    let x_end = x_of(vb as f64).min(plot.right());
    let y = |lvl: bool| if lvl { y_hi } else { y_lo };
    let vis = ch.edges_in(va + 1, vb);

    if (vis.len() as f32) < view.width * 2.0 {
        // Few edges: exact drawing.
        let mut level = ch.level_at(va);
        let mut pts = Vec::with_capacity(vis.len() * 2 + 2);
        pts.push(Pos2::new(x_start, y(level)));
        for &e in vis {
            let x = x_of(e as f64);
            pts.push(Pos2::new(x, y(level)));
            level = !level;
            pts.push(Pos2::new(x, y(level)));
        }
        pts.push(Pos2::new(x_end, y(level)));
        painter.add(Shape::line(pts, stroke));
        return;
    }

    // Many edges: one pixel column at a time, identical columns merged.
    #[derive(PartialEq, Clone, Copy)]
    enum Col {
        Low,
        High,
        Busy,
    }
    // In dense blocks the fill height is the column's duty cycle, so ramps are
    // visible when zoomed out. The duty comes from prefix sums (no edge walk).
    let envelope = color.gamma_multiply(0.12);
    let fill = color.gamma_multiply(0.55);
    let span = y_lo - y_hi;
    let mut runs: Vec<(Col, f32, f32, f32)> = Vec::new();
    let px0 = (x_start - plot.left()).floor() as i64;
    let px1 = (x_end - plot.left()).ceil() as i64;
    let bound = |px: i64| (view.start + px as f64 * view.spp).clamp(va as f64, vb as f64) as u64;
    // Far zoomed out: bounds snapped to blocks, reads from the block index only.
    let use_blocks = ch.has_blocks() && view.spp >= 4.0 * BLOCK as f64;
    let (bounds, cols): (Vec<u64>, Vec<Column>) = if use_blocks {
        let blk: Vec<usize> = (px0..=px1)
            .map(|px| ((bound(px) + BLOCK / 2) / BLOCK) as usize)
            .collect();
        let cols = ch.scan_blocks(&blk);
        (
            blk.iter().map(|&b| (b as u64 * BLOCK).min(vb)).collect(),
            cols,
        )
    } else {
        let b: Vec<u64> = (px0..=px1).map(bound).collect();
        let cols = ch.scan_columns(&b);
        (b, cols)
    };
    for (i, c) in cols.into_iter().enumerate() {
        let (a, b) = (bounds[i], bounds[i + 1]);
        let col = if c.edges > 0 {
            Col::Busy
        } else if c.level {
            Col::High
        } else {
            Col::Low
        };
        let h = if col == Col::Busy && b > a {
            c.high as f32 / (b - a) as f32 * span
        } else {
            0.0
        };
        let x = plot.left() + (px0 + i as i64) as f32;
        match runs.last_mut() {
            Some(last) if last.0 == col && (col != Col::Busy || (last.3 - h).abs() < 0.5) => {
                last.2 = x + 1.0
            }
            _ => runs.push((col, x, x + 1.0, h)),
        }
    }
    let thin = Stroke::new(1.0, color.gamma_multiply(0.5));
    let mut prev: Option<Col> = None;
    for (col, x0, x1, h) in runs {
        let (x0, x1) = (x0.max(plot.left()), x1.min(plot.right()));
        match col {
            Col::Busy => {
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(x0, y_hi), Pos2::new(x1, y_lo)),
                    0.0,
                    envelope,
                );
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(x0, y_lo - h), Pos2::new(x1, y_lo)),
                    0.0,
                    fill,
                );
                painter.hline(x0..=x1, y_hi, thin);
                painter.hline(x0..=x1, y_lo, thin);
            }
            Col::High | Col::Low => {
                let yy = y(col == Col::High);
                if let Some(p) = prev
                    && p != col
                    && p != Col::Busy
                {
                    painter.vline(x0, y_hi..=y_lo, stroke);
                }
                painter.hline(x0..=x1, yy, stroke);
            }
        }
        prev = Some(col);
    }
}

/// Vertical range of an analog row: the channel's overall min/max plus a margin.
pub fn analog_range(ch: &AnalogChannel) -> (f32, f32) {
    let (lo, hi) = if ch.lo.is_finite() && ch.hi.is_finite() {
        (ch.lo, ch.hi)
    } else {
        (0.0, 1.0)
    };
    let span = (hi - lo).max(1e-6);
    if hi - lo < 1e-9 {
        return (lo - 1.0, hi + 1.0);
    }
    (lo - span * 0.08, hi + span * 0.08)
}

#[allow(clippy::too_many_arguments)]
fn draw_analog(
    painter: &egui::Painter,
    ch: &AnalogChannel,
    color: Color32,
    view: &View,
    plot: Rect,
    va: u64,
    vb: u64,
    top: f32,
    h: f32,
) {
    let vb = vb.min(ch.len());
    if vb <= va {
        return;
    }
    let (lo, hi) = analog_range(ch);
    let (y0, y1) = (top + h - 8.0, top + 8.0);
    let y = |v: f32| y0 + (v - lo) / (hi - lo) * (y1 - y0);
    // Zero line and scale labels.
    if lo < 0.0 && hi > 0.0 {
        painter.hline(
            plot.left()..=plot.right(),
            y(0.0),
            Stroke::new(1.0, Color32::from_rgb(0x2c, 0x32, 0x3b)),
        );
    }
    for (v, yy, align) in [
        (ch.hi, y1 - 6.0, Align2::RIGHT_TOP),
        (ch.lo, y0 + 6.0, Align2::RIGHT_BOTTOM),
    ] {
        if v.is_finite() {
            painter.text(
                Pos2::new(plot.left() - 8.0, yy),
                align,
                fmt_value(v as f64, &ch.unit),
                FontId::monospace(10.0),
                Color32::from_gray(120),
            );
        }
    }
    let x_of = |s: f64| plot.left() + ((s - view.start) / view.spp) as f32;
    let stroke = Stroke::new(1.3, color);
    if view.spp <= 1.5 {
        // Zoomed in: the samples themselves.
        let pts: Vec<Pos2> = (va..vb)
            .filter_map(|i| {
                let v = ch.samples[i as usize];
                v.is_finite().then(|| Pos2::new(x_of(i as f64), y(v)))
            })
            .collect();
        if view.spp < 0.2 {
            for p in &pts {
                painter.circle_filled(*p, 2.0, color);
            }
        }
        painter.add(Shape::line(pts, stroke));
        return;
    }
    // One min/max segment per pixel column, joined into a single zig-zag line.
    let x_start = x_of(va as f64).max(plot.left());
    let x_end = x_of(vb as f64).min(plot.right());
    let px0 = (x_start - plot.left()).floor() as i64;
    let px1 = (x_end - plot.left()).ceil() as i64;
    let bound = |px: i64| (view.start + px as f64 * view.spp).clamp(va as f64, vb as f64) as u64;
    let mut pts = Vec::with_capacity(((px1 - px0) * 2).max(0) as usize);
    for px in px0..px1 {
        let (a, b) = (bound(px), bound(px + 1).max(bound(px) + 1));
        if let Some((mn, mx)) = ch.min_max(a, b) {
            let x = plot.left() + px as f32 + 0.5;
            pts.push(Pos2::new(x, y(mx)));
            if mx != mn {
                pts.push(Pos2::new(x, y(mn)));
            }
        }
    }
    painter.add(Shape::line(pts, stroke));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_steps() {
        assert_eq!(nice_step(0.7), 1.0);
        assert_eq!(nice_step(1.5), 2.0);
        assert_eq!(nice_step(3.0), 5.0);
        assert!((nice_step(0.00031) - 0.0005).abs() < 1e-12);
    }

    #[test]
    fn time_format() {
        assert_eq!(fmt_time(0.0015), "1.5 ms");
        assert_eq!(fmt_time(50e-6), "50 µs");
        assert_eq!(fmt_freq(20_000.0), "20 kHz");
        assert_eq!(fmt_tick(2.40005, 5e-5), "2.40005 s");
        assert_eq!(fmt_tick(0.5, 0.5), "500 ms");
        assert_eq!(fmt_tick(0.0015, 5e-4), "1.5 ms");
        assert_eq!(fmt_value(0.0123, "V"), "12.3 mV");
        assert_eq!(fmt_value(3.0, "A"), "3 A");
        assert_eq!(fmt_value(-2500.0, "V"), "-2.5 kV");
    }

    #[test]
    fn zoom_keeps_point_under_mouse() {
        let mut v = View {
            start: 1000.0,
            spp: 10.0,
            width: 1000.0,
        };
        let s_before = v.start + 300.0 * v.spp;
        v.zoom_at(0.5, 300.0, 1_000_000);
        let s_after = v.start + 300.0 * v.spp;
        assert!((s_before - s_after).abs() < 1e-6);
        assert_eq!(v.spp, 5.0);
    }
}
