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

#[test]
fn incomplete_full_transcript_preserves_fallback_through_retry_and_recovers() {
    let temp = TempDir::new().unwrap();
    let cache_dir = temp
        .path()
        .join("cache");
    let root = temp
        .path()
        .join("gemini");
    let brain_dirs = vec![
        root.join("antigravity-cli")
            .join("brain"),
    ];

    let fallback = write_transcript(
        &root,
        "antigravity-cli",
        "sess-interrupted-fallback",
        "transcript.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"Explain the brix snapshot backup schedule."}"#,
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:05Z","content":"Compact fallback reply: snapshots run nightly at 02:00 UTC."}"#,
        ],
    );

    let mut indexer = SearchIndexer::new(&cache_dir).unwrap();
    let mut cache = CacheManager::new(&cache_dir).unwrap();

    // 1. Index complete two-message fallback transcript.
    let initial_files = discover_antigravity_jsonl_files_in(&brain_dirs).unwrap();
    assert_eq!(initial_files, vec![fallback.clone()]);
    let initial = cache
        .update_incremental(&mut indexer, initial_files)
        .unwrap();
    assert_eq!(initial.indexed_artifacts, 1);
    assert_eq!(initial.indexed_primary_records, 2);
    assert_eq!(initial.parse_failures, 0);

    let assert_both_fallback_messages_searchable = |cache: &CacheManager| {
        let engine = SearchEngine::new(
            &cache_dir,
            cache
                .get_session_counts()
                .clone(),
        )
        .unwrap();
        let prompt_hits = engine
            .search(SearchQuery {
                text: "snapshot backup schedule".to_string(),
                source_filter: Some(Source::Antigravity),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(prompt_hits.len(), 1);
        let reply_hits = engine
            .search(SearchQuery {
                text: "nightly UTC".to_string(),
                source_filter: Some(Source::Antigravity),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(reply_hits.len(), 1);
        let msgs = engine
            .get_session_messages_for_source(Source::Antigravity, "sess-interrupted-fallback")
            .unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].source_artifact, fallback);
        assert_eq!(msgs[1].source_artifact, fallback);
    };
    assert_both_fallback_messages_searchable(&cache);

    // 2. Add an incomplete `transcript_full.jsonl` with first message + half-written second JSON object.
    let full = write_transcript(
        &root,
        "antigravity-cli",
        "sess-interrupted-fallback",
        "transcript_full.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"Explain the brix snapshot backup schedule."}"#,
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:05Z","content":"Full reply truncated mid-obj"#,
        ],
    );
    let full_files = discover_antigravity_jsonl_files_in(&brain_dirs).unwrap();
    assert_eq!(full_files, vec![full.clone()]);

    // Interrupted attempt must preserve fallback and keep full file pending for retry.
    let interrupted = cache
        .update_incremental(&mut indexer, full_files.clone())
        .unwrap();
    assert_eq!(interrupted.candidates, 1);
    assert_eq!(interrupted.indexed_artifacts, 0);
    assert_eq!(interrupted.parse_failures, 1);
    assert_eq!(cache.quick_health_check(&full_files), (0, 1));
    assert_both_fallback_messages_searchable(&cache);

    // Retry while still half-written must keep reporting pending and preserve both messages.
    let retry = cache
        .update_incremental(&mut indexer, full_files.clone())
        .unwrap();
    assert_eq!(retry.candidates, 1);
    assert_eq!(retry.indexed_artifacts, 0);
    assert_eq!(retry.parse_failures, 1);
    assert_eq!(cache.quick_health_check(&full_files), (0, 1));
    assert_both_fallback_messages_searchable(&cache);

    // Malformed final line like `{bad json}` must also fail cleanly and preserve fallback.
    std::fs::write(
        &full,
        "{\"step_index\":0,\"type\":\"USER_INPUT\",\"created_at\":\"2026-12-30T10:00:00Z\",\"content\":\"Explain the brix snapshot backup schedule.\"}\n{bad json}\n",
    )
    .unwrap();
    let malformed = cache
        .update_incremental(&mut indexer, full_files.clone())
        .unwrap();
    assert_eq!(malformed.indexed_artifacts, 0);
    assert_eq!(malformed.parse_failures, 1);
    assert_eq!(cache.quick_health_check(&full_files), (0, 1));
    assert_both_fallback_messages_searchable(&cache);

    // Truncated on a clean newline boundary (1 valid line, missing step-1) or temporarily empty
    // must also preserve the two-message fallback.
    std::fs::write(
        &full,
        "{\"step_index\":0,\"type\":\"USER_INPUT\",\"created_at\":\"2026-12-30T10:00:00Z\",\"content\":\"Explain the brix snapshot backup schedule.\"}\n",
    )
    .unwrap();
    let truncated_prefix = cache
        .update_incremental(&mut indexer, full_files.clone())
        .unwrap();
    assert_eq!(truncated_prefix.indexed_artifacts, 0);
    assert_eq!(truncated_prefix.parse_failures, 1);
    assert_eq!(cache.quick_health_check(&full_files), (0, 1));
    assert_both_fallback_messages_searchable(&cache);

    std::fs::write(&full, "").unwrap();
    let empty_full = cache
        .update_incremental(&mut indexer, full_files.clone())
        .unwrap();
    assert_eq!(empty_full.indexed_artifacts, 0);
    assert_eq!(empty_full.parse_failures, 1);
    assert_eq!(cache.quick_health_check(&full_files), (0, 1));
    assert_both_fallback_messages_searchable(&cache);

    // 3. Finish writing the full transcript; fallback must be replaced exactly once.
    std::fs::write(
        &full,
        [
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"Explain the brix snapshot backup schedule."}"#,
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:05Z","content":"Full untruncated reply: snapshots run nightly at 02:00 UTC with 14-day retention."}"#,
        ]
        .join("\n"),
    )
    .unwrap();
    let recovered = cache
        .update_incremental(&mut indexer, full_files.clone())
        .unwrap();
    assert_eq!(recovered.candidates, 1);
    assert_eq!(recovered.indexed_artifacts, 1);
    assert_eq!(recovered.indexed_primary_records, 2);
    assert_eq!(recovered.parse_failures, 0);
    assert_eq!(cache.quick_health_check(&full_files), (0, 0));
    assert_eq!(
        cache
            .get_basic_stats()
            .0,
        1
    );
    assert_eq!(
        cache
            .get_basic_stats()
            .1,
        2
    );

    // Repeat indexing converges with zero work and zero duplicates.
    let converged = cache
        .update_incremental(&mut indexer, full_files.clone())
        .unwrap();
    assert_eq!(converged.candidates, 0);
    assert_eq!(converged.indexed_artifacts, 0);
    assert_eq!(converged.unchanged_artifacts, 1);
    assert_eq!(converged.parse_failures, 0);

    let engine = SearchEngine::new(
        &cache_dir,
        cache
            .get_session_counts()
            .clone(),
    )
    .unwrap();
    let msgs = engine
        .get_session_messages_for_source(Source::Antigravity, "sess-interrupted-fallback")
        .unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0].source_artifact, full);
    assert_eq!(msgs[1].source_artifact, full);
    assert!(
        msgs[1]
            .content
            .contains("14-day retention")
    );
    assert!(
        engine
            .search(SearchQuery {
                text: "\"Compact fallback reply\"".to_string(),
                source_filter: Some(Source::Antigravity),
                limit: 10,
                ..Default::default()
            })
            .unwrap()
            .is_empty()
    );
}

#[test]
fn same_path_temporarily_empty_or_malformed_rewrite_preserves_last_good_index() {
    let temp = TempDir::new().unwrap();
    let cache_dir = temp
        .path()
        .join("cache");
    let root = temp
        .path()
        .join("gemini");

    let full = write_transcript(
        &root,
        "antigravity-cli",
        "sess-same-path-rewrite",
        "transcript_full.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"Audit the systemd timer for agent-recall."}"#,
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:04Z","content":"The timer fires every 15 minutes with Persistent=true."}"#,
        ],
    );

    let mut indexer = SearchIndexer::new(&cache_dir).unwrap();
    let mut cache = CacheManager::new(&cache_dir).unwrap();
    let initial = cache
        .update_incremental(&mut indexer, vec![full.clone()])
        .unwrap();
    assert_eq!(initial.indexed_artifacts, 1);
    assert_eq!(initial.indexed_primary_records, 2);

    let assert_last_good_two_messages = |cache: &CacheManager| {
        let engine = SearchEngine::new(
            &cache_dir,
            cache
                .get_session_counts()
                .clone(),
        )
        .unwrap();
        let msgs = engine
            .get_session_messages_for_source(Source::Antigravity, "sess-same-path-rewrite")
            .unwrap();
        assert_eq!(msgs.len(), 2);
        assert!(
            msgs[0]
                .content
                .contains("systemd timer")
        );
        assert!(
            msgs[1]
                .content
                .contains("Persistent=true")
        );
    };

    // 1. Temporarily empty same-path file must not drop 2 records to 0.
    std::fs::write(&full, "").unwrap();
    let empty_pass = cache
        .update_incremental(&mut indexer, vec![full.clone()])
        .unwrap();
    assert_eq!(empty_pass.indexed_artifacts, 0);
    assert_eq!(empty_pass.parse_failures, 1);
    assert_eq!(
        cache.quick_health_check(std::slice::from_ref(&full)),
        (1, 0)
    );
    assert_last_good_two_messages(&cache);

    // Retry while still empty still preserves both records and remains stale.
    let empty_retry = cache
        .update_incremental(&mut indexer, vec![full.clone()])
        .unwrap();
    assert_eq!(empty_retry.indexed_artifacts, 0);
    assert_eq!(empty_retry.parse_failures, 1);
    assert_eq!(
        cache.quick_health_check(std::slice::from_ref(&full)),
        (1, 0)
    );
    assert_last_good_two_messages(&cache);

    // 2. Same-path file with malformed trailing JSON must preserve both records.
    std::fs::write(
        &full,
        "{\"step_index\":0,\"type\":\"USER_INPUT\",\"created_at\":\"2026-12-30T10:00:00Z\",\"content\":\"Audit the systemd timer for agent-recall.\"}\n{bad json}\n",
    )
    .unwrap();
    let malformed = cache
        .update_incremental(&mut indexer, vec![full.clone()])
        .unwrap();
    assert_eq!(malformed.indexed_artifacts, 0);
    assert_eq!(malformed.parse_failures, 1);
    assert_eq!(
        cache.quick_health_check(std::slice::from_ref(&full)),
        (1, 0)
    );
    assert_last_good_two_messages(&cache);

    // 3. Same-path file truncated cleanly to 1 valid line (losing step-1) must preserve both records.
    std::fs::write(
        &full,
        "{\"step_index\":0,\"type\":\"USER_INPUT\",\"created_at\":\"2026-12-30T10:00:00Z\",\"content\":\"Audit the systemd timer for agent-recall.\"}\n",
    )
    .unwrap();
    let truncated = cache
        .update_incremental(&mut indexer, vec![full.clone()])
        .unwrap();
    assert_eq!(truncated.indexed_artifacts, 0);
    assert_eq!(truncated.parse_failures, 1);
    assert_eq!(
        cache.quick_health_check(std::slice::from_ref(&full)),
        (1, 0)
    );
    assert_last_good_two_messages(&cache);

    // 4. Completing the rewrite with all prior steps plus a new step recovers cleanly.
    std::fs::write(
        &full,
        [
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"Audit the systemd timer for agent-recall."}"#,
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:04Z","content":"The timer fires every 15 minutes with Persistent=true."}"#,
            r#"{"step_index":2,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:09Z","content":"Added RandomizedDelaySec=30s to smooth load spikes."}"#,
        ]
        .join("\n"),
    )
    .unwrap();
    let recovered = cache
        .update_incremental(&mut indexer, vec![full.clone()])
        .unwrap();
    assert_eq!(recovered.candidates, 1);
    assert_eq!(recovered.indexed_artifacts, 1);
    assert_eq!(recovered.indexed_primary_records, 3);
    assert_eq!(recovered.parse_failures, 0);
    assert_eq!(
        cache.quick_health_check(std::slice::from_ref(&full)),
        (0, 0)
    );

    let converged = cache
        .update_incremental(&mut indexer, vec![full])
        .unwrap();
    assert_eq!(converged.candidates, 0);
    assert_eq!(converged.unchanged_artifacts, 1);

    let engine = SearchEngine::new(
        &cache_dir,
        cache
            .get_session_counts()
            .clone(),
    )
    .unwrap();
    let msgs = engine
        .get_session_messages_for_source(Source::Antigravity, "sess-same-path-rewrite")
        .unwrap();
    assert_eq!(msgs.len(), 3);
    assert!(
        msgs[2]
            .content
            .contains("RandomizedDelaySec=30s")
    );
}

struct IsolatedEnv {
    _temp: TempDir,
    home: PathBuf,
    config: PathBuf,
    cache: PathBuf,
    data: PathBuf,
    codex_home: PathBuf,
}

impl IsolatedEnv {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let home = temp
            .path()
            .join("home");
        let config = temp
            .path()
            .join("config");
        let cache = temp
            .path()
            .join("cache");
        let data = temp
            .path()
            .join("data");
        let codex_home = home.join(".codex");
        for dir in [&home, &config, &cache, &data, &codex_home.join("sessions")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        Self {
            _temp: temp,
            home,
            config,
            cache,
            data,
            codex_home,
        }
    }

    fn cli(&self, args: &[&str]) -> std::process::Output {
        std::process::Command::new(env!("CARGO_BIN_EXE_agent-recall"))
            .args(args)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", &self.config)
            .env("XDG_CACHE_HOME", &self.cache)
            .env("XDG_DATA_HOME", &self.data)
            .env("CODEX_HOME", &self.codex_home)
            .env("HYPERLINKS", "0")
            .output()
            .expect("failed to execute agent-recall CLI")
    }

    fn mcp_session(&self, requests: &[serde_json::Value]) -> Vec<serde_json::Value> {
        use std::io::Write;
        use std::process::Stdio;

        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_agent-recall"))
            .arg("mcp")
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", &self.config)
            .env("XDG_CACHE_HOME", &self.cache)
            .env("XDG_DATA_HOME", &self.data)
            .env("CODEX_HOME", &self.codex_home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to spawn agent-recall mcp");

        {
            let stdin = child
                .stdin
                .as_mut()
                .unwrap();
            for request in requests {
                writeln!(stdin, "{}", serde_json::to_string(request).unwrap()).unwrap();
            }
        }

        let output = child
            .wait_with_output()
            .expect("failed waiting for agent-recall mcp");
        assert!(
            output
                .status
                .success(),
            "agent-recall mcp failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter(|line| {
                !line
                    .trim()
                    .is_empty()
            })
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

#[test]
fn cli_and_mcp_step_id_rewrite_and_later_turns_recover_and_converge() {
    let env = IsolatedEnv::new();
    let gemini = env
        .home
        .join(".gemini");
    let session_id = "ag-rewrite-steps-001";

    // 1. Index a complete transcript with steps 0, 2, 4.
    let transcript = write_transcript(
        &gemini,
        "antigravity-cli",
        session_id,
        "transcript_full.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"Initial prompt about brix firewall rules."}"#,
            r#"{"step_index":2,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:02Z","model":"gemini-4-neon-high","content":"obsolete_step_two_reply before rewind."}"#,
            r#"{"step_index":4,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:04Z","model":"gemini-4-neon-high","content":"Summary after step four."}"#,
        ],
    );

    let initial_search = env.cli(&[
        "search",
        "obsolete_step_two_reply",
        "--source",
        "antigravity",
    ]);
    assert!(
        initial_search
            .status
            .success()
    );
    assert!(String::from_utf8_lossy(&initial_search.stdout).contains("obsolete_step_two_reply"));

    // 2. Rewrite same file as valid JSONL with changed step IDs (0, 3, 4) and reindex.
    std::fs::write(
        &transcript,
        [
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"Initial prompt about brix firewall rules."}"#,
            r#"{"step_index":3,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:03Z","model":"gemini-4-neon-high","content":"rewritten_step_three_reply with updated nftables rule."}"#,
            r#"{"step_index":4,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:04Z","model":"gemini-4-neon-high","content":"Summary after step four."}"#,
        ]
        .join("\n"),
    )
    .unwrap();
    let rewrite_search = env.cli(&[
        "search",
        "rewritten_step_three_reply",
        "--source",
        "antigravity",
    ]);
    assert!(
        rewrite_search
            .status
            .success()
    );
    assert!(String::from_utf8_lossy(&rewrite_search.stdout).contains("rewritten_step_three_reply"));

    // 3. Append a new prompt and reply at steps 5, 6.
    std::fs::write(
        &transcript,
        [
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"Initial prompt about brix firewall rules."}"#,
            r#"{"step_index":3,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:03Z","model":"gemini-4-neon-high","content":"rewritten_step_three_reply with updated nftables rule."}"#,
            r#"{"step_index":4,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:04Z","model":"gemini-4-neon-high","content":"Summary after step four."}"#,
            r#"{"step_index":5,"type":"USER_INPUT","created_at":"2026-12-30T10:00:05Z","content":"later_turn_prompt_token verify IPv6 egress."}"#,
            r#"{"step_index":6,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:06Z","model":"gemini-4-neon-high","content":"later_turn_reply_token IPv6 egress policy verified."}"#,
        ]
        .join("\n"),
    )
    .unwrap();

    // 4. Reindex twice via MCP and verify search, session reads, and exact lookups all agree.
    let mcp_responses = env.mcp_session(&[
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "reindex", "arguments": {} }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "reindex", "arguments": {} }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "search_conversations",
                "arguments": { "query": "later_turn_prompt_token", "source": "antigravity" }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "get_session_messages",
                "arguments": {
                    "source": "antigravity",
                    "session_id": session_id,
                    "truncate_length": 0
                }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "get_messages",
                "arguments": {
                    "source": "antigravity",
                    "session_id": session_id,
                    "ids": ["step-3", "step-5", "step-6"]
                }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "get_messages",
                "arguments": {
                    "source": "antigravity",
                    "session_id": session_id,
                    "ids": ["step-2"]
                }
            }
        }),
    ]);

    assert_eq!(mcp_responses.len(), 6);
    let reindex_1 = mcp_responses[0]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    // MCP server auto-indexes on startup, so either startup or first reindex processed the rewrite;
    // by the second reindex it must converge cleanly with 0 failures and 0 stale/new remaining.
    assert!(reindex_1.contains("0 parse failures"));
    assert!(reindex_1.contains("0 stale + 0 new remain"));

    let reindex_2 = mcp_responses[1]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(reindex_2.contains("0 of 0 candidate artifacts processed"));
    assert!(reindex_2.contains("1 unchanged, 0 parse failures; 0 stale + 0 new remain"));

    let mcp_search = mcp_responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(mcp_search.contains("later_turn_prompt_token"));
    assert!(mcp_search.contains("step-5"));

    let mcp_session = mcp_responses[3]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(mcp_session.contains("(5 msgs)"));
    assert!(mcp_session.contains("rewritten_step_three_reply"));
    assert!(mcp_session.contains("later_turn_prompt_token"));
    assert!(mcp_session.contains("later_turn_reply_token"));
    assert!(!mcp_session.contains("obsolete_step_two_reply"));

    let mcp_exact_new = mcp_responses[4]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(mcp_exact_new.contains("step-3"));
    assert!(mcp_exact_new.contains("rewritten_step_three_reply"));
    assert!(mcp_exact_new.contains("step-5"));
    assert!(mcp_exact_new.contains("later_turn_prompt_token"));
    assert!(mcp_exact_new.contains("step-6"));
    assert!(mcp_exact_new.contains("later_turn_reply_token"));

    let mcp_exact_old = mcp_responses[5]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(mcp_exact_old.contains("No messages found"));

    // 5. Verify CLI search and CLI session agree with MCP.
    let cli_search_new = env.cli(&[
        "search",
        "later_turn_prompt_token",
        "--source",
        "antigravity",
    ]);
    assert!(
        cli_search_new
            .status
            .success()
    );
    let cli_search_new_out = String::from_utf8_lossy(&cli_search_new.stdout);
    assert!(cli_search_new_out.contains("later_turn_prompt_token"));
    assert!(cli_search_new_out.contains("step-5"));

    let cli_search_old = env.cli(&[
        "search",
        "obsolete_step_two_reply",
        "--source",
        "antigravity",
    ]);
    assert!(
        cli_search_old
            .status
            .success()
    );
    assert!(String::from_utf8_lossy(&cli_search_old.stdout).contains("No results found"));

    let cli_session = env.cli(&["session", session_id, "--source", "antigravity", "--full"]);
    assert!(
        cli_session
            .status
            .success()
    );
    let cli_session_out = String::from_utf8_lossy(&cli_session.stdout);
    assert!(cli_session_out.contains("(5 msgs)"));
    assert!(cli_session_out.contains("rewritten_step_three_reply"));
    assert!(cli_session_out.contains("later_turn_prompt_token"));
    assert!(cli_session_out.contains("later_turn_reply_token"));
    assert!(!cli_session_out.contains("obsolete_step_two_reply"));
}

#[test]
fn cli_and_mcp_corrupt_codex_rollout_errors_while_antigravity_fallback_remains_scoped() {
    let env = IsolatedEnv::new();
    let codex_session_id = "019faf9d-7ce8-70b0-be6b-3ceacc359999";
    let codex_rollout = env
        .codex_home
        .join("sessions")
        .join("rollout-codex-corrupt.jsonl");
    let valid_codex = [
        r#"{"timestamp":"2026-12-30T09:00:00Z","type":"session_meta","payload":{"id":"019faf9d-7ce8-70b0-be6b-3ceacc359999","cwd":"/work/codex-app"}}"#,
        r#"{"timestamp":"2026-12-30T09:00:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"codex_corrupt_probe inspect database schema"}]}}"#,
        r#"{"timestamp":"2026-12-30T09:00:02Z","type":"response_item","payload":{"type":"function_call","name":"query","namespace":"database","call_id":"call_1","arguments":"{\"sql\":\"SELECT secret_codex_tool_evidence FROM tokens\"}"}}"#,
    ];
    std::fs::write(&codex_rollout, valid_codex.join("\n")).unwrap();

    let gemini = env
        .home
        .join(".gemini");
    let ag_session_id = "ag-scoped-fallback-001";
    let ag_transcript = write_transcript(
        &gemini,
        "antigravity-cli",
        ag_session_id,
        "transcript_full.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"ag_midwrite_probe first message"}"#,
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:02Z","content":"ag_midwrite_probe second message"}"#,
        ],
    );

    // 1. Index both sources via CLI and confirm Codex tool call is readable before corruption.
    let cli_seed = env.cli(&["search", "codex_corrupt_probe", "--source", "codex"]);
    assert!(
        cli_seed
            .status
            .success()
    );
    assert!(String::from_utf8_lossy(&cli_seed.stdout).contains("codex_corrupt_probe"));

    let mcp_before = env.mcp_session(&[serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "get_session_messages",
            "arguments": {
                "source": "codex",
                "session_id": codex_session_id,
                "include": ["tools"],
                "truncate_length": 0
            }
        }
    })]);
    assert!(mcp_before[0]["error"].is_null());
    let before_text = mcp_before[0]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(before_text.contains("codex_corrupt_probe"));
    assert!(before_text.contains("SELECT secret_codex_tool_evidence FROM tokens"));

    let cli_codex_ok = env.cli(&["session", codex_session_id, "--source", "codex", "--full"]);
    assert!(
        cli_codex_ok
            .status
            .success()
    );

    // 2. Corrupt the Codex rollout by inserting a malformed JSON line before the message.
    let corrupted_codex = [
        valid_codex[0],
        "{malformed codex json line",
        valid_codex[1],
        valid_codex[2],
    ];
    std::fs::write(&codex_rollout, corrupted_codex.join("\n")).unwrap();

    // Also simulate a mid-write malformed Antigravity transcript in the same environment.
    std::fs::write(
        &ag_transcript,
        "{\"step_index\":0,\"type\":\"USER_INPUT\",\"created_at\":\"2026-12-30T10:00:00Z\",\"content\":\"ag_midwrite_probe first message\"}\n{bad json}\n",
    )
    .unwrap();

    // 3. Codex must report an MCP error and nonzero CLI exit status (never silently omit tool evidence).
    let mcp_after = env.mcp_session(&[
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "get_session_messages",
                "arguments": {
                    "source": "codex",
                    "session_id": codex_session_id,
                    "include": ["tools"],
                    "truncate_length": 0
                }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "get_session_messages",
                "arguments": {
                    "source": "antigravity",
                    "session_id": ag_session_id,
                    "truncate_length": 0
                }
            }
        }),
    ]);

    assert!(
        mcp_after[0]["error"].is_object(),
        "expected MCP error for corrupted Codex rollout, got: {}",
        mcp_after[0]
    );
    assert!(
        mcp_after[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("invalid JSON")
    );

    let cli_codex_err = env.cli(&["session", codex_session_id, "--source", "codex"]);
    assert!(
        !cli_codex_err
            .status
            .success(),
        "expected nonzero CLI exit status for corrupted Codex rollout"
    );

    // 4. Meanwhile Antigravity mid-write fallback still serves both retained messages via MCP and CLI.
    assert!(mcp_after[1]["error"].is_null());
    let ag_mcp_text = mcp_after[1]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(ag_mcp_text.contains("(2 msgs, from index)"));
    assert!(ag_mcp_text.contains("ag_midwrite_probe first message"));
    assert!(ag_mcp_text.contains("ag_midwrite_probe second message"));

    let cli_ag_fallback = env.cli(&[
        "session",
        ag_session_id,
        "--source",
        "antigravity",
        "--full",
    ]);
    assert!(
        cli_ag_fallback
            .status
            .success()
    );
    let ag_cli_out = String::from_utf8_lossy(&cli_ag_fallback.stdout);
    assert!(ag_cli_out.contains("ag_midwrite_probe first message"));
    assert!(ag_cli_out.contains("ag_midwrite_probe second message"));
}

#[test]
fn cli_and_mcp_ambiguous_and_unique_short_session_ids_with_and_without_files() {
    let env = IsolatedEnv::new();

    let codex_id_a = "019faf9d-1111-70b0-be6b-3ceacc350001";
    let codex_id_b = "019faf9d-2222-70b0-be6b-3ceacc350002";
    let codex_id_unique = "019fb000-3333-70b0-be6b-3ceacc350003";
    let codex_id_extended = "exact888-extended-70b0-be6b-3ceacc350004";

    let rollout_a = env
        .codex_home
        .join("sessions")
        .join("rollout-a.jsonl");
    std::fs::write(
        &rollout_a,
        [
            r#"{"timestamp":"2026-12-30T09:00:00Z","type":"session_meta","payload":{"id":"019faf9d-1111-70b0-be6b-3ceacc350001","cwd":"/work/alpha"}}"#,
            r#"{"timestamp":"2026-12-30T09:00:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"CODEX_ALPHA_SESSION_BODY shared_index_seed"}]}}"#,
            r#"{"timestamp":"2026-12-30T09:00:02Z","type":"response_item","payload":{"type":"function_call","name":"query","namespace":"db","call_id":"call_alpha","arguments":"{\"sql\":\"SELECT alpha_tool_only\"}"}}"#,
        ]
        .join("\n"),
    )
    .unwrap();

    let rollout_b = env
        .codex_home
        .join("sessions")
        .join("rollout-b.jsonl");
    std::fs::write(
        &rollout_b,
        [
            r#"{"timestamp":"2026-12-30T09:01:00Z","type":"session_meta","payload":{"id":"019faf9d-2222-70b0-be6b-3ceacc350002","cwd":"/work/bravo"}}"#,
            r#"{"timestamp":"2026-12-30T09:01:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"CODEX_BRAVO_SESSION_BODY shared_index_seed"}]}}"#,
        ]
        .join("\n"),
    )
    .unwrap();

    let rollout_unique = env
        .codex_home
        .join("sessions")
        .join("rollout-unique.jsonl");
    std::fs::write(
        &rollout_unique,
        [
            r#"{"timestamp":"2026-12-30T09:02:00Z","type":"session_meta","payload":{"id":"019fb000-3333-70b0-be6b-3ceacc350003","cwd":"/work/charlie"}}"#,
            r#"{"timestamp":"2026-12-30T09:02:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"CODEX_UNIQUE_PREFIX_BODY shared_index_seed"}]}}"#,
        ]
        .join("\n"),
    )
    .unwrap();

    let rollout_extended = env
        .codex_home
        .join("sessions")
        .join("rollout-extended.jsonl");
    std::fs::write(
        &rollout_extended,
        [
            r#"{"timestamp":"2026-12-30T09:03:00Z","type":"session_meta","payload":{"id":"exact888-extended-70b0-be6b-3ceacc350004","cwd":"/work/delta"}}"#,
            r#"{"timestamp":"2026-12-30T09:03:01Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"EXTENDED_PREFIX_SESSION_BODY shared_index_seed"}]}}"#,
        ]
        .join("\n"),
    )
    .unwrap();

    let gemini = env
        .home
        .join(".gemini");
    let exact_ag = write_transcript(
        &gemini,
        "antigravity-cli",
        "exact888",
        "transcript_full.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"EXACT_SHORT_ID_SESSION_BODY shared_index_seed"}"#,
        ],
    );

    let seed = env.cli(&["search", "shared_index_seed"]);
    assert!(
        seed.status
            .success()
    );

    let verify_matrix = |files_present: bool| {
        // 1. Ambiguous 8-char prefix must fail in CLI (unqualified and source-qualified)
        // and never leak either conversation's body.
        for args in [
            &["session", "019faf9d"][..],
            &["session", "019faf9d", "--source", "codex"][..],
        ] {
            let out = env.cli(args);
            assert!(
                !out.status
                    .success(),
                "CLI {:?} (files_present={files_present}) must fail on ambiguous prefix",
                args
            );
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(stderr.contains("Ambiguous session ID"));
            assert!(!stdout.contains("CODEX_ALPHA_SESSION_BODY"));
            assert!(!stdout.contains("CODEX_BRAVO_SESSION_BODY"));
        }

        // 2. Positive CLI cases: unique 8-char prefix, longer disambiguating prefix, full IDs, and exact ID over longer prefix.
        let cli_unique = env.cli(&["session", "019fb000"]);
        assert!(
            cli_unique
                .status
                .success()
        );
        let cli_unique_out = String::from_utf8_lossy(&cli_unique.stdout);
        assert!(cli_unique_out.contains(codex_id_unique));
        assert!(cli_unique_out.contains("CODEX_UNIQUE_PREFIX_BODY"));

        let cli_disambiguated = env.cli(&["session", "019faf9d-22"]);
        assert!(
            cli_disambiguated
                .status
                .success()
        );
        let disambiguated_out = String::from_utf8_lossy(&cli_disambiguated.stdout);
        assert!(disambiguated_out.contains("CODEX_BRAVO_SESSION_BODY"));
        assert!(!disambiguated_out.contains("CODEX_ALPHA_SESSION_BODY"));

        let cli_full_a = env.cli(&["session", codex_id_a]);
        assert!(
            cli_full_a
                .status
                .success()
        );
        assert!(String::from_utf8_lossy(&cli_full_a.stdout).contains("CODEX_ALPHA_SESSION_BODY"));

        let cli_full_b = env.cli(&["session", codex_id_b, "--source", "codex"]);
        assert!(
            cli_full_b
                .status
                .success()
        );
        assert!(String::from_utf8_lossy(&cli_full_b.stdout).contains("CODEX_BRAVO_SESSION_BODY"));

        let cli_exact = env.cli(&["session", "exact888"]);
        assert!(
            cli_exact
                .status
                .success()
        );
        let exact_out = String::from_utf8_lossy(&cli_exact.stdout);
        assert!(exact_out.contains("EXACT_SHORT_ID_SESSION_BODY"));
        assert!(!exact_out.contains("EXTENDED_PREFIX_SESSION_BODY"));

        let cli_extended = env.cli(&["session", codex_id_extended]);
        assert!(
            cli_extended
                .status
                .success()
        );
        assert!(
            String::from_utf8_lossy(&cli_extended.stdout).contains("EXTENDED_PREFIX_SESSION_BODY")
        );

        // 3. MCP checks: ambiguous prefix rejected (unqualified, source-qualified, and summarize),
        // while unique prefixes, disambiguated prefixes, full IDs, and exact IDs succeed.
        let mcp = env.mcp_session(&[
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "get_session_messages",
                    "arguments": { "session_id": "019faf9d" }
                }
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "get_session_messages",
                    "arguments": { "session_id": "019faf9d", "source": "codex" }
                }
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "summarize_session",
                    "arguments": { "session_id": "019faf9d" }
                }
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "get_session_messages",
                    "arguments": { "session_id": "019fb000" }
                }
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "get_session_messages",
                    "arguments": {
                        "session_id": "019faf9d-11",
                        "include": ["tools"],
                        "truncate_length": 0
                    }
                }
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "get_session_messages",
                    "arguments": { "session_id": codex_id_b }
                }
            }),
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "get_session_messages",
                    "arguments": { "session_id": "exact888" }
                }
            }),
        ]);

        assert_eq!(mcp.len(), 7);
        for err_idx in [0, 1, 2] {
            assert!(
                mcp[err_idx]["error"].is_object(),
                "MCP call {} must error on ambiguous prefix (files_present={files_present}): {}",
                err_idx + 1,
                mcp[err_idx]
            );
            assert!(
                mcp[err_idx]["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("Ambiguous session ID")
            );
        }

        let mcp_unique = mcp[3]["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(mcp_unique.contains("CODEX_UNIQUE_PREFIX_BODY"));

        let mcp_alpha = mcp[4]["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(mcp_alpha.contains("CODEX_ALPHA_SESSION_BODY"));
        assert!(!mcp_alpha.contains("CODEX_BRAVO_SESSION_BODY"));
        if files_present {
            assert!(mcp_alpha.contains("SELECT alpha_tool_only"));
        } else {
            assert!(mcp_alpha.contains("from index"));
        }

        let mcp_bravo = mcp[5]["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(mcp_bravo.contains("CODEX_BRAVO_SESSION_BODY"));

        let mcp_exact = mcp[6]["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert!(mcp_exact.contains("EXACT_SHORT_ID_SESSION_BODY"));
        assert!(!mcp_exact.contains("EXTENDED_PREFIX_SESSION_BODY"));
    };

    // Run matrix with all source files present on disk.
    verify_matrix(true);

    // Remove all source files so both CLI and MCP exercise retained-index fallback.
    for path in [
        &rollout_a,
        &rollout_b,
        &rollout_unique,
        &rollout_extended,
        &exact_ag,
    ] {
        std::fs::remove_file(path).unwrap();
    }
    verify_matrix(false);
}

#[cfg(unix)]
#[test]
fn unix_claude_web_discovery_repairs_restored_directory_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let env = IsolatedEnv::new();

    // Before importing any Claude web archive, ordinary discovery must not
    // materialize managed import directories.
    let empty_search = env.cli(&["search", "nonexistent_term"]);
    assert!(
        empty_search
            .status
            .success()
    );
    let managed_root = env
        .data
        .join("agent-recall");
    assert!(!managed_root.exists());

    // Import a Claude web export via CLI.
    let export_path = env
        .home
        .join("downloaded_conversations.json");
    std::fs::write(
        &export_path,
        r#"[{"uuid":"web-perm-001","name":"Permission repair test","chat_messages":[{"uuid":"web-msg-1","text":"restored_claude_web_secret_phrase","sender":"human","created_at":"2026-12-30T10:00:00Z"}]}]"#,
    )
    .unwrap();
    let import_out = env.cli(&[
        "import",
        "claude-web",
        export_path
            .to_str()
            .unwrap(),
    ]);
    assert!(
        import_out
            .status
            .success(),
        "import failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );

    let imports_dir = managed_root.join("imports");
    let claude_web_dir = imports_dir.join("claude-web");
    let artifact = claude_web_dir.join("conversation-web-perm-001.claude-web.json");
    assert!(artifact.exists());

    // Simulate a backup restore with broader modes (0755 on dirs, 0644 on artifact).
    for dir in [&managed_root, &imports_dir, &claude_web_dir] {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::set_permissions(&artifact, std::fs::Permissions::from_mode(0o644)).unwrap();

    // Ordinary Claude web search triggers discovery and must repair all three directories to 0700.
    let search_out = env.cli(&[
        "search",
        "restored_claude_web_secret_phrase",
        "--source",
        "claude-web",
    ]);
    assert!(
        search_out
            .status
            .success()
    );
    assert!(
        String::from_utf8_lossy(&search_out.stdout).contains("restored_claude_web_secret_phrase")
    );

    for dir in [&managed_root, &imports_dir, &claude_web_dir] {
        assert_eq!(
            std::fs::metadata(dir)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700,
            "expected 0700 after discovery on {}",
            dir.display()
        );
    }
}

#[test]
fn cli_session_center_miss_leaves_first_message_unmarked_while_position_zero_match_marks_it() {
    let env = IsolatedEnv::new();
    let gemini = env
        .home
        .join(".gemini");
    let session_id = "ag-center-marker-001";
    let transcript = write_transcript(
        &gemini,
        "antigravity-cli",
        session_id,
        "transcript_full.jsonl",
        &[
            r#"{"step_index":0,"type":"USER_INPUT","created_at":"2026-12-30T10:00:00Z","content":"FIRST_MESSAGE_AT_POSITION_ZERO"}"#,
            r#"{"step_index":2,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:02Z","content":"SECOND_MESSAGE_AT_POSITION_ONE"}"#,
            r#"{"step_index":10,"type":"PLANNER_RESPONSE","created_at":"2026-12-30T10:00:10Z","content":"THIRD_MESSAGE_AT_STEP_TEN"}"#,
        ],
    );

    // Seed index before testing both live-JSONL and retained-index session views.
    let seed = env.cli(&[
        "search",
        "FIRST_MESSAGE_AT_POSITION_ZERO",
        "--source",
        "antigravity",
    ]);
    assert!(
        seed.status
            .success()
    );

    let check_center_behavior = |phase: &str| {
        // 1. Missing ID (`absent-id`) with `-C 0` shows first message WITHOUT `»`.
        let miss = env.cli(&["session", session_id, "--center", "absent-id", "-C", "0"]);
        assert!(
            miss.status
                .success()
        );
        let miss_stdout = String::from_utf8_lossy(&miss.stdout);
        let miss_stderr = String::from_utf8_lossy(&miss.stderr);
        assert!(
            miss_stderr.contains("Warning: message absent-id not found"),
            "{phase}: expected miss warning, got stderr={miss_stderr}"
        );
        assert!(miss_stdout.contains("FIRST_MESSAGE_AT_POSITION_ZERO"));
        assert!(!miss_stdout.contains("SECOND_MESSAGE_AT_POSITION_ONE"));
        assert!(
            !miss_stdout
                .lines()
                .any(|line| line.starts_with('»')),
            "{phase}: missing --center ID must not mark first message with »:\n{miss_stdout}"
        );

        // 2. Absent `step-1` must not prefix-match `step-10` and must leave first message unmarked.
        let step_miss = env.cli(&["session", session_id, "--center", "step-1", "-C", "0"]);
        assert!(
            step_miss
                .status
                .success()
        );
        let step_miss_stdout = String::from_utf8_lossy(&step_miss.stdout);
        assert!(step_miss_stdout.contains("FIRST_MESSAGE_AT_POSITION_ZERO"));
        assert!(!step_miss_stdout.contains("THIRD_MESSAGE_AT_STEP_TEN"));
        assert!(
            !step_miss_stdout
                .lines()
                .any(|line| line.starts_with('»')),
            "{phase}: absent step-1 must not mark any message:\n{step_miss_stdout}"
        );

        // 3. Real match at position 0 (`step-0`) with `-C 0` MUST mark the first message with `»`.
        let hit_zero = env.cli(&["session", session_id, "--center", "step-0", "-C", "0"]);
        assert!(
            hit_zero
                .status
                .success()
        );
        let hit_zero_stdout = String::from_utf8_lossy(&hit_zero.stdout);
        let marked_lines: Vec<_> = hit_zero_stdout
            .lines()
            .filter(|line| line.starts_with('»'))
            .collect();
        assert_eq!(
            marked_lines.len(),
            1,
            "{phase}: real match at index 0 must mark exactly one line:\n{hit_zero_stdout}"
        );
        assert!(marked_lines[0].contains("FIRST_MESSAGE_AT_POSITION_ZERO"));
    };

    // Exercise live source artifact path (`view_session`).
    check_center_behavior("live-artifact");

    // Remove transcript and exercise retained-index path (`view_session_from_results`).
    std::fs::remove_file(&transcript).unwrap();
    check_center_behavior("retained-index");
}
