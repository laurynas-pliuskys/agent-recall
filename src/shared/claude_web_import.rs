//! Durable, explicit ingestion for one-off Claude web exports.
//!
//! Imported conversations live outside the Tantivy cache so `index rebuild`
//! can recreate the index after the original export has disappeared.

use anyhow::{Result, anyhow};
use std::path::{Path, PathBuf};

const IMPORT_DIRECTORY: &str = "claude-web";

fn local_data_dir() -> Result<PathBuf> {
    dirs::data_local_dir()
        .or_else(dirs::data_dir)
        .ok_or_else(|| anyhow!("Could not determine a local data directory"))
}

fn managed_import_path_in(data_dir: &Path) -> PathBuf {
    data_dir
        .join("agent-recall")
        .join("imports")
        .join(IMPORT_DIRECTORY)
}

fn managed_import_dir_in(data_dir: &Path) -> Result<PathBuf> {
    let root = data_dir.join("agent-recall");
    let imports = root.join("imports");
    let destination = imports.join(IMPORT_DIRECTORY);
    ensure_private_directory(&root)?;
    ensure_private_directory(&imports)?;
    ensure_private_directory(&destination)?;
    Ok(destination)
}

/// Managed source directory for one-off Claude web imports.
pub fn managed_import_dir() -> Result<PathBuf> {
    managed_import_dir_in(&local_data_dir()?)
}

/// Create or repair a directory that contains personal conversation exports.
pub fn ensure_private_directory(directory: &Path) -> Result<()> {
    std::fs::create_dir_all(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Import an export into durable managed storage and return the number of
/// source-native conversations imported.
pub fn import_claude_web_export(input: &Path) -> Result<Vec<PathBuf>> {
    let destination = managed_import_dir()?;
    super::claude_export_parser::import_export_file(input, &destination)
}

/// Discover managed per-conversation artifacts. No user Downloads or export
/// directories are scanned automatically.
pub fn discover_managed_exports() -> Result<Vec<PathBuf>> {
    discover_managed_exports_in(&local_data_dir()?)
}

fn discover_managed_exports_in(data_dir: &Path) -> Result<Vec<PathBuf>> {
    let directory = managed_import_path_in(data_dir);
    if !directory.exists() {
        return Ok(Vec::new());
    }
    let directory = managed_import_dir_in(data_dir)?;
    let mut artifacts = std::fs::read_dir(directory)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_managed_export_artifact(path))
        .collect::<Vec<_>>();
    artifacts.sort();
    Ok(artifacts)
}

pub fn is_managed_export_artifact(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("conversation-") && name.ends_with(".claude-web.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn recognizes_only_managed_artifact_names() {
        assert!(is_managed_export_artifact(Path::new(
            "conversation-abc.claude-web.json"
        )));
        assert!(!is_managed_export_artifact(Path::new("conversations.json")));
    }

    #[test]
    fn reimport_upserts_without_removing_absent_conversations() {
        let temporary = TempDir::new().unwrap();
        let source = temporary
            .path()
            .join("export.json");
        let managed = temporary
            .path()
            .join("managed");
        std::fs::write(
            &source,
            r#"[{"uuid":"one","chat_messages":[]},{"uuid":"two","chat_messages":[]}]"#,
        )
        .unwrap();
        assert_eq!(
            super::super::claude_export_parser::import_export_file(&source, &managed)
                .unwrap()
                .len(),
            2,
        );

        std::fs::write(
            &source,
            r#"[{"uuid":"one","name":"updated","chat_messages":[]}]"#,
        )
        .unwrap();
        assert_eq!(
            super::super::claude_export_parser::import_export_file(&source, &managed)
                .unwrap()
                .len(),
            1,
        );
        assert!(
            managed
                .join("conversation-one.claude-web.json")
                .exists()
        );
        assert!(
            managed
                .join("conversation-two.claude-web.json")
                .exists()
        );
    }

    #[cfg(unix)]
    #[test]
    fn managed_directories_and_artifacts_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let temporary = TempDir::new().unwrap();
        let source = temporary
            .path()
            .join("export.json");
        let managed = temporary
            .path()
            .join("managed");
        std::fs::write(&source, r#"[{"uuid":"one","chat_messages":[]}]"#).unwrap();
        let artifacts =
            super::super::claude_export_parser::import_export_file(&source, &managed).unwrap();
        assert_eq!(
            std::fs::metadata(&managed)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&artifacts[0])
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[cfg(unix)]
    #[test]
    fn discovery_skips_absent_root_and_repairs_restored_directory_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let temporary = TempDir::new().unwrap();
        let data_dir = temporary
            .path()
            .join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        // Absent archive must not create managed directories during discovery.
        assert!(
            discover_managed_exports_in(&data_dir)
                .unwrap()
                .is_empty()
        );
        assert!(
            !data_dir
                .join("agent-recall")
                .exists()
        );

        // Import an export, then simulate restoring from backup with broad modes.
        let source = temporary
            .path()
            .join("export.json");
        std::fs::write(&source, r#"[{"uuid":"restored-one","chat_messages":[]}]"#).unwrap();
        let managed = managed_import_dir_in(&data_dir).unwrap();
        let artifacts =
            super::super::claude_export_parser::import_export_file(&source, &managed).unwrap();
        assert_eq!(artifacts.len(), 1);

        let root = data_dir.join("agent-recall");
        let imports = root.join("imports");
        for dir in [&root, &imports, &managed] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::set_permissions(&artifacts[0], std::fs::Permissions::from_mode(0o644)).unwrap();

        let discovered = discover_managed_exports_in(&data_dir).unwrap();
        assert_eq!(discovered, artifacts);

        for dir in [&root, &imports, &managed] {
            assert_eq!(
                std::fs::metadata(dir)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700,
                "expected 0700 on {}",
                dir.display()
            );
        }
    }
}
