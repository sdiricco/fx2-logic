//! Build helper (not part of the app): makes the corners of the rendered icon
//! transparent. `qlmanage` renders SVGs on white, so the rounded square
//! (x/y 100..924, radius 185, see assets/icon.svg) is cut out here with an
//! anti-aliased edge.
//!
//!     cargo run --example icon_mask -- in.png out.png

use std::fs::File;
use std::io::BufWriter;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (src, dst) = (&args[1], &args[2]);
    let mut dec = png::Decoder::new(std::io::BufReader::new(File::open(src).unwrap()));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    let (w, h) = (info.width as usize, info.height as usize);
    let ch = info.color_type.samples();
    let s = w as f64 / 1024.0;
    let (lo, hi, r) = (100.0 * s, 924.0 * s, 185.0 * s);
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
            // Signed distance to the rounded rectangle (negative inside).
            let cx = px.clamp(lo + r, hi - r);
            let cy = py.clamp(lo + r, hi - r);
            let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r;
            let a = (0.5 - d).clamp(0.0, 1.0);
            let i = (y * w + x) * ch;
            let o = (y * w + x) * 4;
            out[o..o + 3].copy_from_slice(&buf[i..i + 3]);
            out[o + 3] = (a * 255.0).round() as u8;
        }
    }
    let mut enc = png::Encoder::new(
        BufWriter::new(File::create(dst).unwrap()),
        w as u32,
        h as u32,
    );
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&out).unwrap();
}
