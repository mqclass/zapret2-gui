mod engine;
pub(crate) mod gui;
mod pf;
mod protocol;
mod settings;

pub(crate) mod service;
mod strategy;

const HELPER_LABEL: &str = "com.zapret2gui.helper";
const RUNTIME_DIR: &str = "/private/var/run/zapret2gui";
const SOCKET_PATH: &str = "/private/var/run/zapret2gui/control.sock";
const TPWS_PATH: &str = "/Library/PrivilegedHelperTools/com.zapret2gui/tpws";
