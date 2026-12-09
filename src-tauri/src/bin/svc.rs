#[cfg(not(target_os = "macos"))]
include!("../svc_legacy.rs");

#[cfg(target_os = "macos")]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    zapret2_supervisor::run_macos_service().await
}
