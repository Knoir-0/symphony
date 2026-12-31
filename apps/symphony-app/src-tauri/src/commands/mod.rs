use symphony_core::error_log::{record_error_log, ErrorLogLevel};

pub mod automations;
pub mod chat;
pub mod checkpoints;
pub mod fleet;
pub mod goals;
pub mod models;
pub mod notifications;
pub mod providers;
pub mod skills;
pub mod system;

/// Converts a command error into a `String` for Tauri IPC while ensuring it is captured in
/// the process-wide diagnostic Error Log (skipping benign user-initiated cancellations).
pub(crate) fn log_cmd_err(source: &str, err: impl std::fmt::Display) -> String {
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    if lower != "generation cancelled" && !lower.ends_with(": generation cancelled") {
        record_error_log(ErrorLogLevel::Error, source, &msg, None);
    }
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_error_log_for_wrapped_generation_cancelled_errors() {
        let before = symphony_core::error_log::list_error_logs().len();
        let out = log_cmd_err(
            "symphony_app::chat::test",
            symphony_core::SymphonyError::Inference("generation cancelled".into()),
        );
        assert_eq!(out, "inference error: generation cancelled");
        let after = symphony_core::error_log::list_error_logs().len();
        assert_eq!(after, before);
    }
}
