#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(target_os = "macos"))]
include!("desktop.rs");

#[cfg(target_os = "macos")]
fn main() {
    zapret2_supervisor::run_macos_gui();
}
