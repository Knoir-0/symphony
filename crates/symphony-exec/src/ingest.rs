//! Pure-Rust ingest-time truncation and normalization for tool outputs.
//!
//! Shaping oversized search and tool output *before* it enters the LLM message history
//! saves tokens universally with zero KV/prefix-cache invalidation penalty.

/// Maximum length of a single `grep_search` output line before truncation.
pub const MAX_GREP_LINE_CHARS: usize = 300;

/// Truncates `text` to `max_chars`, keeping `head_percent`% from the start and the
/// remainder from the end (snapped to line boundaries when practical) so both headers
/// and trailing summaries survive.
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
