use agent_recall::shared::{
    CacheManager, ConversationEntry, MessageType, RecordKind, SearchEngine, SearchIndexer,
    SearchQuery, Source, discover_antigravity_jsonl_files_in, is_antigravity_transcript_path,
    read_conversation, source_for_jsonl_path,
};
use chrono::Utc;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn fixtures_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/antigravity")
}

fn write_transcript(
    root: &Path,
    client_dir: &str,
    session_id: &str,
    filename: &str,
    lines: &[&str],
) -> PathBuf {
    let logs_dir = root
        .join(client_dir)
        .join("brain")
        .join(session_id)
        .join(".system_generated")
        .join("logs");
    std::fs::create_dir_all(&logs_dir).unwrap();
    let path = logs_dir.join(filename);
    std::fs::write(&path, lines.join("\n")).unwrap();
    path
}

#[test]
fn discovers_cli_and_ide_transcripts_with_full_preference_and_fallback() {
    let root = fixtures_root();
    let brain_dirs = vec![
        root.join("antigravity-cli")
            .join("brain"),
        root.join("antigravity-ide")
            .join("brain"),
        root.join("nonexistent-client")
            .join("brain"),
    ];

    let discovered = discover_antigravity_jsonl_files_in(&brain_dirs).unwrap();
    assert_eq!(discovered.len(), 2);

    let cli_full = root
        .join("antigravity-cli")
        .join("brain")
        .join("ag-cli-full-0001")
        .join(".system_generated")
        .join("logs")
        .join("transcript_full.jsonl");
    let ide_fallback = root
        .join("antigravity-ide")
        .join("brain")
        .join("ag-ide-fallback-0002")
        .join(".system_generated")
        .join("logs")
        .join("transcript.jsonl");

    assert!(discovered.contains(&cli_full));
    assert!(discovered.contains(&ide_fallback));
    assert!(
        discovered
            .iter()
            .all(|path| is_antigravity_transcript_path(path))
    );
    assert!(
        discovered
            .iter()
            .all(|path| source_for_jsonl_path(path) == Some(Source::Antigravity))
    );

    // Chunks and non-transcript files under logs/ must not be owned by Antigravity.
    let chunk = root
        .join("antigravity-cli")
        .join("brain")
        .join("ag-cli-full-0001")
        .join(".system_generated")
        .join("logs")
        .join("chunks")
        .join("0001.jsonl");
    assert!(!is_antigravity_transcript_path(&chunk));
    assert_eq!(source_for_jsonl_path(&chunk), None);
}

#[test]
fn deduplicates_same_session_id_across_cli_and_ide_roots() {
    let temp = TempDir::new().unwrap();
    let _cli_compact = write_transcript(
        temp.path(),
        "antigravity-cli",
        "shared-remote-session",
        "transcript.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"Compact copy"}"#,
        ],
    );
    let ide_full = write_transcript(
        temp.path(),
        "antigravity-ide",
        "shared-remote-session",
        "transcript_full.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"Full copy"}"#,
        ],
    );
    // Also place a stray file directly in brain/ and a session dir with no logs/
    std::fs::write(
        temp.path()
            .join("antigravity-cli")
            .join("brain")
            .join("README.txt"),
        "ignore me",
    )
    .unwrap();
    std::fs::create_dir_all(
        temp.path()
            .join("antigravity-cli")
            .join("brain")
            .join("empty-session-dir"),
    )
    .unwrap();

    let discovered = discover_antigravity_jsonl_files_in(&[
        temp.path()
            .join("antigravity-cli")
            .join("brain"),
        temp.path()
            .join("antigravity-ide")
            .join("brain"),
    ])
    .unwrap();
    assert_eq!(discovered, vec![ide_full]);
}

#[test]
fn incremental_indexing_repeat_indexing_and_fallback_to_full_upgrade() {
    let temp = TempDir::new().unwrap();
    let cache_dir = temp
        .path()
        .join("cache");
    let root = temp
        .path()
        .join("gemini");

    let cli_full = write_transcript(
        &root,
        "antigravity-cli",
        "sess-cli-001",
        "transcript_full.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"Check Cloudflare tunnel health on brix."}"#,
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:05Z","model":"gemini-4-neon-high","content":"Checking cloudflared systemd unit.","thinking":"HIDDEN_THINKING_TEXT","tool_calls":[{"name":"run_command","args":{"CommandLine":"HIDDEN_TOOL_CALL"}}]}"#,
            r#"{"step_index":2,"type":"GENERIC","created_at":"2026-12-30T10:00:06Z","content":"HIDDEN_TOOL_OUTPUT"}"#,
            r#"{"step_index":10,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:10Z","model":"gemini-4-neon-high","content":"The brix tunnel is healthy and serving four routes."}"#,
        ],
    );
    let _cli_compact_ignored = write_transcript(
        &root,
        "antigravity-cli",
        "sess-cli-001",
        "transcript.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"SHOULD_NEVER_BE_INDEXED"}"#,
        ],
    );
    let ide_fallback = write_transcript(
        &root,
        "antigravity-ide",
        "sess-ide-002",
        "transcript.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T11:00:00Z","content":"Fix the IDE linter timeout on large Rust crates."}"#,
            r#"{"step_index":3,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T11:00:04Z","content":"Compact fallback summary of linter fix."}"#,
        ],
    );

    let brain_dirs = vec![
        root.join("antigravity-cli")
            .join("brain"),
        root.join("antigravity-ide")
            .join("brain"),
    ];

    let mut indexer = SearchIndexer::new(&cache_dir).unwrap();
    let mut cache = CacheManager::new(&cache_dir).unwrap();

    // First pass: discovers 1 file per session (cli full + ide fallback)
    let files_pass1 = discover_antigravity_jsonl_files_in(&brain_dirs).unwrap();
    assert_eq!(files_pass1.len(), 2);
    assert!(files_pass1.contains(&cli_full));
    assert!(files_pass1.contains(&ide_fallback));

    let first = cache
        .update_incremental(&mut indexer, files_pass1.clone())
        .unwrap();
    assert_eq!(first.candidates, 2);
    assert_eq!(first.indexed_artifacts, 2);
    assert_eq!(first.indexed_primary_records, 5);
    assert_eq!(first.parse_failures, 0);
    assert_eq!(cache.quick_health_check(&files_pass1), (0, 0));

    // Repeat pass: zero work, zero duplicates
    let repeat = cache
        .update_incremental(&mut indexer, files_pass1.clone())
        .unwrap();
    assert_eq!(repeat.candidates, 0);
    assert_eq!(repeat.indexed_artifacts, 0);
    assert_eq!(repeat.unchanged_artifacts, 2);

    let engine = SearchEngine::new(
        &cache_dir,
        cache
            .get_session_counts()
            .clone(),
    )
    .unwrap();

    // Skipped fields must not be searchable
    for forbidden in [
        "HIDDEN_THINKING_TEXT",
        "HIDDEN_TOOL_CALL",
        "HIDDEN_TOOL_OUTPUT",
        "SHOULD_NEVER_BE_INDEXED",
    ] {
        let hits = engine
            .search(SearchQuery {
                text: forbidden.to_string(),
                source_filter: Some(Source::Antigravity),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert!(hits.is_empty(), "must not index {forbidden}");
    }

    // Verify source filtering and session ordering by step_index
    let cli_msgs = engine
        .get_session_messages_for_source(Source::Antigravity, "sess-cli-001")
        .unwrap();
    assert_eq!(cli_msgs.len(), 3);
    assert_eq!(cli_msgs[0].uuid, "step-0");
    assert_eq!(cli_msgs[0].sequence_num, 0);
    assert_eq!(cli_msgs[1].uuid, "step-1");
    assert_eq!(cli_msgs[1].sequence_num, 1);
    assert_eq!(cli_msgs[2].uuid, "step-10");
    assert_eq!(cli_msgs[2].sequence_num, 10);

    // Now simulate `transcript_full.jsonl` appearing for sess-ide-002 while
    // `transcript.jsonl` still exists on disk.
    let ide_full = write_transcript(
        &root,
        "antigravity-ide",
        "sess-ide-002",
        "transcript_full.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T11:00:00Z","content":"Fix the IDE linter timeout on large Rust crates."}"#,
            r#"{"step_index":3,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T11:00:04Z","content":"Full untruncated explanation: raise clippy timeout and exclude target/."}"#,
        ],
    );

    let files_pass2 = discover_antigravity_jsonl_files_in(&brain_dirs).unwrap();
    assert_eq!(files_pass2.len(), 2);
    assert!(files_pass2.contains(&cli_full));
    assert!(files_pass2.contains(&ide_full));

    let upgrade = cache
        .update_incremental(&mut indexer, files_pass2.clone())
        .unwrap();
    assert_eq!(upgrade.candidates, 1);
    assert_eq!(upgrade.indexed_artifacts, 1);
    assert_eq!(upgrade.unchanged_artifacts, 1);
    assert_eq!(cache.quick_health_check(&files_pass2), (0, 0));
    assert_eq!(
        cache
            .get_basic_stats()
            .0,
        2
    );
    assert_eq!(
        cache
            .get_basic_stats()
            .1,
        5
    );
    assert_eq!(cache.at_risk_native_artifact_count(&files_pass2), 0);

    // Repeat after upgrade converges immediately
    let repeat_after_upgrade = cache
        .update_incremental(&mut indexer, files_pass2.clone())
        .unwrap();
    assert_eq!(repeat_after_upgrade.candidates, 0);
    assert_eq!(repeat_after_upgrade.unchanged_artifacts, 2);

    // Verify upgraded content replaced fallback content cleanly
    let engine = SearchEngine::new(
        &cache_dir,
        cache
            .get_session_counts()
            .clone(),
    )
    .unwrap();
    let ide_msgs = engine
        .get_session_messages_for_source(Source::Antigravity, "sess-ide-002")
        .unwrap();
    assert_eq!(ide_msgs.len(), 2);
    assert_eq!(ide_msgs[1].source_artifact, ide_full);
    assert!(
        ide_msgs[1]
            .content
            .contains("Full untruncated explanation")
    );
    assert!(
        engine
            .search(SearchQuery {
                text: "Compact fallback summary".to_string(),
                source_filter: Some(Source::Antigravity),
                limit: 10,
                ..Default::default()
            })
            .unwrap()
            .is_empty()
    );

    // Direct source artifact reading returns full ordered entries
    let direct = read_conversation(Source::Antigravity, &ide_full, "sess-ide-002", true).unwrap();
    assert_eq!(direct.len(), 2);
    assert_eq!(direct[0].uuid, "step-0");
    assert_eq!(direct[1].uuid, "step-3");
}

#[test]
fn preserves_existing_history_across_sources_and_after_source_removal() {
    let temp = TempDir::new().unwrap();
    let cache_dir = temp
        .path()
        .join("cache");
    let root = temp
        .path()
        .join("gemini");

    // Seed pre-existing Claude & Codex history with a colliding session_id
    let mut indexer = SearchIndexer::new(&cache_dir).unwrap();
    let shared_session = "shared-uuid-1234";
    indexer
        .index_conversations(vec![
            ConversationEntry {
                source: Source::Claude,
                uuid: "claude-msg-1".to_string(),
                parent_uuid: None,
                session_id: shared_session.to_string(),
                source_artifact: PathBuf::from("/fixtures/claude/shared-uuid-1234.jsonl"),
                project_path: "/work/existing".to_string(),
                timestamp: Utc::now(),
                message_type: MessageType::User,
                record_kind: RecordKind::Conversation,
                content: "Existing Claude conversation about PostgreSQL backups".to_string(),
                model: None,
                cwd: Some("/work/existing".to_string()),
                sequence_num: 0,
                is_sidechain: false,
                agent_id: None,
                technologies: vec!["postgresql".to_string()],
                has_code: false,
                code_languages: vec![],
                has_error: false,
                tools_mentioned: vec![],
            },
            ConversationEntry {
                source: Source::Codex,
                uuid: "codex-msg-1".to_string(),
                parent_uuid: None,
                session_id: shared_session.to_string(),
                source_artifact: PathBuf::from("/fixtures/codex/shared-uuid-1234.jsonl"),
                project_path: "/work/existing".to_string(),
                timestamp: Utc::now(),
                message_type: MessageType::User,
                record_kind: RecordKind::Conversation,
                content: "Existing Codex conversation about PostgreSQL replication".to_string(),
                model: None,
                cwd: Some("/work/existing".to_string()),
                sequence_num: 0,
                is_sidechain: false,
                agent_id: None,
                technologies: vec!["postgresql".to_string()],
                has_code: false,
                code_languages: vec![],
                has_error: false,
                tools_mentioned: vec![],
            },
        ])
        .unwrap();
    indexer
        .commit()
        .unwrap();

    // Now incrementally index an Antigravity session with the same session_id
    let ag_path = write_transcript(
        &root,
        "antigravity-cli",
        shared_session,
        "transcript_full.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T12:00:00Z","content":"Antigravity conversation about PostgreSQL vacuum tuning"}"#,
        ],
    );
    let mut cache = CacheManager::new(&cache_dir).unwrap();
    cache
        .update_incremental(&mut indexer, vec![ag_path.clone()])
        .unwrap();

    // Verify all 3 sources coexist and filter cleanly
    let engine = SearchEngine::new(&cache_dir, HashMap::new()).unwrap();
    let all_pg = engine
        .search(SearchQuery {
            text: "PostgreSQL".to_string(),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(all_pg.len(), 3);

    let ag_only = engine
        .search(SearchQuery {
            text: "PostgreSQL".to_string(),
            source_filter: Some(Source::Antigravity),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ag_only.len(), 1);
    assert_eq!(ag_only[0].source, Source::Antigravity);

    // Unqualified session lookup across colliding sources reports ambiguity
    let err = engine
        .get_session_messages(shared_session)
        .unwrap_err()
        .to_string();
    assert!(err.contains("Ambiguous session ID"));
    assert!(err.contains("antigravity"));
    assert!(err.contains("claude"));
    assert!(err.contains("codex"));

    // Source-qualified lookup resolves unambiguously
    assert_eq!(
        engine
            .get_session_messages_for_source(Source::Antigravity, shared_session)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        engine
            .get_session_messages_for_source(Source::Claude, shared_session)
            .unwrap()
            .len(),
        1
    );

    // Removing the Antigravity transcript on disk preserves retained index history
    std::fs::remove_file(&ag_path).unwrap();
    cache
        .update_incremental(&mut indexer, vec![ag_path])
        .unwrap();
    assert_eq!(cache.missing_native_artifact_count(), 1);
    assert_eq!(cache.at_risk_native_artifact_count(&[]), 1);

    let retained_engine = SearchEngine::new(&cache_dir, HashMap::new()).unwrap();
    assert_eq!(
        retained_engine
            .get_session_messages_for_source(Source::Antigravity, shared_session)
            .unwrap()
            .len(),
        1
    );
}
