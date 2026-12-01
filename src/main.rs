//! FX2 Logic: a logic analyzer front-end for cheap Cypress FX2 based devices
//! (8-channel, 24 MHz Saleae clones). Acquisition goes through sigrok-cli
//! (fx2lafw driver); analysis and rendering are our own.

mod analysis;
mod app;
mod capture;
mod wave;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FX2 Logic")
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([900.0, 600.0])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
                    .expect("icon"),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "FX2 Logic",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
