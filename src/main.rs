//! FX2 Logic: analizzatore di stati logici per i logic analyzer economici con
//! chip Cypress FX2 (cloni Saleae a 8 canali, 24 MHz). L'acquisizione passa da
//! sigrok-cli (driver fx2lafw); analisi e grafica sono nostre.

mod analysis;
mod app;
mod capture;
mod wave;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FX2 Logic")
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native("FX2 Logic", options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}
