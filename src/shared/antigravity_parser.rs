use super::metadata;
use super::models::{ConversationEntry, MessageType, RecordKind};
use super::source::Source;
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use strip_ansi_escapes::strip_str;

/// Shared completeness rule for Antigravity indexing and session reads.
/// Preserves the last good index during interrupted/truncated writes (such as
/// temporarily empty files or truncated prefixes) while allowing completed
/// rewrites — including changed step IDs — to replace prior records cleanly.
///
/// Limitation: because this conservative check compares indexable record counts,
/// a completed rewrite with fewer indexable messages than previously indexed
/// stays pending/stale until it reaches at least `previous_count` messages.
pub fn is_complete_antigravity_update(incoming_count: usize, previous_count: usize) -> bool {
    previous_count == 0 || incoming_count >= previous_count
}

/// Parser for plain-text Antigravity JSONL transcripts (`transcript_full.jsonl`
/// or fallback `transcript.jsonl`).
///
/// Only non-empty `content` from `USER_INPUT` and `PLANNER_RESPONSE` records is
/// indexed. Thinking traces, tool calls, tool results, and other record types
/// are skipped.
pub struct AntigravityParser;

impl Default for AntigravityParser {
    fn default() -> Self {
        Self::new()
    }
}

impl AntigravityParser {
    pub fn new() -> Self {
        Self
    }

    /// Extract the `<session-id>` directory name from a transcript path of the
    /// form `<brain>/<session-id>/.system_generated/logs/<file>.jsonl`.
    pub fn session_id_from_path(path: &Path) -> Result<String> {
        let logs_dir = path
            .parent()
            .filter(|dir| {
                dir.file_name()
                    .and_then(|n| n.to_str())
                    == Some("logs")
            });
        let sys_dir = logs_dir
            .and_then(Path::parent)
            .filter(|dir| {
                dir.file_name()
                    .and_then(|n| n.to_str())
                    == Some(".system_generated")
            });
        let session_id = sys_dir
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty() && *name != "." && *name != "..");

        session_id
            .map(str::to_string)
            .with_context(|| {
                format!(
                    "Cannot determine Antigravity session ID from transcript path: {}",
                    path.display()
                )
            })
    }

    pub fn parse_file(&self, path: &Path) -> Result<Vec<ConversationEntry>> {
        let session_id = Self::session_id_from_path(path)?;
        let raw = std::fs::read_to_string(path)?;
        let lines: Vec<&str> = raw
            .lines()
            .collect();
        let mut entries_by_step: BTreeMap<usize, ConversationEntry> = BTreeMap::new();

        for (line_index, line) in lines
            .iter()
            .enumerate()
        {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let value: Value = match serde_json::from_str(trimmed) {
                Ok(value) => value,
                Err(error) => bail!(
                    "invalid JSON at {}:{}: {}",
                    path.display(),
                    line_index + 1,
                    error
                ),
            };
            if !value.is_object() {
                bail!(
                    "expected JSON object at {}:{}",
                    path.display(),
                    line_index + 1
                );
            }

            let message_type = match value
                .get("type")
                .and_then(Value::as_str)
            {
                Some("USER_INPUT") => MessageType::User,
                Some("PLANNER_RESPONSE") => MessageType::Assistant,
                _ => continue,
            };

            let Some(raw_content) = value
                .get("content")
                .and_then(Value::as_str)
            else {
                continue;
            };
            let content = strip_str(raw_content)
                .trim()
                .to_string();
            if content.is_empty() {
                continue;
            }

            let step_index = value
                .get("step_index")
                .and_then(Value::as_u64)
                .and_then(|idx| usize::try_from(idx).ok())
                .with_context(|| {
                    format!(
                        "record without a valid step_index at {}:{}",
                        path.display(),
                        line_index + 1
                    )
                })?;

            let timestamp = value
                .get("created_at")
                .and_then(Value::as_str)
                .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
                .map(|ts| ts.with_timezone(&Utc))
                .with_context(|| {
                    format!(
                        "record without a valid created_at timestamp at {}:{}",
                        path.display(),
                        line_index + 1
                    )
                })?;

            let model = value
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_string);

            let (technologies, tools_mentioned, code_languages, has_code, has_error) =
                metadata::extract_all_metadata(&content);

            let entry = ConversationEntry {
                source: Source::Antigravity,
                uuid: format!("step-{step_index}"),
                parent_uuid: None,
                session_id: session_id.clone(),
                source_artifact: path.to_path_buf(),
                project_path: String::new(),
                timestamp,
                message_type,
                record_kind: RecordKind::Conversation,
                content,
                model,
                cwd: None,
                sequence_num: step_index,
                is_sidechain: false,
                agent_id: None,
                technologies,
                has_code,
                code_languages,
                has_error,
                tools_mentioned,
            };

            entries_by_step.insert(step_index, entry);
        }

        Ok(entries_by_step
            .into_values()
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn transcript_path(root: &Path, session_id: &str, filename: &str) -> std::path::PathBuf {
        let dir = root
            .join("antigravity-cli")
            .join("brain")
            .join(session_id)
            .join(".system_generated")
            .join("logs");
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(filename)
    }

    #[test]
    fn parses_user_and_planner_content_and_skips_thinking_tools_and_other_types() {
        let temp = TempDir::new().unwrap();
        let path = transcript_path(temp.path(), "ag-session-001", "transcript_full.jsonl");

        let lines = [
            r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-31T21:00:00Z","content":"How do I configure WireGuard on Debian?"}"#,
            r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-31T21:00:05Z","model":"gemini-4-neon-high","content":"Checking your current interfaces.","thinking":"SECRET_THINKING_TRACE","tool_calls":[{"name":"run_command","args":{"CommandLine":"ip addr SECRET_TOOL_ARG"}}]}"#,
            r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","exit_code":0,"created_at":"2026-12-31T21:00:06Z","content":"SECRET_TOOL_RESULT_OUTPUT"}"#,
            r#"{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-31T21:00:07Z","thinking":"ONLY_THINKING_NO_CONTENT","tool_calls":[{"name":"read_file","args":{"Path":"/etc/wireguard/wg0.conf"}}]}"#,
            r#"{"step_index":4,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-31T21:00:08Z","content":"   \n\t  "}"#,
            r#"{"step_index":5,"source":"MODEL","type":"TOOL_RESULT","status":"DONE","created_at":"2026-12-31T21:00:09Z","content":"ANOTHER_TOOL_RESULT"}"#,
            r#"{"step_index":6,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-31T21:00:10Z","model":"gemini-4-neon-high","content":"Install wireguard-tools and enable wg-quick@wg0."}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();

        let entries = AntigravityParser::new()
            .parse_file(&path)
            .unwrap();
        assert_eq!(entries.len(), 3);

        assert_eq!(entries[0].source, Source::Antigravity);
        assert_eq!(entries[0].session_id, "ag-session-001");
        assert_eq!(entries[0].uuid, "step-0");
        assert_eq!(entries[0].sequence_num, 0);
        assert_eq!(entries[0].message_type, MessageType::User);
        assert_eq!(
            entries[0].content,
            "How do I configure WireGuard on Debian?"
        );
        assert_eq!(
            entries[0]
                .timestamp
                .to_rfc3339(),
            "2026-12-31T21:00:00+00:00"
        );
        assert_eq!(entries[0].source_artifact, path);

        assert_eq!(entries[1].uuid, "step-1");
        assert_eq!(entries[1].sequence_num, 1);
        assert_eq!(entries[1].message_type, MessageType::Assistant);
        assert_eq!(
            entries[1]
                .model
                .as_deref(),
            Some("gemini-4-neon-high")
        );
        assert_eq!(entries[1].content, "Checking your current interfaces.");

        assert_eq!(entries[2].uuid, "step-6");
        assert_eq!(entries[2].sequence_num, 6);
        assert_eq!(entries[2].message_type, MessageType::Assistant);
        assert_eq!(
            entries[2].content,
            "Install wireguard-tools and enable wg-quick@wg0."
        );

        for entry in &entries {
            assert!(
                !entry
                    .content
                    .contains("SECRET_THINKING_TRACE")
            );
            assert!(
                !entry
                    .content
                    .contains("SECRET_TOOL_ARG")
            );
            assert!(
                !entry
                    .content
                    .contains("SECRET_TOOL_RESULT_OUTPUT")
            );
            assert!(
                !entry
                    .content
                    .contains("ONLY_THINKING_NO_CONTENT")
            );
            assert!(
                !entry
                    .content
                    .contains("ANOTHER_TOOL_RESULT")
            );
        }
    }

    #[test]
    fn orders_messages_by_step_index_and_deduplicates_repeated_steps() {
        let temp = TempDir::new().unwrap();
        let path = transcript_path(temp.path(), "ordered-sess", "transcript.jsonl");

        let lines = [
            r#"{"step_index":10,"type":"PLANNER_RESPONSE","created_at":"2026-12-31T21:00:10Z","content":"Later step"}"#,
            r#"{"step_index":2,"type":"USER_INPUT","created_at":"2026-12-31T21:00:02Z","content":"First draft"}"#,
            r#"{"step_index":2,"type":"USER_INPUT","created_at":"2026-12-31T21:00:03Z","content":"Updated step 2"}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();

        let entries = AntigravityParser::new()
            .parse_file(&path)
            .unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].uuid, "step-2");
        assert_eq!(entries[0].sequence_num, 2);
        assert_eq!(entries[0].content, "Updated step 2");
        assert_eq!(entries[1].uuid, "step-10");
        assert_eq!(entries[1].sequence_num, 10);
        assert_eq!(entries[1].content, "Later step");
    }

    #[test]
    fn rejects_partial_trailing_malformed_final_and_mid_file_invalid_json() {
        let temp = TempDir::new().unwrap();

        let partial_path = transcript_path(temp.path(), "partial-sess", "transcript_full.jsonl");
        std::fs::write(
            &partial_path,
            "{\"step_index\":0,\"type\":\"USER_INPUT\",\"created_at\":\"2026-12-31T21:00:00Z\",\"content\":\"Hello\"}\n{\"step_index\":1,\"type\":\"PLANNER_RESP",
        )
        .unwrap();
        let err = AntigravityParser::new()
            .parse_file(&partial_path)
            .unwrap_err();
        assert!(
            err.to_string()
                .contains(":2:")
        );

        let malformed_final =
            transcript_path(temp.path(), "malformed-final-sess", "transcript_full.jsonl");
        std::fs::write(
            &malformed_final,
            "{\"step_index\":0,\"type\":\"USER_INPUT\",\"created_at\":\"2026-12-31T21:00:00Z\",\"content\":\"Hello\"}\n{bad json}\n",
        )
        .unwrap();
        let err = AntigravityParser::new()
            .parse_file(&malformed_final)
            .unwrap_err();
        assert!(
            err.to_string()
                .contains(":2:")
        );

        let corrupt_path = transcript_path(temp.path(), "corrupt-sess", "transcript_full.jsonl");
        std::fs::write(
            &corrupt_path,
            "not json\n{\"step_index\":0,\"type\":\"USER_INPUT\",\"created_at\":\"2026-12-31T21:00:00Z\",\"content\":\"Hello\"}\n",
        )
        .unwrap();
        let err = AntigravityParser::new()
            .parse_file(&corrupt_path)
            .unwrap_err();
        assert!(
            err.to_string()
                .contains(":1:")
        );

        let non_object = transcript_path(temp.path(), "non-object-sess", "transcript_full.jsonl");
        std::fs::write(&non_object, "123\n").unwrap();
        let err = AntigravityParser::new()
            .parse_file(&non_object)
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("expected JSON object")
        );
    }

    #[test]
    fn rejects_missing_step_index_or_created_at_on_indexed_records() {
        let temp = TempDir::new().unwrap();

        let missing_step = transcript_path(temp.path(), "bad-step", "transcript.jsonl");
        std::fs::write(
            &missing_step,
            r#"{"type":"USER_INPUT","created_at":"2026-12-31T21:00:00Z","content":"Hello"}"#,
        )
        .unwrap();
        assert!(
            AntigravityParser::new()
                .parse_file(&missing_step)
                .unwrap_err()
                .to_string()
                .contains("step_index")
        );

        let missing_ts = transcript_path(temp.path(), "bad-ts", "transcript.jsonl");
        std::fs::write(
            &missing_ts,
            r#"{"step_index":0,"type":"USER_INPUT","content":"Hello"}"#,
        )
        .unwrap();
        assert!(
            AntigravityParser::new()
                .parse_file(&missing_ts)
                .unwrap_err()
                .to_string()
                .contains("created_at")
        );
    }
}
