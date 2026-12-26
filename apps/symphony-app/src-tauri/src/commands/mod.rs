use symphony_core::error_log::{record_error_log, ErrorLogLevel};

pub mod automations;
pub mod chat;
pub mod checkpoints;
pub mod fleet;
pub mod goals;
pub mod models;
pub mod providers;
pub mod skills;
pub mod system;

/// Converts a command error into a `String` for Tauri IPC while ensuring it is captured in
/// the process-wide diagnostic Error Log (skipping benign user-initiated cancellations).
pub(crate) fn log_cmd_err(source: &str, err: impl std::fmt::Display) -> String {
    let msg = err.to_string();
    if !msg.eq_ignore_ascii_case("generation cancelled") {
        record_error_log(ErrorLogLevel::Error, source, &msg, None);
    }
    msg
}
