use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Maximum number of error/warning log entries retained in memory and persisted on disk.
pub const MAX_ERROR_LOG_ENTRIES: usize = 500;
const COMPACT_THRESHOLD_LINES: usize = MAX_ERROR_LOG_ENTRIES * 2;
const MAX_MESSAGE_CHARS: usize = 4_096;
const MAX_DETAILS_CHARS: usize = 16_384;
const DEDUP_WINDOW_MS: i64 = 2_000;
const DEDUP_SCAN_TAIL: usize = 8;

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

type FileStamp = (u64, Option<SystemTime>);

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

struct ErrorLogState {
    entries: VecDeque<ErrorLogEntry>,
    log_path: Option<PathBuf>,
    disk_lines: usize,
    last_file_stamp: Option<FileStamp>,
}

impl ErrorLogState {
    fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(MAX_ERROR_LOG_ENTRIES),
            log_path: None,
            disk_lines: 0,
            last_file_stamp: None,
        }
    }

    fn push_bounded(&mut self, entry: ErrorLogEntry) {
        if self.entries.len() >= MAX_ERROR_LOG_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    fn merge_disk_entries_locked(&mut self, disk_entries: Vec<ErrorLogEntry>) {
        let existing_in_mem: Vec<ErrorLogEntry> = self.entries.drain(..).collect();
        let mut merged = Vec::with_capacity(disk_entries.len() + existing_in_mem.len());
        merged.extend(disk_entries);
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
        self.entries = VecDeque::from(merged);
    }

    fn sync_from_disk_locked(&mut self) {
        let Some(path) = self.log_path.clone() else {
            return;
        };
        let current_stamp = file_stamp(&path);
        if current_stamp == self.last_file_stamp {
            return;
        }
        let Some((len, _)) = current_stamp else {
            return;
        };
        if len == 0
            && self
                .last_file_stamp
                .is_some_and(|(prev_len, _)| prev_len > 0)
        {
            // Another process cleared the shared log file.
            self.entries.clear();
            self.disk_lines = 0;
            self.last_file_stamp = current_stamp;
            return;
        }
        let (persisted, line_count) = read_jsonl_entries_with_count(&path);
        self.merge_disk_entries_locked(persisted);
        self.disk_lines = line_count;
        self.last_file_stamp = file_stamp(&path).or(current_stamp);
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
        self.last_file_stamp = file_stamp(path);
    }

    fn append_file_locked(&mut self, entry: &ErrorLogEntry) {
        let Some(ref path) = self.log_path else {
            return;
        };
        if self.disk_lines >= COMPACT_THRESHOLD_LINES {
            self.sync_from_disk_locked();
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
        self.last_file_stamp = file_stamp(path);
    }
}

type ChangeListener = Arc<dyn Fn() + Send + Sync>;

/// Thread-safe, bounded ring buffer for runtime errors and warnings with optional JSONL persistence.
pub struct ErrorLogBuffer {
    inner: Mutex<ErrorLogState>,
    listeners: Mutex<Vec<ChangeListener>>,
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
            listeners: Mutex::new(Vec::new()),
        }
    }

    /// Registers a listener invoked whenever entries are recorded, cleared, or loaded on attach.
    pub fn subscribe(&self, listener: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut guard) = self.listeners.lock() {
            guard.push(Arc::new(listener));
        }
    }

    fn notify_listeners(&self) {
        let snapshot: Vec<ChangeListener> =
            self.listeners.lock().map(|g| g.clone()).unwrap_or_default();
        for listener in snapshot {
            listener();
        }
    }

    /// Attaches a JSONL backing file, loading any existing persisted entries and preserving
    /// entries already captured in memory prior to attachment.
    pub fn attach_file(&self, path: PathBuf) {
        let (persisted, _) = read_jsonl_entries_with_count(&path);
        let had_persisted = !persisted.is_empty();
        {
            let Ok(mut state) = self.inner.lock() else {
                return;
            };
            state.merge_disk_entries_locked(persisted);
            state.log_path = Some(path);
            state.compact_file_locked();
        }
        if had_persisted {
            self.notify_listeners();
        }
    }

    /// Records a new error or warning entry and returns it.
    ///
    /// Identical `(level, message)` pairs emitted within a short dedup window (e.g. when both
    /// the Rust backend and UI banner log the same error) return the existing entry instead of
    /// duplicating it.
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

        let now = Utc::now();
        let normalized_message = if message_clean.is_empty() {
            "(no message)".to_string()
        } else {
            message_clean
        };

        let entry = ErrorLogEntry {
            id: Uuid::now_v7().to_string(),
            timestamp: now,
            level,
            source: if source_clean.is_empty() {
                "symphony".to_string()
            } else {
                source_clean
            },
            message: normalized_message,
            details: details_clean,
        };

        let mut recorded_new = false;
        let result_entry = if let Ok(mut state) = self.inner.lock() {
            let dedup_cutoff = now - Duration::milliseconds(DEDUP_WINDOW_MS);
            if let Some(existing) = state
                .entries
                .iter()
                .rev()
                .take(DEDUP_SCAN_TAIL)
                .find(|e| {
                    e.level == entry.level
                        && e.message == entry.message
                        && e.timestamp >= dedup_cutoff
                })
                .cloned()
            {
                existing
            } else {
                state.push_bounded(entry.clone());
                state.append_file_locked(&entry);
                recorded_new = true;
                entry
            }
        } else {
            entry
        };

        if recorded_new {
            self.notify_listeners();
        }

        result_entry
    }

    /// Returns captured error log entries ordered newest-first, syncing any updates written by
    /// sibling processes sharing the same backing JSONL file.
    pub fn list(&self) -> Vec<ErrorLogEntry> {
        let Ok(mut state) = self.inner.lock() else {
            return Vec::new();
        };
        state.sync_from_disk_locked();
        state.entries.iter().rev().cloned().collect()
    }

    /// Clears all captured entries in memory and truncates the backing JSONL file if attached.
    pub fn clear(&self) {
        {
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
                state.last_file_stamp = file_stamp(path);
            }
        }
        self.notify_listeners();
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

fn read_jsonl_entries_with_count(path: &Path) -> (Vec<ErrorLogEntry>, usize) {
    let Ok(file) = fs::File::open(path) else {
        return (Vec::new(), 0);
    };
    let reader = BufReader::new(file);
    let mut ring = VecDeque::with_capacity(MAX_ERROR_LOG_ENTRIES);
    let mut line_count = 0usize;
    for line in reader.lines().map_while(std::result::Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        line_count += 1;
        if let Ok(entry) = serde_json::from_str::<ErrorLogEntry>(trimmed) {
            if ring.len() >= MAX_ERROR_LOG_ENTRIES {
                ring.pop_front();
            }
            ring.push_back(entry);
        }
    }
    (ring.into_iter().collect(), line_count)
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

/// Registers a listener invoked whenever the process-wide error log changes.
pub fn subscribe_global_error_log(listener: impl Fn() + Send + Sync + 'static) {
    global_error_log().subscribe(listener);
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

    #[test]
    fn buffer_deduplicates_identical_burst_and_notifies_listeners() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let buf = ErrorLogBuffer::new();
        let notifications = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&notifications);
        buf.subscribe(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });

        let first = buf.record(
            ErrorLogLevel::Error,
            "symphony_inference::supervisor",
            "llama-server failed to start",
            Some("exit 1".into()),
        );
        let dup = buf.record(
            ErrorLogLevel::Error,
            "ui",
            "llama-server failed to start",
            None,
        );
        assert_eq!(first.id, dup.id);
        assert_eq!(buf.list().len(), 1);
        assert_eq!(notifications.load(Ordering::SeqCst), 1);

        // Different level or message still records and notifies.
        let warn = buf.record(
            ErrorLogLevel::Warn,
            "ui",
            "llama-server failed to start",
            None,
        );
        assert_ne!(warn.id, first.id);
        assert_eq!(buf.list().len(), 2);
        assert_eq!(notifications.load(Ordering::SeqCst), 2);

        buf.clear();
        assert_eq!(notifications.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn buffer_syncs_entries_written_by_sibling_process() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log_path = dir.path().join("error-log.jsonl");

        let app_buf = ErrorLogBuffer::new();
        app_buf.attach_file(log_path.clone());
        assert!(app_buf.list().is_empty());

        let daemon_buf = ErrorLogBuffer::new();
        daemon_buf.attach_file(log_path.clone());
        daemon_buf.record(
            ErrorLogLevel::Error,
            "symphony_daemon::scheduler",
            "automation run failed",
            None,
        );

        let synced = app_buf.list();
        assert_eq!(synced.len(), 1);
        assert_eq!(synced[0].message, "automation run failed");

        // Clearing from the sibling process should also clear on next list().
        daemon_buf.clear();
        assert!(app_buf.list().is_empty());
    }
}
