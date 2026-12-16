//! Pure-Rust ingest-time compaction and normalization for tool outputs.
//!
//! Shaping noisy command/search output *before* it enters the LLM message history
//! saves tokens universally with zero KV/prefix-cache invalidation penalty.

/// Maximum length of a single `grep_search` output line before truncation.
pub const MAX_GREP_LINE_CHARS: usize = 300;

/// Strips ANSI escape sequences (CSI/OSC), collapses `\r`-overwritten progress lines,
/// and collapses runs of more than 2 consecutive blank lines.
pub fn strip_ansi_and_progress(text: &str) -> String {
    let cleaned = strip_ansi_escapes(text);
    let normalized = cleaned.replace("\r\n", "\n");

    let mut out_lines: Vec<&str> = Vec::new();
    let mut consecutive_blanks = 0usize;

    for raw_line in normalized.split('\n') {
        let line = if raw_line.contains('\r') {
            raw_line
                .rsplit('\r')
                .find(|seg| !seg.trim().is_empty())
                .unwrap_or("")
        } else {
            raw_line
        };

        if line.trim().is_empty() {
            consecutive_blanks += 1;
            if consecutive_blanks <= 2 {
                out_lines.push("");
            }
        } else {
            consecutive_blanks = 0;
            out_lines.push(line);
        }
    }

    out_lines.join("\n")
}

fn strip_ansi_escapes(text: &str) -> String {
    if !text.contains('\x1b') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == 0x1b {
            if i + 1 < bytes.len() && bytes[i + 1] == b'[' {
                // CSI sequence: ESC [ ... final byte in 0x40..=0x7E
                i += 2;
                while i < bytes.len() {
                    let b = bytes[i];
                    i += 1;
                    if (0x40..=0x7e).contains(&b) {
                        break;
                    }
                }
                continue;
            } else if i + 1 < bytes.len() && bytes[i + 1] == b']' {
                // OSC sequence: ESC ] ... BEL or ST (ESC \)
                i += 2;
                while i < bytes.len() {
                    if bytes[i] == 0x07 {
                        i += 1;
                        break;
                    }
                    if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            // Standalone ESC + next byte
            i += 2.min(bytes.len() - i);
            continue;
        }

        // Advance one UTF-8 char safely.
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_build_progress_line(trimmed: &str) -> bool {
    trimmed.starts_with("Compiling ")
        || trimmed.starts_with("Checking ")
        || trimmed.starts_with("Downloading ")
        || trimmed.starts_with("Downloaded ")
        || trimmed.starts_with("Updating ")
        || trimmed.starts_with("Locking ")
        || trimmed.starts_with("Fresh ")
        || trimmed.starts_with("Blocking waiting for file lock")
}

fn is_passing_test_line(trimmed: &str) -> bool {
    (trimmed.starts_with("test ") && trimmed.ends_with(" ... ok"))
        || trimmed.starts_with("PASS ")
        || trimmed.starts_with("✓ ")
        || trimmed.starts_with("ok   ")
}

/// Shapes a command output stream (`stdout` or `stderr`) for LLM consumption.
///
/// - Always strips ANSI escapes, `\r` progress overwrites, and excessive blank lines.
/// - When `compact_verification_noise` is `true` (`run_tests` / `run_linter`):
///   - Collapses runs of build progress chatter (`Compiling ...`, `Fresh ...`, etc.).
///   - When `passed` is `true`, also collapses long runs of individual passing test lines
///     while keeping summary lines and warnings intact.
pub fn compact_command_stream(
    text: &str,
    passed: bool,
    compact_verification_noise: bool,
) -> String {
    let cleaned = strip_ansi_and_progress(text);
    if !compact_verification_noise {
        return cleaned;
    }

    let lines: Vec<&str> = cleaned.lines().collect();
    let progress_count = lines
        .iter()
        .filter(|l| is_build_progress_line(l.trim()))
        .count();
    let passing_count = if passed {
        lines
            .iter()
            .filter(|l| is_passing_test_line(l.trim()))
            .count()
    } else {
        0
    };

    let collapse_progress = progress_count >= 3;
    let collapse_passing = passed && passing_count >= 6;

    if !collapse_progress && !collapse_passing {
        return cleaned;
    }

    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut omitted_progress = 0usize;
    let mut omitted_passing = 0usize;

    let flush_omitted = |out: &mut Vec<String>, prog: &mut usize, pass: &mut usize| {
        if *prog > 0 {
            out.push(format!("[... {} build progress lines omitted ...]", *prog));
            *prog = 0;
        }
        if *pass > 0 {
            out.push(format!("[... {} passing test lines omitted ...]", *pass));
            *pass = 0;
        }
    };

    for line in lines {
        let trimmed = line.trim();
        if collapse_progress && is_build_progress_line(trimmed) {
            if omitted_passing > 0 {
                flush_omitted(&mut out, &mut omitted_progress, &mut omitted_passing);
            }
            omitted_progress += 1;
            continue;
        }
        if collapse_passing && is_passing_test_line(trimmed) {
            if omitted_progress > 0 {
                flush_omitted(&mut out, &mut omitted_progress, &mut omitted_passing);
            }
            omitted_passing += 1;
            continue;
        }
        flush_omitted(&mut out, &mut omitted_progress, &mut omitted_passing);
        out.push(line.to_string());
    }
    flush_omitted(&mut out, &mut omitted_progress, &mut omitted_passing);

    out.join("\n")
}

/// Truncates `text` to `max_chars`, keeping `head_percent`% from the start and the
/// remainder from the end (snapped to line boundaries when practical) so both headers
/// and trailing errors/summaries survive.
pub fn truncate_head_tail(text: &str, max_chars: usize, head_percent: usize) -> String {
    let total_chars = text.chars().count();
    if total_chars <= max_chars {
        return text.to_string();
    }
    if max_chars < 160 {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push_str("\n...[truncated]...");
        return out;
    }

    let pct = head_percent.clamp(10, 90);
    let head_budget = (max_chars * pct) / 100;
    let tail_budget = max_chars.saturating_sub(head_budget);

    // Slice head up to `head_budget` chars, snapping back to a newline if not too far.
    let head_byte_end = text
        .char_indices()
        .nth(head_budget)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    let raw_head = &text[..head_byte_end];
    let head = match raw_head.rfind('\n') {
        Some(nl) if nl >= head_byte_end / 2 => &raw_head[..nl],
        _ => raw_head,
    };

    // Slice tail of `tail_budget` chars, snapping forward to a newline if not too far.
    let tail_start_char = total_chars.saturating_sub(tail_budget);
    let tail_byte_start = text
        .char_indices()
        .nth(tail_start_char)
        .map(|(i, _)| i)
        .unwrap_or(0);
    let raw_tail = &text[tail_byte_start..];
    let tail = match raw_tail.find('\n') {
        Some(nl) if nl <= raw_tail.len() / 3 => &raw_tail[nl + 1..],
        _ => raw_tail,
    };

    let kept_chars = head.chars().count() + tail.chars().count();
    let omitted = total_chars.saturating_sub(kept_chars);
    format!(
        "{}\n...[truncated {} chars in middle to fit output budget]...\n{}",
        head.trim_end_matches('\n'),
        omitted,
        tail.trim_start_matches('\n')
    )
}

/// Caps a single grep match line so minified JS/JSON/lockfile lines cannot blow the tool budget.
pub fn cap_grep_line(line: &str, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        return line.to_string();
    }
    let prefix: String = line.chars().take(max_chars).collect();
    format!("{prefix}... [line truncated]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_and_carriage_return_progress() {
        let raw = "\x1b[32mCompiling\x1b[0m foo\r\nDownloading 10%\rDownloading 50%\rDownloading 100%\n\n\n\nDone\n";
        let cleaned = strip_ansi_and_progress(raw);
        assert_eq!(cleaned, "Compiling foo\nDownloading 100%\n\n\nDone\n");
    }

    #[test]
    fn compacts_passing_verification_noise_but_keeps_summary() {
        let raw = [
            "   Compiling a v0.1.0",
            "   Compiling b v0.1.0",
            "   Compiling c v0.1.0",
            "   Compiling d v0.1.0",
            "test t1 ... ok",
            "test t2 ... ok",
            "test t3 ... ok",
            "test t4 ... ok",
            "test t5 ... ok",
            "test t6 ... ok",
            "test t7 ... ok",
            "test result: ok. 7 passed; 0 failed",
        ]
        .join("\n");

        let compacted = compact_command_stream(&raw, true, true);
        assert!(compacted.contains("4 build progress lines omitted"));
        assert!(compacted.contains("7 passing test lines omitted"));
        assert!(compacted.contains("test result: ok. 7 passed; 0 failed"));
        assert!(!compacted.contains("test t3 ... ok"));
    }

    #[test]
    fn failing_verification_strips_progress_but_keeps_errors() {
        let raw = [
            "   Compiling a v0.1.0",
            "   Compiling b v0.1.0",
            "   Compiling c v0.1.0",
            "error[E0308]: mismatched types",
            "  --> src/lib.rs:42:5",
            "test failing_case ... FAILED",
        ]
        .join("\n");

        let compacted = compact_command_stream(&raw, false, true);
        assert!(compacted.contains("3 build progress lines omitted"));
        assert!(compacted.contains("error[E0308]: mismatched types"));
        assert!(compacted.contains("test failing_case ... FAILED"));
    }

    #[test]
    fn truncate_head_tail_preserves_start_and_end_errors() {
        let mut lines = vec!["HEADER: running suite".to_string()];
        for i in 0..200 {
            lines.push(format!("middle log line {i:03} with filler text"));
        }
        lines.push("FINAL ERROR: assertion failed at line 99".to_string());
        let text = lines.join("\n");

        let truncated = truncate_head_tail(&text, 500, 20);
        assert!(truncated.starts_with("HEADER: running suite"));
        assert!(truncated.contains("truncated"));
        assert!(truncated.ends_with("FINAL ERROR: assertion failed at line 99"));
    }

    #[test]
    fn cap_grep_line_truncates_minified_lines() {
        let long_line = format!("bundle.js:1:{}", "a".repeat(600));
        let capped = cap_grep_line(&long_line, MAX_GREP_LINE_CHARS);
        assert!(capped.ends_with("... [line truncated]"));
        assert!(capped.chars().count() < 340);
    }
}
