use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Maximum number of error/warning log entries retained in memory and persisted on disk.
pub const MAX_ERROR_LOG_ENTRIES: usize = 500;
const COMPACT_THRESHOLD_LINES: usize = MAX_ERROR_LOG_ENTRIES * 2;
const MAX_MESSAGE_CHARS: usize = 4_096;
const MAX_DETAILS_CHARS: usize = 16_384;

/// Severity level for captured diagnostic error log entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorLogLevel {
    Error,
    Warn,
}

/// Structured error or warning entry surfaced in the Error Log view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorLogEntry {
    pub id: String,
    pub timestamp: DateTime<Utc>,
    pub level: ErrorLogLevel,
    pub source: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

struct ErrorLogState {
    entries: VecDeque<ErrorLogEntry>,
    log_path: Option<PathBuf>,
    disk_lines: usize,
}

impl ErrorLogState {
    fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(MAX_ERROR_LOG_ENTRIES),
            log_path: None,
            disk_lines: 0,
        }
    }

    fn push_bounded(&mut self, entry: ErrorLogEntry) {
        if self.entries.len() >= MAX_ERROR_LOG_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    fn compact_file_locked(&mut self) {
        let Some(ref path) = self.log_path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let Ok(mut file) = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
        else {
            return;
        };
        let mut written = 0usize;
        for entry in &self.entries {
            if let Ok(line) = serde_json::to_string(entry) {
                if writeln!(file, "{line}").is_ok() {
                    written += 1;
                }
            }
        }
        self.disk_lines = written;
    }

    fn append_file_locked(&mut self, entry: &ErrorLogEntry) {
        let Some(ref path) = self.log_path else {
            return;
        };
        if self.disk_lines >= COMPACT_THRESHOLD_LINES {
            self.compact_file_locked();
            return;
        }
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let Ok(line) = serde_json::to_string(entry) else {
            return;
        };
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            if writeln!(file, "{line}").is_ok() {
                self.disk_lines += 1;
            }
        }
    }
}

/// Thread-safe, bounded ring buffer for runtime errors and warnings with optional JSONL persistence.
pub struct ErrorLogBuffer {
    inner: Mutex<ErrorLogState>,
}

impl Default for ErrorLogBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl ErrorLogBuffer {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(ErrorLogState::new()),
        }
    }

    /// Attaches a JSONL backing file, loading any existing persisted entries and preserving
    /// entries already captured in memory prior to attachment.
    pub fn attach_file(&self, path: PathBuf) {
        let persisted = read_jsonl_entries(&path);
        let Ok(mut state) = self.inner.lock() else {
            return;
        };

        let existing_in_mem: Vec<ErrorLogEntry> = state.entries.drain(..).collect();
        let mut merged = Vec::with_capacity(persisted.len() + existing_in_mem.len());
        merged.extend(persisted);
        for item in existing_in_mem {
            if !merged.iter().any(|e| e.id == item.id) {
                merged.push(item);
            }
        }
        merged.sort_by_key(|e| e.timestamp);
        if merged.len() > MAX_ERROR_LOG_ENTRIES {
            let trim = merged.len() - MAX_ERROR_LOG_ENTRIES;
            merged.drain(..trim);
        }

        state.entries = VecDeque::from(merged);
        state.log_path = Some(path);
        state.compact_file_locked();
    }

    /// Records a new error or warning entry and returns it.
    pub fn record(
        &self,
        level: ErrorLogLevel,
        source: impl Into<String>,
        message: impl Into<String>,
        details: Option<String>,
    ) -> ErrorLogEntry {
        let source_clean = sanitize_text(source.into(), 160);
        let message_clean = sanitize_text(message.into(), MAX_MESSAGE_CHARS);
        let details_clean = details
            .map(|d| sanitize_text(d, MAX_DETAILS_CHARS))
            .filter(|d| !d.is_empty());

        let entry = ErrorLogEntry {
            id: Uuid::now_v7().to_string(),
            timestamp: Utc::now(),
            level,
            source: if source_clean.is_empty() {
                "symphony".to_string()
            } else {
                source_clean
            },
            message: if message_clean.is_empty() {
                "(no message)".to_string()
            } else {
                message_clean
            },
            details: details_clean,
        };

        if let Ok(mut state) = self.inner.lock() {
            state.push_bounded(entry.clone());
            state.append_file_locked(&entry);
        }

        entry
    }

    /// Returns captured error log entries ordered newest-first.
    pub fn list(&self) -> Vec<ErrorLogEntry> {
        let Ok(state) = self.inner.lock() else {
            return Vec::new();
        };
        state.entries.iter().rev().cloned().collect()
    }

    /// Clears all captured entries in memory and truncates the backing JSONL file if attached.
    pub fn clear(&self) {
        let Ok(mut state) = self.inner.lock() else {
            return;
        };
        state.entries.clear();
        state.disk_lines = 0;
        if let Some(ref path) = state.log_path {
            let _ = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(path);
        }
    }
}

fn sanitize_text(raw: String, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let truncated: String = trimmed.chars().take(max_chars).collect();
    format!("{truncated}…")
}

fn read_jsonl_entries(path: &Path) -> Vec<ErrorLogEntry> {
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let reader = BufReader::new(file);
    let mut ring = VecDeque::with_capacity(MAX_ERROR_LOG_ENTRIES);
    for line in reader.lines().map_while(std::result::Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(entry) = serde_json::from_str::<ErrorLogEntry>(trimmed) {
            if ring.len() >= MAX_ERROR_LOG_ENTRIES {
                ring.pop_front();
            }
            ring.push_back(entry);
        }
    }
    ring.into_iter().collect()
}

static GLOBAL_ERROR_LOG: OnceLock<ErrorLogBuffer> = OnceLock::new();

/// Returns the process-wide shared error log buffer.
pub fn global_error_log() -> &'static ErrorLogBuffer {
    GLOBAL_ERROR_LOG.get_or_init(ErrorLogBuffer::new)
}

/// Attaches the process-wide error log buffer to a JSONL file (typically `logs_dir/error-log.jsonl`).
pub fn attach_global_error_log_file(path: PathBuf) {
    global_error_log().attach_file(path);
}

/// Records an entry in the process-wide error log buffer.
pub fn record_error_log(
    level: ErrorLogLevel,
    source: impl Into<String>,
    message: impl Into<String>,
    details: Option<String>,
) -> ErrorLogEntry {
    global_error_log().record(level, source, message, details)
}

/// Lists all entries in the process-wide error log buffer (newest first).
pub fn list_error_logs() -> Vec<ErrorLogEntry> {
    global_error_log().list()
}

/// Clears all entries in the process-wide error log buffer and its backing file.
pub fn clear_error_logs() {
    global_error_log().clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_records_newest_first_and_persists_across_reopen() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log_path = dir.path().join("error-log.jsonl");

        let buf = ErrorLogBuffer::new();
        buf.record(ErrorLogLevel::Warn, "startup", "pre-attach warning", None);
        buf.attach_file(log_path.clone());
        buf.record(
            ErrorLogLevel::Error,
            "symphony_mesh::transport",
            "TLS handshake failed",
            Some("peer=192.168.1.9:51740".to_string()),
        );

        let listed = buf.list();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].level, ErrorLogLevel::Error);
        assert_eq!(listed[0].message, "TLS handshake failed");
        assert_eq!(listed[1].message, "pre-attach warning");

        // Re-open in a fresh buffer and confirm persistence.
        let reloaded = ErrorLogBuffer::new();
        reloaded.attach_file(log_path.clone());
        let reloaded_list = reloaded.list();
        assert_eq!(reloaded_list.len(), 2);
        assert_eq!(reloaded_list[0].message, "TLS handshake failed");
        assert_eq!(reloaded_list[1].message, "pre-attach warning");

        reloaded.clear();
        assert!(reloaded.list().is_empty());

        let after_clear = ErrorLogBuffer::new();
        after_clear.attach_file(log_path);
        assert!(after_clear.list().is_empty());
    }

    #[test]
    fn buffer_enforces_max_capacity() {
        let buf = ErrorLogBuffer::new();
        for idx in 0..(MAX_ERROR_LOG_ENTRIES + 25) {
            buf.record(ErrorLogLevel::Error, "test", format!("err #{idx}"), None);
        }
        let listed = buf.list();
        assert_eq!(listed.len(), MAX_ERROR_LOG_ENTRIES);
        assert_eq!(
            listed[0].message,
            format!("err #{}", MAX_ERROR_LOG_ENTRIES + 24)
        );
        assert_eq!(listed[MAX_ERROR_LOG_ENTRIES - 1].message, "err #25");
    }
}
