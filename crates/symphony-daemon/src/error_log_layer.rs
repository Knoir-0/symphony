use std::fmt;

use symphony_core::error_log::{record_error_log, ErrorLogLevel};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

/// Tracing subscriber layer that captures `ERROR` events (all targets) and `WARN` events
/// (Symphony crates) into the process-wide `symphony_core::error_log` buffer.
#[derive(Debug, Default, Clone, Copy)]
pub struct ErrorLogTracingLayer;

struct FieldCollector {
    message: Option<String>,
    log_target: Option<String>,
    fields: Vec<String>,
    is_log_bridge: bool,
}

impl FieldCollector {
    fn new(is_log_bridge: bool) -> Self {
        Self {
            message: None,
            log_target: None,
            fields: Vec::new(),
            is_log_bridge,
        }
    }

    fn record_pair(&mut self, name: &str, value: String) {
        if name == "message" {
            self.message = Some(value);
        } else if self.is_log_bridge && name == "log.target" {
            self.log_target = Some(value.trim_matches('"').to_string());
        } else if self.is_log_bridge && matches!(name, "log.module_path" | "log.file" | "log.line")
        {
            // Skip tracing-log bridge metadata once log.target is promoted to source.
        } else {
            self.fields.push(format!("{name}={value}"));
        }
    }
}

/// Returns `true` for known benign third-party log spam that should not pollute the Error Log.
fn is_suppressed_noisy_event(effective_target: &str, message: &str) -> bool {
    if effective_target == "mdns_sd" || effective_target.starts_with("mdns_sd::") {
        // `mdns-sd` emits `log::error!` for every unroutable/virtual interface (`utun*`,
        // `awdl0`, `llw0`, `lo0`, IPv6 link-local) when multicast send/bind fails with
        // `No route to host` or similar OS errors, as well as benign `EINTR` (`os error 4`)
        // wakeups on `select`/`epoll_wait` when Android ART GC signals fire. Symphony logs its
        // own mDNS startup/register warnings in `symphony_mesh::discovery`.
        let lower = message.to_ascii_lowercase();
        if message.starts_with("Failed to send to ")
            || message.starts_with("bind a socket to ")
            || message.contains("No route to host")
            || message.contains("Skipped.")
            || (lower.starts_with("failed to select from sockets:")
                && (lower.contains("interrupted system call") || lower.contains("os error 4")))
        {
            return true;
        }
    }
    false
}

impl Visit for FieldCollector {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_pair(field.name(), value.to_string());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.record_pair(field.name(), format!("{value:?}"));
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.record_pair(field.name(), value.to_string());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.record_pair(field.name(), value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.record_pair(field.name(), value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.record_pair(field.name(), value.to_string());
    }
}

impl<S: Subscriber> Layer<S> for ErrorLogTracingLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let target = meta.target();
        let is_log_bridge = target == "log";
        let level = match *meta.level() {
            Level::ERROR => ErrorLogLevel::Error,
            Level::WARN if is_log_bridge || target.starts_with("symphony") => ErrorLogLevel::Warn,
            _ => return,
        };

        let mut collector = FieldCollector::new(is_log_bridge);
        event.record(&mut collector);

        let effective_target = if is_log_bridge {
            collector.log_target.as_deref().unwrap_or(target)
        } else {
            target
        };

        if level == ErrorLogLevel::Warn && !effective_target.starts_with("symphony") {
            return;
        }

        let (message, details) = match collector.message {
            Some(msg) => {
                let extra = if collector.fields.is_empty() {
                    None
                } else {
                    Some(collector.fields.join("\n"))
                };
                (msg, extra)
            }
            None => {
                let combined = collector.fields.join(", ");
                (combined, None)
            }
        };

        if is_suppressed_noisy_event(effective_target, &message) {
            return;
        }

        record_error_log(level, effective_target, message, details);
    }
}

/// Initializes `tracing_subscriber` with stderr `fmt` output (respecting `RUST_LOG`) plus
/// [`ErrorLogTracingLayer`] so runtime warnings and errors are captured for the Error Log view.
/// Safe to call multiple times; subsequent calls are ignored.
pub fn init_tracing_with_error_log(default_filter: &str) {
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter));
    let _ = tracing_subscriber::registry()
        .with(env_filter)
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .with(ErrorLogTracingLayer)
        .try_init();
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing::Dispatch;
    use tracing_subscriber::Registry;

    #[test]
    fn tracing_layer_captures_symphony_warn_and_error() {
        let subscriber = Registry::default().with(ErrorLogTracingLayer);
        let dispatch = Dispatch::new(subscriber);
        let unique_tag = format!("test-capture-{}", uuid::Uuid::new_v4());
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::warn!(error = "simulated timeout", tag = %unique_tag, "mesh sync delayed");
        });

        let entries = symphony_core::error_log::list_error_logs();
        let found = entries.iter().find(|e| {
            e.message == "mesh sync delayed"
                && e.details
                    .as_deref()
                    .is_some_and(|d| d.contains(&unique_tag))
        });
        assert!(found.is_some(), "expected warn event in global error log");
        let entry = found.unwrap();
        assert_eq!(entry.level, ErrorLogLevel::Warn);
        assert!(entry.source.starts_with("symphony_daemon"));

        let err_tag = format!("test-error-{}", uuid::Uuid::new_v4());
        tracing::dispatcher::with_default(&dispatch, || {
            tracing::error!(model_id = "gemma4", "llama-server exited: {err_tag}");
        });
        let entries = symphony_core::error_log::list_error_logs();
        let err_entry = entries
            .iter()
            .find(|e| e.message == format!("llama-server exited: {err_tag}"));
        assert!(
            err_entry.is_some(),
            "expected formatted error event in global error log"
        );
        let err_entry = err_entry.unwrap();
        assert_eq!(err_entry.level, ErrorLogLevel::Error);
        assert!(err_entry
            .details
            .as_deref()
            .is_some_and(|d| d.contains("model_id=gemma4")));
    }

    #[test]
    fn tracing_layer_resolves_log_target_and_suppresses_mdns_multicast_noise() {
        let subscriber = Registry::default().with(ErrorLogTracingLayer);
        let dispatch = Dispatch::new(subscriber);
        let mdns_tag = format!("mdns-noise-{}", uuid::Uuid::new_v4());
        let mdns_eintr_tag = format!("mdns-eintr-{}", uuid::Uuid::new_v4());
        let real_tag = format!("real-log-err-{}", uuid::Uuid::new_v4());

        tracing::dispatcher::with_default(&dispatch, || {
            tracing::event!(
                target: "log",
                Level::ERROR,
                {
                    "log.target" = "mdns_sd::service_daemon",
                    "log.file" = "/registry/mdns-sd/src/service_daemon.rs",
                    "log.line" = 2581u64
                },
                "Failed to send to [ff02::fb%18]:5353 via Interface utun0: No route to host ({mdns_tag})"
            );
            tracing::event!(
                target: "log",
                Level::ERROR,
                {
                    "log.target" = "mdns_sd::service_daemon",
                    "log.file" = "/registry/mdns-sd/src/service_daemon.rs",
                    "log.line" = 612u64
                },
                "Failed to select from sockets: Interrupted system call (os error 4) ({mdns_eintr_tag})"
            );
            tracing::event!(
                target: "log",
                Level::ERROR,
                {
                    "log.target" = "some_other_crate::net",
                    "log.file" = "/registry/some_other_crate/src/net.rs",
                    "log.line" = 42u64
                },
                "unexpected failure: {real_tag}"
            );
        });

        let entries = symphony_core::error_log::list_error_logs();
        assert!(
            !entries.iter().any(|e| e.message.contains(&mdns_tag)),
            "expected mdns_sd multicast send noise to be suppressed"
        );
        assert!(
            !entries.iter().any(|e| e.message.contains(&mdns_eintr_tag)),
            "expected mdns_sd EINTR select noise to be suppressed"
        );
        let real = entries
            .iter()
            .find(|e| e.message == format!("unexpected failure: {real_tag}"))
            .expect("expected non-noisy log-bridged error to be captured");
        assert_eq!(real.source, "some_other_crate::net");
        assert!(
            real.details.is_none(),
            "expected log.* bridge metadata to be stripped from details, got: {:?}",
            real.details
        );
    }
}
