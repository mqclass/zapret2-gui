#[cfg(target_os = "macos")]
mod engine_api;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub fn run_macos_gui() {
    macos::gui::run();
}

#[cfg(target_os = "macos")]
pub async fn run_macos_service() -> Result<(), Box<dyn std::error::Error>> {
    macos::service::run().await
}
