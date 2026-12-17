//! Ambylight firmware entry point (ESP32-C6 SuperMini).
//!
//! Initialises the esp-idf runtime, the logger and the application, then runs
//! the control loop forever. Fatal init errors are logged and the firmware
//! halts in a delay loop — it must never panic on the board.

mod app;
mod buttons;
mod display;
mod link;
mod store;
mod strip;

use esp_idf_svc::hal::delay::FreeRtos;

fn main() {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();

    match app::App::new() {
        Ok(mut app) => {
            log::info!("ambylight firmware v0.2.0 ready");
            app.run();
        }
        Err(err) => {
            log::error!("firmware init failed: {err:?}; halting");
            loop {
                FreeRtos::delay_ms(1000);
            }
        }
    }
}
