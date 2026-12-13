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
    fields: Vec<String>,
}

impl FieldCollector {
    fn new() -> Self {
        Self {
            message: None,
            fields: Vec::new(),
        }
    }

    fn record_pair(&mut self, name: &str, value: String) {
        if name == "message" {
            self.message = Some(value);
        } else {
            self.fields.push(format!("{name}={value}"));
        }
    }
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
        let level = match *meta.level() {
            Level::ERROR => ErrorLogLevel::Error,
            Level::WARN if target.starts_with("symphony") => ErrorLogLevel::Warn,
            _ => return,
        };

        let mut collector = FieldCollector::new();
        event.record(&mut collector);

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

        record_error_log(level, target, message, details);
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
}
