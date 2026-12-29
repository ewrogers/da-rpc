#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, test))]
mod api;
#[cfg(any(windows, test))]
mod settings;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod worker;

#[cfg(windows)]
fn main() {
    if let Err(error) = ui::run() {
        nwg::error_message("daRPC could not start", &error.to_string());
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The daRPC tray application requires Windows.");
}
