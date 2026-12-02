//! Probescope: a logic analyzer and oscilloscope front-end, built for cheap Cypress
//! FX2 based logic analyzers and working with any sigrok device
//! (8-channel, 24 MHz Saleae clones). Acquisition goes through sigrok-cli
//! (fx2lafw driver); analysis and rendering are our own.

mod analysis;
mod app;
mod capture;
mod wave;

/// `--measure <spec> <rate> <seconds>`: captures from a device without opening a
/// window and prints the measurements of every channel (scripts, automated checks).
fn measure(args: &[String]) -> ! {
    let (spec, rate, secs) = (
        args[0].clone(),
        args.get(1)
            .and_then(|r| r.parse().ok())
            .unwrap_or(4_000_000u64),
        args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1.0f64),
    );
    let dev = capture::query(&spec).unwrap_or_else(|e| {
        eprintln!("error: {e}");
        std::process::exit(1)
    });
    let job = capture::start(
        capture::CaptureRequest {
            device: dev,
            rate,
            samples: (rate as f64 * secs) as u64,
            trigger: None,
        },
        || {},
    );
    let cap = loop {
        if let Some(r) = job.poll() {
            break r.unwrap_or_else(|e| {
                eprintln!("error: {e}");
                std::process::exit(1)
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    println!("{} samples at {} Hz", cap.len, cap.rate);
    for (i, ch) in cap.channels.iter().enumerate() {
        let st = analysis::stats(ch, cap.rate, 0, cap.len);
        println!(
            "{:>4}  edges {:>8}  freq {:>12}  duty {:6.2} %",
            cap.names[i],
            st.edges,
            st.freq.map_or("-".into(), |f| format!("{f:.1} Hz")),
            st.duty * 100.0
        );
    }
    for a in &cap.analog {
        if let Some(st) = analysis::analog_stats(a, cap.rate, 0, cap.len) {
            println!(
                "{:>4}  min {:.3}  max {:.3}  mean {:.3}  rms {:.3}  freq {}",
                a.name,
                st.min,
                st.max,
                st.mean,
                st.rms,
                st.freq.map_or("-".into(), |f| format!("{f:.1} Hz"))
            );
        }
    }
    std::process::exit(0)
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--measure")
        && i + 1 < args.len()
    {
        measure(&args[i + 1..]);
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Probescope")
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([900.0, 600.0])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
                    .expect("icon"),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "Probescope",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
