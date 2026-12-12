use base64::Engine as _;
use symphony_core::config::SymphonyPaths;
use symphony_core::domain::{
    AttachmentKind, ChatAttachment, ChatAttachmentInput, MAX_CHAT_ATTACHMENTS_PER_TURN,
    MAX_MEDIA_ATTACHMENT_BYTES, MAX_TEXT_ATTACHMENT_BYTES,
};
use symphony_core::{Result, SymphonyError};
use uuid::Uuid;

use crate::tool_parser::{ContentPart, ImageUrlPart, InputAudioPart, MessageContent};

/// Maximum characters included per individual text/code file attachment in the LLM prompt.
pub const MAX_TEXT_ATTACHMENT_PROMPT_CHARS: usize = 24_000;
/// Maximum combined characters across all text/code attachments in a single message.
pub const MAX_TOTAL_TEXT_ATTACHMENT_PROMPT_CHARS: usize = 48_000;

/// Validates, decodes, and persists incoming chat attachments to content-addressed disk storage
/// (`<data_dir>/attachments/<sha256>`), returning lightweight [`ChatAttachment`] metadata records.
pub fn persist_chat_attachments(
    paths: &SymphonyPaths,
    inputs: &[ChatAttachmentInput],
) -> Result<Vec<ChatAttachment>> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    if inputs.len() > MAX_CHAT_ATTACHMENTS_PER_TURN {
        return Err(SymphonyError::Validation(format!(
            "at most {MAX_CHAT_ATTACHMENTS_PER_TURN} attachments are allowed per message"
        )));
    }

    let mut out = Vec::with_capacity(inputs.len());
    for input in inputs {
        let filename = sanitize_filename(&input.filename);
        let kind = input.resolved_kind();
        let mime_type = normalize_mime_type(&input.mime_type, &filename, kind);

        let (raw_bytes, text_preview) = match kind {
            AttachmentKind::Text => {
                let text = if let Some(ref s) = input.text_content {
                    s.clone()
                } else if let Some(ref b64) = input.data_base64 {
                    let bytes = decode_base64_payload(b64, &filename)?;
                    String::from_utf8(bytes).map_err(|_| {
                        SymphonyError::Validation(format!(
                            "text attachment '{filename}' is not valid UTF-8"
                        ))
                    })?
                } else {
                    return Err(SymphonyError::Validation(format!(
                        "text attachment '{filename}' is missing content"
                    )));
                };
                if text.len() > MAX_TEXT_ATTACHMENT_BYTES {
                    return Err(SymphonyError::Validation(format!(
                        "text attachment '{filename}' exceeds the {} KiB limit",
                        MAX_TEXT_ATTACHMENT_BYTES / 1024
                    )));
                }
                let preview = build_text_preview(&text, 240);
                (text.into_bytes(), Some(preview))
            }
            AttachmentKind::Image | AttachmentKind::Audio => {
                let b64 = input.data_base64.as_deref().ok_or_else(|| {
                    SymphonyError::Validation(format!(
                        "media attachment '{filename}' is missing base64 data"
                    ))
                })?;
                let bytes = decode_base64_payload(b64, &filename)?;
                if bytes.is_empty() {
                    return Err(SymphonyError::Validation(format!(
                        "media attachment '{filename}' is empty"
                    )));
                }
                if bytes.len() > MAX_MEDIA_ATTACHMENT_BYTES {
                    return Err(SymphonyError::Validation(format!(
                        "media attachment '{filename}' exceeds the {} MiB limit",
                        MAX_MEDIA_ATTACHMENT_BYTES / (1024 * 1024)
                    )));
                }
                (bytes, None)
            }
        };

        let size_bytes = raw_bytes.len() as u64;
        let sha256 = paths.write_attachment_blob(&raw_bytes)?;
        out.push(ChatAttachment {
            id: Uuid::now_v7(),
            filename,
            mime_type,
            kind,
            size_bytes,
            sha256,
            text_preview,
        });
    }

    Ok(out)
}

/// Builds a `MessageContent` for an LLM turn by combining user prose with any persisted
/// attachments. Text/code attachments are formatted into bounded fenced blocks; image/audio
/// attachments become OpenAI-compatible multimodal `ContentPart` entries when `include_media`
/// is `true`.
pub fn build_message_content_with_attachments(
    paths: &SymphonyPaths,
    text: &str,
    attachments: &[ChatAttachment],
    include_media: bool,
) -> Result<MessageContent> {
    if attachments.is_empty() {
        return Ok(MessageContent::Text(text.to_string()));
    }

    let mut text_sections: Vec<String> = Vec::new();
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        text_sections.push(trimmed.to_string());
    }

    let mut total_text_chars: usize = 0;
    let mut media_parts: Vec<ContentPart> = Vec::new();

    for att in attachments {
        match att.kind {
            AttachmentKind::Text => {
                if total_text_chars >= MAX_TOTAL_TEXT_ATTACHMENT_PROMPT_CHARS {
                    text_sections.push(format!(
                        "[Attached file: {} ({} bytes) — omitted because total text attachment budget was reached]",
                        att.filename, att.size_bytes
                    ));
                    continue;
                }
                let raw_text = match paths.read_attachment_blob(&att.sha256)? {
                    Some(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                    None => att.text_preview.clone().unwrap_or_default(),
                };
                let remaining = MAX_TOTAL_TEXT_ATTACHMENT_PROMPT_CHARS - total_text_chars;
                let max_for_file = remaining.min(MAX_TEXT_ATTACHMENT_PROMPT_CHARS);
                let (snippet, truncated) = truncate_chars(&raw_text, max_for_file);
                total_text_chars += snippet.chars().count();
                let lang_hint = code_fence_lang(&att.filename);
                let trunc_note = if truncated {
                    "\n… (truncated to fit context budget)"
                } else {
                    ""
                };
                text_sections.push(format!(
                    "[Attached file: {}]\n```{lang_hint}\n{snippet}{trunc_note}\n```",
                    att.filename
                ));
            }
            AttachmentKind::Image => {
                if !include_media {
                    text_sections.push(format!(
                        "[Attached image: {} ({})]",
                        att.filename, att.mime_type
                    ));
                    continue;
                }
                if let Some(bytes) = paths.read_attachment_blob(&att.sha256)? {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    let url = format!("data:{};base64,{b64}", att.mime_type);
                    media_parts.push(ContentPart::ImageUrl {
                        image_url: ImageUrlPart { url },
                    });
                } else {
                    text_sections.push(format!(
                        "[Attached image: {} — blob unavailable locally]",
                        att.filename
                    ));
                }
            }
            AttachmentKind::Audio => {
                if !include_media {
                    text_sections.push(format!(
                        "[Attached audio: {} ({})]",
                        att.filename, att.mime_type
                    ));
                    continue;
                }
                if let Some(bytes) = paths.read_attachment_blob(&att.sha256)? {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    let format = audio_format_for_llama(&att.mime_type, &att.filename);
                    media_parts.push(ContentPart::InputAudio {
                        input_audio: InputAudioPart { data: b64, format },
                    });
                } else {
                    text_sections.push(format!(
                        "[Attached audio: {} — blob unavailable locally]",
                        att.filename
                    ));
                }
            }
        }
    }

    let combined_text = text_sections.join("\n\n");
    if media_parts.is_empty() {
        return Ok(MessageContent::Text(combined_text));
    }

    let mut parts = Vec::with_capacity(media_parts.len() + 1);
    if !combined_text.is_empty() {
        parts.push(ContentPart::Text {
            text: combined_text,
        });
    } else {
        parts.push(ContentPart::Text {
            text: "Please inspect the attached file(s).".to_string(),
        });
    }
    parts.extend(media_parts);
    Ok(MessageContent::Parts(parts))
}

/// Returns `(needs_vision, needs_audio)` for a slice of incoming attachment inputs.
pub fn required_modalities_for_inputs(inputs: &[ChatAttachmentInput]) -> (bool, bool) {
    let mut vision = false;
    let mut audio = false;
    for inp in inputs {
        match inp.resolved_kind() {
            AttachmentKind::Image => vision = true,
            AttachmentKind::Audio => audio = true,
            AttachmentKind::Text => {}
        }
    }
    (vision, audio)
}

/// Returns `(needs_vision, needs_audio)` for persisted attachments.
pub fn required_modalities_for_attachments(attachments: &[ChatAttachment]) -> (bool, bool) {
    let mut vision = false;
    let mut audio = false;
    for att in attachments {
        match att.kind {
            AttachmentKind::Image => vision = true,
            AttachmentKind::Audio => audio = true,
            AttachmentKind::Text => {}
        }
    }
    (vision, audio)
}

fn sanitize_filename(raw: &str) -> String {
    let base = raw
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("attachment")
        .trim();
    if base.is_empty() {
        "attachment".to_string()
    } else {
        base.chars().take(128).collect()
    }
}

fn normalize_mime_type(raw: &str, filename: &str, kind: AttachmentKind) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if !trimmed.is_empty() && trimmed != "application/octet-stream" {
        return trimmed;
    }
    let lower = filename.to_ascii_lowercase();
    match kind {
        AttachmentKind::Image => {
            if lower.ends_with(".png") {
                "image/png".into()
            } else if lower.ends_with(".webp") {
                "image/webp".into()
            } else if lower.ends_with(".gif") {
                "image/gif".into()
            } else if lower.ends_with(".bmp") {
                "image/bmp".into()
            } else {
                "image/jpeg".into()
            }
        }
        AttachmentKind::Audio => {
            if lower.ends_with(".mp3") {
                "audio/mpeg".into()
            } else if lower.ends_with(".ogg") {
                "audio/ogg".into()
            } else if lower.ends_with(".flac") {
                "audio/flac".into()
            } else if lower.ends_with(".m4a") {
                "audio/mp4".into()
            } else {
                "audio/wav".into()
            }
        }
        AttachmentKind::Text => "text/plain".into(),
    }
}

fn decode_base64_payload(raw: &str, filename: &str) -> Result<Vec<u8>> {
    let stripped = raw
        .trim()
        .split_once(";base64,")
        .map(|(_, data)| data)
        .unwrap_or_else(|| raw.trim());
    base64::engine::general_purpose::STANDARD
        .decode(stripped)
        .map_err(|e| {
            SymphonyError::Validation(format!(
                "invalid base64 payload for attachment '{filename}': {e}"
            ))
        })
}

fn build_text_preview(text: &str, max_chars: usize) -> String {
    let (snippet, truncated) = truncate_chars(text.trim(), max_chars);
    if truncated {
        format!("{snippet}…")
    } else {
        snippet
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> (String, bool) {
    let mut out = String::new();
    let mut count = 0;
    for ch in text.chars() {
        if count >= max_chars {
            return (out, true);
        }
        out.push(ch);
        count += 1;
    }
    (out, false)
}

fn code_fence_lang(filename: &str) -> &'static str {
    let lower = filename.to_ascii_lowercase();
    if lower.ends_with(".rs") {
        "rust"
    } else if lower.ends_with(".ts") || lower.ends_with(".tsx") {
        "typescript"
    } else if lower.ends_with(".js") || lower.ends_with(".jsx") {
        "javascript"
    } else if lower.ends_with(".py") {
        "python"
    } else if lower.ends_with(".json") {
        "json"
    } else if lower.ends_with(".toml") {
        "toml"
    } else if lower.ends_with(".yaml") || lower.ends_with(".yml") {
        "yaml"
    } else if lower.ends_with(".md") {
        "markdown"
    } else if lower.ends_with(".html") || lower.ends_with(".htm") {
        "html"
    } else if lower.ends_with(".css") {
        "css"
    } else if lower.ends_with(".sql") {
        "sql"
    } else if lower.ends_with(".sh") || lower.ends_with(".bash") || lower.ends_with(".zsh") {
        "bash"
    } else if lower.ends_with(".csv") {
        "csv"
    } else {
        ""
    }
}

fn audio_format_for_llama(mime_type: &str, filename: &str) -> String {
    let mime = mime_type.to_ascii_lowercase();
    let lower = filename.to_ascii_lowercase();
    if mime.contains("mp3") || mime.contains("mpeg") || lower.ends_with(".mp3") {
        "mp3".into()
    } else if mime.contains("ogg") || lower.ends_with(".ogg") {
        "ogg".into()
    } else if mime.contains("flac") || lower.ends_with(".flac") {
        "flac".into()
    } else {
        "wav".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_parser::AgentChatMessage;
    use symphony_core::domain::MessageRole;
    use symphony_core::SymphonyStore;

    #[test]
    fn persists_text_and_image_attachments_and_serializes_openai_parts() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = SymphonyPaths::from_root(tmp.path());
        paths.ensure_dirs().expect("dirs");

        let png_bytes = vec![0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let png_b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);

        let inputs = vec![
            ChatAttachmentInput {
                filename: "src/main.rs".into(),
                mime_type: "text/plain".into(),
                kind: None,
                text_content: Some("fn main() { println!(\"hi\"); }".into()),
                data_base64: None,
            },
            ChatAttachmentInput {
                filename: "diagram.png".into(),
                mime_type: "image/png".into(),
                kind: None,
                text_content: None,
                data_base64: Some(png_b64.clone()),
            },
        ];

        let persisted = persist_chat_attachments(&paths, &inputs).expect("persist attachments");
        assert_eq!(persisted.len(), 2);
        assert_eq!(persisted[0].kind, AttachmentKind::Text);
        assert_eq!(persisted[0].filename, "main.rs");
        assert_eq!(persisted[1].kind, AttachmentKind::Image);
        assert_eq!(persisted[1].size_bytes, png_bytes.len() as u64);

        // Text-only mode omits image payload and produces a plain string MessageContent.
        let text_only =
            build_message_content_with_attachments(&paths, "Explain this", &persisted, false)
                .expect("text only content");
        match &text_only {
            MessageContent::Text(s) => {
                assert!(s.contains("[Attached file: main.rs]"));
                assert!(s.contains("```rust"));
                assert!(s.contains("[Attached image: diagram.png (image/png)]"));
            }
            other => panic!("expected Text, got {other:?}"),
        }

        // Multimodal mode produces OpenAI-compatible parts array with data URL.
        let multimodal =
            build_message_content_with_attachments(&paths, "Explain this", &persisted, true)
                .expect("multimodal content");
        let msg = AgentChatMessage::user_with_content(multimodal);
        let wire = serde_json::to_value(&msg).expect("serialize wire");
        let arr = wire["content"].as_array().expect("content array");
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["type"], "text");
        assert_eq!(arr[1]["type"], "image_url");
        assert_eq!(
            arr[1]["image_url"]["url"],
            format!("data:image/png;base64,{png_b64}")
        );

        // Round-trip deserialize preserves both text and content_parts.
        let roundtrip: AgentChatMessage = serde_json::from_value(wire).expect("deserialize wire");
        assert!(roundtrip.content_parts.is_some());
        assert!(roundtrip
            .content
            .unwrap_or_default()
            .contains("Explain this"));

        // SQLite persistence round-trips attachments on AgentMessage.
        let store = SymphonyStore::open_in_memory().expect("in-memory store");
        let goal = store
            .create_goal(None, "Multimodal test", "Inspect image", None)
            .expect("create goal");
        store
            .append_message_with_attachments(
                goal.id,
                None,
                MessageRole::User,
                None,
                "Explain this",
                persisted.clone(),
            )
            .expect("append msg");
        let loaded = store.list_messages_for_goal(goal.id).expect("list msgs");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].attachments.len(), 2);
        assert_eq!(loaded[0].attachments[1].sha256, persisted[1].sha256);
    }
}
