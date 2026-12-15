//! Preview, staging and commit of an explicitly approved runtime installation.
//!
//! The preview is a snapshot. Commit revalidates it under the installation lock.

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{LoaderError, Result};
use crate::runtime_bundle::{
    RuntimeBundle, RuntimeFileAction, RuntimeFileChange, VerifiedRuntimeBundle,
};

const CORE: &str = "Mods/gregCore.dll";
const COMPANION: &str = "Plugins/gregPlugin.Companion.dll";
pub(crate) const INSTALL_LOCK: &str = ".greg-runtime-install";
#[cfg(test)]
const LOADER: &str = "MelonLoader/net6/MelonLoader.dll";

pub(crate) fn require_install_unlocked(game_root: &Path) -> Result<()> {
    let lock = game_root.join(INSTALL_LOCK);
    match std::fs::symlink_metadata(&lock) {
        Ok(_) => Err(install_locked_error(&lock)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(crate::error::io_err(error)),
    }
}

pub(crate) struct RuntimeOperation(std::fs::File);

impl Drop for RuntimeOperation {
    fn drop(&mut self) {
        // Release immediately even if a concurrent fork briefly inherited the descriptor.
        let _ = self.0.unlock();
    }
}

pub(crate) fn acquire_runtime_operation(game_root: &Path) -> Result<RuntimeOperation> {
    let path = game_root.join(".greg-runtime-operation");
    crate::sync::validate_managed_path(&path)?;
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(crate::error::io_err)?;
    handle.try_lock().map_err(|error| {
        LoaderError::Other(format!(
            "runtime operation lock at {}: {error}",
            path.display()
        ))
    })?;
    Ok(RuntimeOperation(handle))
}

fn require_game_stopped(game_root: &Path) -> Result<()> {
    let installed = crate::launch::GAME_EXE_NAMES
        .iter()
        .any(|name| game_root.join(name).is_file())
        || game_root.join("Data Center.app").is_dir()
        || game_root.join("DataCenter.app").is_dir();
    if installed && crate::launch::any_game_process_running() {
        return Err(LoaderError::Other(
            "stop the game before changing the runtime".into(),
        ));
    }
    Ok(())
}

fn install_locked_error(lock: &Path) -> LoaderError {
    LoaderError::InvalidArtefact(format!(
        "runtime installation is in progress or requires recovery at {}",
        lock.display()
    ))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeDescriptor<'a> {
    schema_version: u32,
    core_path: &'static str,
    companion_path: &'static str,
    loader_path: &'a str,
    core_sha256: &'a str,
    companion_sha256: &'a str,
    loader_sha256: &'a str,
    startup_hook: bool,
    bundle_version: &'a str,
    loader_version: &'a str,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecoveryJournal {
    schema_version: u32,
    files: Vec<RecoveryFile>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecoveryFile {
    path: String,
    previous_sha256: Option<String>,
    staged_sha256: String,
}

/// File operations required to restore the previous runtime.
#[derive(Debug, PartialEq, Eq)]
pub enum RuntimeRecoveryAction {
    Restore {
        path: String,
        remove_replacement: bool,
    },
    RemoveCreated {
        path: String,
    },
}

/// Check the entire pending journal and its backups without changing the game.
pub fn preview_runtime_recovery(game_root: &Path) -> Result<Vec<RuntimeRecoveryAction>> {
    use crate::runtime_bundle::{allowed_file, valid_digest, validate_path};

    let game_root = game_root.canonicalize().map_err(crate::error::io_err)?;
    let lock = game_root.join(INSTALL_LOCK);
    let path = lock.join("journal-v1.json");
    crate::sync::validate_managed_path(&path)?;
    let invalid = |detail: &str| {
        LoaderError::InvalidArtefact(format!("runtime recovery at {}: {detail}", lock.display()))
    };
    let metadata = std::fs::symlink_metadata(&path).map_err(crate::error::io_err)?;
    if !metadata.is_file() || metadata.len() > 8 * 1024 * 1024 {
        return Err(invalid("invalid journal file"));
    }
    let bytes = std::fs::read(path).map_err(crate::error::io_err)?;
    let journal: RecoveryJournal =
        serde_json::from_slice(&bytes).map_err(|error| invalid(&error.to_string()))?;
    if journal.schema_version != 1 || journal.files.is_empty() {
        return Err(invalid("unsupported or empty journal"));
    }

    let mut seen = std::collections::HashSet::new();
    let mut actions = Vec::new();
    for file in journal.files.into_iter().rev() {
        validate_path(&file.path)?;
        if (!allowed_file(&file.path) && file.path != "UserData/gregModmanager/runtime-v1.json")
            || !seen.insert(file.path.to_ascii_lowercase())
            || !valid_digest(&file.staged_sha256)
            || file
                .previous_sha256
                .as_deref()
                .is_some_and(|hash| !valid_digest(hash))
        {
            return Err(invalid(&format!("invalid entry: {}", file.path)));
        }
        let target = recovery_hash(&game_root.join(&file.path))?;
        let backup = recovery_hash(&lock.join("previous").join(&file.path))?;
        let previous = file.previous_sha256.as_deref();
        let replacement = Some(file.staged_sha256.as_str());
        match (previous, target.as_deref(), backup.as_deref()) {
            (prior, current, None) if prior == current => {}
            (Some(prior), current, Some(saved)) if prior == saved && current == previous => {}
            (Some(prior), current, Some(saved))
                if prior == saved && (current.is_none() || current == replacement) =>
            {
                actions.push(RuntimeRecoveryAction::Restore {
                    path: file.path,
                    remove_replacement: current.is_some(),
                });
            }
            (None, current, None) if current == replacement => {
                actions.push(RuntimeRecoveryAction::RemoveCreated { path: file.path });
            }
            _ => return Err(invalid(&format!("unexpected file contents: {}", file.path))),
        }
    }
    Ok(actions)
}

/// Recover an interrupted installation before a desktop launch.
pub fn recover_pending_runtime_install(game_root: &Path) -> Result<Option<PathBuf>> {
    let lock = game_root.join(INSTALL_LOCK);
    match std::fs::symlink_metadata(&lock) {
        Ok(_) => recover_runtime_install(game_root).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(crate::error::io_err(error)),
    }
}

/// Roll back a journaled installation in a stopped game and retain its recovery files.
pub fn recover_runtime_install(game_root: &Path) -> Result<PathBuf> {
    let game_root = game_root.canonicalize().map_err(crate::error::io_err)?;
    let _operation = acquire_runtime_operation(&game_root)?;
    require_game_stopped(&game_root)?;
    let actions = preview_runtime_recovery(&game_root)?;
    let lock = game_root.join(INSTALL_LOCK);
    for action in actions {
        match action {
            RuntimeRecoveryAction::Restore {
                path,
                remove_replacement,
            } => {
                let target = game_root.join(&path);
                let backup = lock.join("previous").join(path);
                crate::sync::validate_managed_path(&target)?;
                crate::sync::validate_managed_path(&backup)?;
                if remove_replacement {
                    std::fs::remove_file(&target).map_err(crate::error::io_err)?;
                }
                std::fs::hard_link(backup, target).map_err(crate::error::io_err)?;
            }
            RuntimeRecoveryAction::RemoveCreated { path } => {
                let target = game_root.join(path);
                crate::sync::validate_managed_path(&target)?;
                std::fs::remove_file(target).map_err(crate::error::io_err)?;
            }
        }
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let retained = game_root.join(format!(
        ".greg-runtime-recovered-{}-{stamp}",
        std::process::id()
    ));
    std::fs::rename(lock, &retained).map_err(crate::error::io_err)?;
    Ok(retained)
}

fn recovery_hash(path: &Path) -> Result<Option<String>> {
    crate::sync::validate_managed_path(path)?;
    match std::fs::symlink_metadata(path) {
        Ok(info) if info.is_file() => crate::managed_runtime::hash_file(path).map(Some),
        Ok(_) => Err(LoaderError::InvalidArtefact(format!(
            "invalid recovery file: {}",
            path.display()
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(crate::error::io_err(error)),
    }
}

/// An installation preview bound to the verified archive used to create it.
///
/// Its paths and descriptor must be revalidated under a secure transaction
/// before writing anything; this type grants no authorization to install.
pub struct RuntimeInstallPlan {
    bundle: VerifiedRuntimeBundle,
    game_root: PathBuf,
    changes: Vec<RuntimeFileChange>,
    previous_hashes: Vec<Option<String>>,
    descriptor: Vec<u8>,
    archive_sha256: String,
}

impl RuntimeInstallPlan {
    pub fn prepare(bundle: VerifiedRuntimeBundle, game_root: &Path) -> Result<Self> {
        let game_root = game_root.canonicalize().map_err(crate::error::io_err)?;
        let changes = bundle.preview(&game_root)?;
        let previous_hashes = snapshot_hashes(&game_root, &changes)?;
        let descriptor = descriptor(bundle.manifest())?;
        let archive_sha256 = hex::encode(Sha256::digest(bundle.archive()));
        Ok(Self {
            bundle,
            game_root,
            changes,
            previous_hashes,
            descriptor,
            archive_sha256,
        })
    }

    pub fn bundle(&self) -> &VerifiedRuntimeBundle {
        &self.bundle
    }

    pub fn changes(&self) -> &[RuntimeFileChange] {
        &self.changes
    }

    pub fn game_root(&self) -> &Path {
        &self.game_root
    }

    pub fn descriptor(&self) -> &[u8] {
        &self.descriptor
    }

    pub fn archive_sha256(&self) -> &str {
        &self.archive_sha256
    }

    /// Reject changes to a reviewed destination before preparing its payload.
    pub fn revalidate(&self) -> Result<()> {
        let current = self.bundle.preview(&self.game_root)?;
        if current != self.changes
            || snapshot_hashes(&self.game_root, &current)? != self.previous_hashes
        {
            return Err(LoaderError::InvalidArtefact(
                "runtime destination changed after the installation preview".into(),
            ));
        }
        Ok(())
    }

    /// Materialize the verified payload and descriptor in a new directory outside the game.
    pub fn stage_in(&self, destination: &Path) -> Result<()> {
        self.revalidate()?;
        let name = destination.file_name().ok_or_else(|| {
            LoaderError::InvalidArtefact("invalid runtime staging directory".into())
        })?;
        let parent = destination
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let parent = parent.canonicalize().map_err(crate::error::io_err)?;
        if parent.starts_with(&self.game_root) {
            return Err(LoaderError::InvalidArtefact(
                "runtime staging directory must be outside the game directory".into(),
            ));
        }
        let destination = parent.join(name);
        std::fs::create_dir(&destination).map_err(crate::error::io_err)?;
        if let Err(error) = self.stage_files(&destination) {
            std::fs::remove_dir_all(&destination).map_err(crate::error::io_err)?;
            return Err(error);
        }
        Ok(())
    }

    /// Apply a reviewed plan to a stopped game and return the retained backup directory.
    pub fn commit(self) -> Result<PathBuf> {
        self.commit_with(|_| Ok(()))
    }

    pub(crate) fn commit_with(&self, before_file: impl Fn(&str) -> Result<()>) -> Result<PathBuf> {
        self.commit_transaction(|| {}, before_file)
    }

    pub(crate) fn commit_transaction(
        &self,
        after_stage: impl FnOnce(),
        before_file: impl Fn(&str) -> Result<()>,
    ) -> Result<PathBuf> {
        if self
            .game_root
            .canonicalize()
            .map_err(crate::error::io_err)?
            != self.game_root
        {
            return Err(LoaderError::InvalidArtefact(
                "runtime game root changed".into(),
            ));
        }
        let _operation = acquire_runtime_operation(&self.game_root)?;
        require_game_stopped(&self.game_root)?;
        require_install_unlocked(&self.game_root)?;
        let lock = self.game_root.join(INSTALL_LOCK);
        let staged = lock.join("staged");
        let backup = lock.join("previous");
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let retained = self.game_root.join(format!(
            ".greg-runtime-backup-{}-{stamp}",
            std::process::id()
        ));
        let preparation = self.game_root.join(format!(
            ".greg-runtime-preparing-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir(&preparation).map_err(crate::error::io_err)?;
        let prepare = (|| {
            self.revalidate()?;
            let payload = preparation.join("staged");
            self.stage_files(&payload)?;
            after_stage();
            std::fs::create_dir(preparation.join("previous")).map_err(crate::error::io_err)?;
            self.revalidate()?;
            let mut files = Vec::with_capacity(self.changes.len());
            for (change, previous_hash) in self.changes.iter().zip(&self.previous_hashes) {
                files.push(RecoveryFile {
                    path: change.path.clone(),
                    previous_sha256: previous_hash.clone(),
                    staged_sha256: crate::managed_runtime::hash_file(&payload.join(&change.path))?,
                });
            }
            let journal = RecoveryJournal {
                schema_version: 1,
                files,
            };
            let mut output = create_staged_file(&preparation.join("journal-v1.json"))?;
            serde_json::to_writer(&mut output, &journal)
                .map_err(|error| LoaderError::Other(error.to_string()))?;
            output.sync_all().map_err(crate::error::io_err)?;
            drop(output);
            std::fs::rename(&preparation, &lock).map_err(crate::error::io_err)?;
            Ok(journal)
        })();
        let journal = match prepare {
            Ok(journal) => journal,
            Err(error) => {
                std::fs::remove_dir_all(&preparation).map_err(crate::error::io_err)?;
                return Err(error);
            }
        };
        let mut installed = Vec::new();
        let mut replaced = Vec::new();
        let mut created_dirs = Vec::new();
        let result = (|| {
            for (change, file) in self.changes.iter().zip(journal.files) {
                before_file(&change.path)?;
                let target = self.game_root.join(&change.path);
                crate::sync::validate_managed_path(&target)?;
                create_target_parents(target.parent().unwrap(), &mut created_dirs)?;
                if change.action == RuntimeFileAction::Replace {
                    if Some(crate::managed_runtime::hash_file(&target)?.as_str())
                        != file.previous_sha256.as_deref()
                    {
                        return Err(LoaderError::InvalidArtefact(format!(
                            "runtime destination changed during installation: {}",
                            change.path
                        )));
                    }
                    let saved = backup.join(&change.path);
                    std::fs::create_dir_all(saved.parent().unwrap())
                        .map_err(crate::error::io_err)?;
                    std::fs::rename(&target, &saved).map_err(crate::error::io_err)?;
                    replaced.push((target.clone(), saved));
                }
                let source = staged.join(&change.path);
                std::fs::hard_link(source, &target).map_err(crate::error::io_err)?;
                installed.push((target, file.staged_sha256));
            }
            std::fs::remove_dir_all(&staged).map_err(crate::error::io_err)?;
            std::fs::rename(&lock, &retained).map_err(crate::error::io_err)?;
            Ok(())
        })();
        if let Err(error) = result {
            let mut rollback_errors = Vec::new();
            for (target, expected_hash) in installed.iter().rev() {
                let rollback = (|| {
                    crate::sync::validate_managed_path(target)?;
                    if crate::managed_runtime::hash_file(target)? != *expected_hash {
                        return Err(LoaderError::InvalidArtefact(
                            "installed file changed before rollback".into(),
                        ));
                    }
                    std::fs::remove_file(target).map_err(crate::error::io_err)
                })();
                if let Err(failure) = rollback {
                    rollback_errors.push(format!("{}: {failure}", target.display()));
                }
            }
            for (target, saved) in replaced.iter().rev() {
                let restore = crate::sync::validate_managed_path(target)
                    .and_then(|()| std::fs::hard_link(saved, target).map_err(crate::error::io_err));
                if let Err(failure) = restore {
                    rollback_errors.push(format!("{}: {failure}", target.display()));
                }
            }
            for directory in created_dirs.iter().rev() {
                if let Err(failure) = std::fs::remove_dir(directory) {
                    if failure.kind() != std::io::ErrorKind::DirectoryNotEmpty {
                        rollback_errors.push(format!("{}: {failure}", directory.display()));
                    }
                }
            }
            if !rollback_errors.is_empty() {
                return Err(LoaderError::Other(format!(
                    "{error}; runtime rollback incomplete; recovery files retained at {}: {}",
                    lock.display(),
                    rollback_errors.join("; ")
                )));
            }
            std::fs::remove_dir_all(&lock).map_err(crate::error::io_err)?;
            return Err(error);
        }
        Ok(retained)
    }

    fn stage_files(&self, destination: &Path) -> Result<()> {
        let mut archive = zip::ZipArchive::new(Cursor::new(self.bundle.archive()))
            .map_err(|error| LoaderError::InvalidArtefact(error.to_string()))?;
        for file in &self.bundle.manifest().files {
            let mut input = archive
                .by_name(&file.path)
                .map_err(|error| LoaderError::InvalidArtefact(error.to_string()))?;
            let mut output = create_staged_file(&destination.join(&file.path))?;
            std::io::copy(&mut input, &mut output).map_err(crate::error::io_err)?;
        }
        create_staged_file(&destination.join("UserData/gregModmanager/runtime-v1.json"))?
            .write_all(self.descriptor())
            .map_err(crate::error::io_err)?;
        Ok(())
    }
}

fn create_target_parents(path: &Path, created: &mut Vec<PathBuf>) -> Result<()> {
    let mut missing = Vec::new();
    let mut current = path;
    while !current.is_dir() {
        missing.push(current);
        current = current.parent().ok_or_else(|| {
            LoaderError::InvalidArtefact("runtime destination has no existing ancestor".into())
        })?;
    }
    for directory in missing.into_iter().rev() {
        std::fs::create_dir(directory).map_err(crate::error::io_err)?;
        created.push(directory.to_path_buf());
    }
    Ok(())
}

fn snapshot_hashes(root: &Path, changes: &[RuntimeFileChange]) -> Result<Vec<Option<String>>> {
    changes
        .iter()
        .map(|change| match change.action {
            RuntimeFileAction::Create => Ok(None),
            RuntimeFileAction::Replace => {
                crate::managed_runtime::hash_file(&root.join(&change.path)).map(Some)
            }
        })
        .collect()
}

fn create_staged_file(path: &Path) -> Result<std::fs::File> {
    let parent = path.parent().expect("verified staging path has a parent");
    crate::sync::validate_managed_path(parent)?;
    std::fs::create_dir_all(parent).map_err(crate::error::io_err)?;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(crate::error::io_err)
}

fn descriptor(bundle: &RuntimeBundle) -> Result<Vec<u8>> {
    fn hash<'a>(bundle: &'a RuntimeBundle, path: &str) -> Result<&'a str> {
        let mut files = bundle.files.iter().filter(|file| file.path == path);
        let file = files.next().ok_or_else(|| {
            LoaderError::InvalidArtefact(format!("runtime bundle is missing {path}"))
        })?;
        if files.next().is_some()
            || file.sha256.len() != 64
            || !file.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(LoaderError::InvalidArtefact(format!(
                "runtime bundle has an invalid entry for {path}"
            )));
        }
        Ok(&file.sha256)
    }

    let loader = bundle.profile_loader()?;
    serde_json::to_vec_pretty(&RuntimeDescriptor {
        schema_version: 1,
        core_path: CORE,
        companion_path: COMPANION,
        loader_path: &loader.path,
        core_sha256: hash(bundle, CORE)?,
        companion_sha256: hash(bundle, COMPANION)?,
        loader_sha256: hash(bundle, &loader.path)?,
        startup_hook: true,
        bundle_version: &bundle.bundle_version,
        loader_version: &bundle.loader_version,
    })
    .map_err(crate::error::json_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime_bundle::RuntimeBundleFile;

    #[test]
    fn recovery_preview_classifies_partial_commit_and_preserves_user_changes() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "greg-runtime-recovery-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let game = root.as_path();
        let lock = game.join(INSTALL_LOCK);
        std::fs::create_dir_all(lock.join("previous")).unwrap();
        std::fs::create_dir(game.join("Mods")).unwrap();
        std::fs::write(game.join("Mods/gregCore.dll"), b"new").unwrap();
        std::fs::write(lock.join("previous/version.dll"), b"old").unwrap();
        let old = hex::encode(Sha256::digest(b"old"));
        let new = hex::encode(Sha256::digest(b"new"));
        let journal = serde_json::json!({
            "schemaVersion": 1,
            "files": [
                {"path": "version.dll", "previousSha256": old, "stagedSha256": new},
                {"path": "Mods/gregCore.dll", "previousSha256": null, "stagedSha256": new}
            ]
        });
        let path = lock.join("journal-v1.json");
        std::fs::write(&path, journal.to_string()).unwrap();

        assert_eq!(
            preview_runtime_recovery(game).unwrap(),
            vec![
                RuntimeRecoveryAction::RemoveCreated {
                    path: "Mods/gregCore.dll".into()
                },
                RuntimeRecoveryAction::Restore {
                    path: "version.dll".into(),
                    remove_replacement: false,
                },
            ]
        );
        assert!(!game.join("version.dll").exists());
        std::fs::write(game.join("version.dll"), b"new").unwrap();
        assert_eq!(
            preview_runtime_recovery(game).unwrap().last(),
            Some(&RuntimeRecoveryAction::Restore {
                path: "version.dll".into(),
                remove_replacement: true,
            })
        );
        std::fs::write(game.join("version.dll"), b"user replacement").unwrap();
        assert!(preview_runtime_recovery(game).is_err());
        assert_eq!(
            std::fs::read(game.join("version.dll")).unwrap(),
            b"user replacement"
        );

        let mut corrupt = journal.clone();
        corrupt["files"][1]["path"] = "../outside.dll".into();
        std::fs::write(&path, corrupt.to_string()).unwrap();
        assert!(preview_runtime_recovery(game)
            .unwrap_err()
            .to_string()
            .contains("unsafe"));

        std::fs::write(path, journal.to_string()).unwrap();
        std::fs::write(game.join("version.dll"), b"new").unwrap();
        let guard = acquire_runtime_operation(game).unwrap();
        assert!(recover_runtime_install(game).is_err());
        assert_eq!(std::fs::read(game.join("version.dll")).unwrap(), b"new");
        drop(guard);

        let retained = recover_pending_runtime_install(game).unwrap().unwrap();
        assert_eq!(std::fs::read(game.join("version.dll")).unwrap(), b"old");
        assert!(!game.join("Mods/gregCore.dll").exists());
        assert!(!lock.exists());
        assert!(recover_pending_runtime_install(game).unwrap().is_none());
        assert!(retained.join("journal-v1.json").is_file());
        std::fs::remove_dir_all(root).unwrap();
    }

    fn sample() -> RuntimeBundle {
        RuntimeBundle {
            schema_version: 1,
            bundle_version: "1.2.3".into(),
            loader_version: "0.7.3".into(),
            platform: "win-x64".into(),
            files: [CORE, COMPANION, LOADER]
                .into_iter()
                .enumerate()
                .map(|(i, path)| RuntimeBundleFile {
                    path: path.into(),
                    sha256: format!("{i:064x}"),
                })
                .collect(),
        }
    }

    #[test]
    fn descriptor_contains_exact_reviewed_artifact_hashes() {
        let bundle = sample();
        let json: serde_json::Value =
            serde_json::from_slice(&descriptor(&bundle).unwrap()).unwrap();
        assert_eq!(json["schemaVersion"], 1);
        assert_eq!(json["corePath"], CORE);
        assert_eq!(json["coreSha256"], bundle.files[0].sha256);
        assert_eq!(json["companionPath"], COMPANION);
        assert_eq!(json["companionSha256"], bundle.files[1].sha256);
        assert_eq!(json["loaderPath"], LOADER);
        assert_eq!(json["loaderSha256"], bundle.files[2].sha256);
        assert_eq!(json["startupHook"], true);
        assert_eq!(json["bundleVersion"], "1.2.3");
    }

    #[test]
    fn descriptor_rejects_missing_duplicate_or_invalid_hashes() {
        let mut bundle = sample();
        bundle.files.pop();
        assert!(descriptor(&bundle).is_err());
        bundle = sample();
        bundle.files.push(bundle.files[0].clone());
        assert!(descriptor(&bundle).is_err());
        bundle = sample();
        bundle.files[0].sha256 = "not a hash".into();
        assert!(descriptor(&bundle).is_err());
    }

    #[test]
    fn descriptor_binds_the_modern_loader_path_and_hash() {
        let mut bundle = sample();
        bundle.files[2].path = "MelonLoader/net10.0/MelonLoader.dll".into();
        let json: serde_json::Value =
            serde_json::from_slice(&descriptor(&bundle).unwrap()).unwrap();
        assert_eq!(json["loaderPath"], bundle.files[2].path);
        assert_eq!(json["loaderSha256"], bundle.files[2].sha256);
    }
}
