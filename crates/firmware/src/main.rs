//! Ambylight firmware entry point (ESP32-C6 SuperMini).
//!
//! Skeleton: initialises the esp-idf runtime and the logger, then idles.
//! The real control loop (USB protocol v2, strips, display, buttons, NVS)
//! lands module by module in the following commits.

// Staged module: wired into the control loop by the app commit below.
#[allow(dead_code)]
mod strip;

// Staged module: wired into the control loop by the app commit below.
#[allow(dead_code)]
mod display;

// Staged module: wired into the control loop by the app commit below.
#[allow(dead_code)]
mod store;

// Staged module: wired into the control loop by the app commit below.
#[allow(dead_code)]
mod buttons;

// Staged module: wired into the control loop by the app commit below.
#[allow(dead_code)]
mod link;

fn main() {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    log::info!("ambylight firmware skeleton ready");
    loop {
        esp_idf_svc::hal::delay::FreeRtos::delay_ms(1000);
    }
}
