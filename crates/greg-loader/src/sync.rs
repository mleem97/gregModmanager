//! Controlled Workshop imports into the manager-owned workspace.
//!
//! Steam keeps ownership of its download cache. Imports are copied into
//! `GameModding/{Mods,Melons,UserLibs}/{item-id}`; game folders are never targets.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{io_err, LoaderError, Result};
use crate::game::GameAdapterRegistry;
use crate::local_content::{self, LocalContentKind};
use greg_core::models::ProjectContentKind;

const OWNER_FILE: &str = ".greg-managed-item.json";
const MAX_ZIP_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_ZIP_EXPANDED_BYTES: u64 = 2 * MAX_ZIP_BYTES;
const MAX_ZIP_ENTRIES: usize = 4096;
const MAX_ZIP_DIRECTORY_BYTES: u64 = 4 * 1024 * 1024;

/// Outcome of one import operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncOutcome {
    pub success: bool,
    pub path: Option<PathBuf>,
    pub error: Option<String>,
}

impl SyncOutcome {
    pub fn ok(path: PathBuf) -> Self {
        Self {
            success: true,
            path: Some(path),
            error: None,
        }
    }

    pub fn fail(error: impl Into<String>) -> Self {
        Self {
            success: false,
            path: None,
            error: Some(error.into()),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ModTypeMarker {
    #[serde(rename = "modType", default)]
    mod_type: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Ownership {
    schema_version: u32,
    published_file_id: u64,
}

/// Legacy game-tree copying is intentionally disabled. Call
/// [`sync_managed_item`] with the manager base instead.
pub fn sync_item(
    _registry: &GameAdapterRegistry,
    _published_file_id: u64,
    _steam_dir: &Path,
    _game_root: &Path,
) -> SyncOutcome {
    SyncOutcome::fail("direct Workshop installation into the game directory is disabled; import into the manager workspace")
}

/// Legacy game-tree removal is disabled: existing game files require explicit
/// migration/review, never implicit deletion during a workspace import.
pub fn remove_item(
    _registry: &GameAdapterRegistry,
    _published_file_id: u64,
    _game_root: &Path,
) -> bool {
    false
}

/// Imports a downloaded item into an explicitly selected manager base.
///
/// Mirror packages may contain `Mods`, `Plugins`/`Melons`, `UserLibs`, and
/// `UserData`/`ModConfigs`; the latter seed `ModConfigs/{id}` only once so user
/// settings survive Workshop updates. Flat/legacy packages route by modType.
/// Symlinks, special files and paths unsafe on Windows are rejected. Each
/// category is replaced atomically with rollback; unrelated files are untouched.
pub fn sync_managed_item(
    published_file_id: u64,
    steam_dir: &Path,
    manager_base: &Path,
) -> SyncOutcome {
    match import_inner(published_file_id, steam_dir, manager_base) {
        Ok(path) => SyncOutcome::ok(path),
        Err(error) => SyncOutcome::fail(error.to_string()),
    }
}

/// Imports a user-selected file, folder or ZIP into an active managed category.
/// The source stays in place. An enabled or disabled copy with the same name
/// must be removed explicitly before a replacement can be imported.
pub fn import_local_content(root: &Path, kind: LocalContentKind, source: &Path) -> Result<PathBuf> {
    let file_type = std::fs::symlink_metadata(source)
        .map_err(io_err)?
        .file_type();
    validate_entry(source, file_type)?;
    let source_name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let archive = file_type.is_file()
        && source
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
    let name = if archive {
        let stem = source_name.rsplit_once('.').map_or("", |(stem, _)| stem);
        validate_name(stem)?;
        stem
    } else {
        source_name
    };
    if name.starts_with('.')
        || (file_type.is_file() && !archive && !is_supported_local_file(kind, name))
    {
        return Err(LoaderError::InvalidArtefact(format!(
            "unsupported local content: {}",
            source.display()
        )));
    }

    reject_links(root)?;
    let folder = local_content::managed_folder(&root.canonicalize().map_err(io_err)?, kind);
    let source = source.canonicalize().map_err(io_err)?;
    if source.starts_with(&folder) || folder.starts_with(&source) {
        return Err(LoaderError::InvalidArtefact(
            "local content and its managed destination must not overlap".into(),
        ));
    }
    ensure_plain_dir(&folder)?;
    let target = folder.join(name);
    let lock_path = folder.join(".local-import.lock");
    reject_links(&lock_path)?;
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .map_err(io_err)?;
    lock.try_lock()
        .map_err(|error| LoaderError::Io(format!("cannot lock local imports: {error}")))?;
    check_local_destination(&folder, name)?;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let staging = folder.join(format!(".local-import-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&staging).map_err(io_err)?;
    let payload = staging.join(name);
    let result = (|| {
        if file_type.is_dir() || archive {
            if archive {
                unpack_local_zip(&source, &payload)?;
            } else {
                copy_dir(&source, &payload)?;
            }
            if !contains_local_content(&payload, kind)? {
                return Err(LoaderError::InvalidArtefact(format!(
                    "no supported content in {}",
                    source.display()
                )));
            }
            std::fs::File::create_new(payload.join(local_content::LOCAL_FOLDER_MARKER))
                .map_err(io_err)?;
        } else {
            std::fs::copy(&source, &payload).map_err(io_err)?;
        }
        reject_links(&target)?;
        check_local_destination(&folder, name)?;
        std::fs::rename(&payload, &target).map_err(io_err)
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result?;
    Ok(target)
}

fn unpack_local_zip(source: &Path, destination: &Path) -> Result<()> {
    let mut file = std::fs::File::open(source).map_err(io_err)?;
    check_zip_directory(&mut file)?;
    let zip_error = |error| LoaderError::InvalidArtefact(format!("invalid ZIP package: {error}"));
    let mut archive = zip::ZipArchive::new(file).map_err(zip_error)?;
    if archive.len() > MAX_ZIP_ENTRIES
        || archive.has_duplicate_names()
        || archive.has_overlapping_entries().map_err(zip_error)?
    {
        return Err(LoaderError::InvalidArtefact(
            "ZIP package has too many, duplicate or overlapping entries".into(),
        ));
    }

    let mut paths = HashMap::new();
    let mut remaining = MAX_ZIP_EXPANDED_BYTES;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(zip_error)?;
        let name = entry.name().map_err(zip_error)?;
        let directory = entry.is_dir();
        let mode = if directory { 0o040000 } else { 0o100000 };
        if entry.unix_mode().is_some_and(|unix_mode| {
            let kind = unix_mode & 0o170000;
            kind != 0 && kind != mode
        }) {
            return Err(LoaderError::InvalidArtefact(
                "ZIP package contains an unsupported entry type".into(),
            ));
        }
        let target = zip_destination(destination, &name, &mut paths)?;
        let size = entry.size();
        if size > remaining || (directory && size != 0) {
            return Err(LoaderError::InvalidArtefact(
                "ZIP package exceeds its expanded size limit".into(),
            ));
        }
        if directory {
            std::fs::create_dir_all(target).map_err(io_err)?;
        } else {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(io_err)?;
            }
            let mut output = std::fs::File::create_new(target).map_err(io_err)?;
            let written =
                std::io::copy(&mut entry.by_ref().take(size + 1), &mut output).map_err(io_err)?;
            if written != size {
                return Err(LoaderError::InvalidArtefact(
                    "ZIP entry does not match its declared size".into(),
                ));
            }
            remaining -= size;
        }
    }
    Ok(())
}

// ZIP64 end records are unnecessary within these limits. Bound the ZIP32
// central-directory allocation before the ZIP reader parses its entries.
fn check_zip_directory(file: &mut std::fs::File) -> Result<()> {
    const END_RECORD_BYTES: usize = 22;
    let size = file.metadata().map_err(io_err)?.len();
    if size > MAX_ZIP_BYTES {
        return Err(LoaderError::InvalidArtefact(
            "ZIP package is too large".into(),
        ));
    }
    let tail_size = size.min((END_RECORD_BYTES + u16::MAX as usize) as u64);
    file.seek(SeekFrom::End(-(tail_size as i64)))
        .map_err(io_err)?;
    let mut tail = vec![0; tail_size as usize];
    file.read_exact(&mut tail).map_err(io_err)?;
    let invalid = || LoaderError::InvalidArtefact("invalid or oversized ZIP directory".into());
    let index = tail
        .windows(END_RECORD_BYTES)
        .rposition(|record| record.starts_with(b"PK\x05\x06"))
        .ok_or_else(invalid)?;
    let end = &tail[index..index + END_RECORD_BYTES];
    let count = u16::from_le_bytes([end[10], end[11]]) as usize;
    let directory_size = u32::from_le_bytes(end[12..16].try_into().unwrap()) as u64;
    let directory_offset = u32::from_le_bytes(end[16..20].try_into().unwrap()) as u64;
    if count == u16::MAX as usize
        || directory_size == u32::MAX as u64
        || directory_offset == u32::MAX as u64
    {
        return Err(LoaderError::InvalidArtefact(
            "ZIP64 package metadata is unsupported".into(),
        ));
    }
    let comment_size = u16::from_le_bytes([end[20], end[21]]) as usize;
    if end[4..8] != [0; 4]
        || end[8..10] != end[10..12]
        || count == 0
        || count > MAX_ZIP_ENTRIES
        || directory_size > MAX_ZIP_DIRECTORY_BYTES
        || directory_offset + directory_size != size - tail_size + index as u64
        || index + END_RECORD_BYTES + comment_size != tail.len()
    {
        return Err(invalid());
    }
    file.seek(SeekFrom::Start(directory_offset))
        .map_err(io_err)?;
    let mut signature = [0; 4];
    file.read_exact(&mut signature).map_err(io_err)?;
    if signature != *b"PK\x01\x02" {
        return Err(invalid());
    }
    Ok(())
}

fn zip_destination(
    destination: &Path,
    name: &str,
    paths: &mut HashMap<String, (String, bool)>,
) -> Result<PathBuf> {
    let name = name.strip_suffix('/').unwrap_or(name);
    if name.len() > 512 || name.bytes().filter(|byte| *byte == b'/').count() >= 32 {
        return Err(LoaderError::InvalidArtefact(
            "ZIP entry path is too long".into(),
        ));
    }
    let mut target = destination.to_path_buf();
    let mut prefix_len = 0;
    for component in name.split('/') {
        validate_name(component)?;
        target.push(component);
        prefix_len += component.len();
        let prefix = &name[..prefix_len];
        let explicit = prefix_len == name.len();
        let (spelling, seen) = paths
            .entry(prefix.to_lowercase())
            .or_insert_with(|| (prefix.to_owned(), false));
        if spelling != prefix || (*seen && explicit) {
            return Err(LoaderError::InvalidArtefact(
                "ZIP package contains duplicate or case-colliding paths".into(),
            ));
        }
        *seen |= explicit;
        prefix_len += 1;
    }
    Ok(target)
}

fn is_supported_local_file(kind: LocalContentKind, name: &str) -> bool {
    kind == LocalContentKind::Libs
        || local_content::without_disabled_suffix(name)
            .rsplit_once('.')
            .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("dll"))
}

fn check_local_destination(folder: &Path, name: &str) -> Result<()> {
    let active_name = local_content::without_disabled_suffix(name).to_lowercase();
    for entry in std::fs::read_dir(folder).map_err(io_err)? {
        let entry = entry.map_err(io_err)?;
        let entry_name = entry.file_name();
        if local_content::without_disabled_suffix(&entry_name.to_string_lossy()).to_lowercase()
            == active_name
        {
            return Err(LoaderError::InvalidArtefact(format!(
                "managed content already exists: {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

fn contains_local_content(folder: &Path, kind: LocalContentKind) -> Result<bool> {
    let entries = walkdir::WalkDir::new(folder)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            entry.depth() == 0 || !entry.file_name().to_string_lossy().starts_with('.')
        });
    for entry in entries {
        let entry = entry.map_err(|error| LoaderError::InvalidArtefact(error.to_string()))?;
        let name = entry.file_name().to_string_lossy();
        if entry.file_type().is_file()
            && (is_supported_local_file(kind, &name)
                || kind == LocalContentKind::Mods && name == "config.json")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn import_inner(id: u64, source: &Path, base: &Path) -> Result<PathBuf> {
    if id == 0 {
        return Err(LoaderError::InvalidArtefact(
            "Workshop item ID must be nonzero".into(),
        ));
    }
    reject_links(source)?;
    if !source.is_dir() {
        return Err(LoaderError::InvalidArtefact(
            "download folder is missing".into(),
        ));
    }
    // A mistakenly supplied game root must never become a managed target.
    if base.join("Data Center_Data").exists()
        || base.join("MelonLoader").exists()
        || crate::launch::GAME_EXE_NAMES
            .iter()
            .any(|name| base.join(name).exists())
    {
        return Err(LoaderError::InvalidArtefact(
            "manager base points to a game installation".into(),
        ));
    }
    ensure_plain_dir(base)?;
    let base = base.canonicalize().map_err(io_err)?;
    let source = source.canonicalize().map_err(io_err)?;
    if source.starts_with(&base) || base.starts_with(&source) {
        return Err(LoaderError::InvalidArtefact(
            "Workshop source and manager base must not overlap".into(),
        ));
    }
    let managed = base.join("GameModding");
    ensure_plain_dir(&managed)?;
    let _lock = ImportLock::acquire(managed.join(format!(".workshop-{id}.lock")))?;
    let plans = import_plan(&source)?;
    let categories = ["Mods", "Melons", "UserLibs"];
    let has_enabled = categories.iter().any(|folder|
        owned_by(&managed.join(folder).join(id.to_string()), id));
    let inherit_disabled = !has_enabled && categories.iter().any(|folder|
        owned_by(&managed.join(folder).join(format!("{id}.disabled")), id));
    // Preflight every destination before replacing any category. A conflict in
    // an auxiliary library package must not partially update the mod package.
    for (folder, _, seed_only) in &plans {
        let category = if *seed_only {
            base.join(folder)
        } else {
            managed.join(folder)
        };
        let dest = package_destination(&category, id, !*seed_only && inherit_disabled);
        reject_links(&dest)?;
        if !seed_only && dest.exists() && !owned_by(&dest, id) {
            return Err(LoaderError::InvalidArtefact(format!(
                "destination is not owned by this Workshop item: {}",
                dest.display()
            )));
        }
    }
    let mut obsolete = Vec::new();
    for folder in ["Mods", "Melons", "UserLibs"] {
        if plans.iter().any(|(planned, _, _)| *planned == folder) {
            continue;
        }
        for name in [id.to_string(), format!("{id}.disabled")] {
            let path = managed.join(folder).join(name);
            if owned_by(&path, id) {
                obsolete.push(path);
            }
        }
    }
    let mut retired = Vec::new();
    let mut primary = None;
    let mut changed = Vec::new();
    let result = (|| {
        for (folder, src, seed_only) in plans {
            let category = if seed_only { base.join(folder) } else { managed.join(folder) };
            ensure_plain_dir(&category)?;
            let dest = package_destination(&category, id, !seed_only && inherit_disabled);
            if seed_only && dest.exists() {
                reject_links(&dest)?;
                continue;
            }
            if let Some(change) = replace_package(id, &src, &dest)? {
                changed.push(change);
            }
            if !seed_only && primary.is_none() {
                primary = Some(dest);
            }
        }
        for path in obsolete {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
            let backup = managed.join(format!(".workshop-obsolete-{id}-{}-{nonce}-{}", std::process::id(), retired.len()));
            std::fs::rename(&path, &backup).map_err(io_err)?;
            retired.push((path, backup));
        }
        primary.ok_or_else(|| LoaderError::InvalidArtefact("package contains no loadable content".into()))
    })();
    if let Err(error) = &result {
        let mut failures = Vec::new();
        for (dest, backup) in retired.into_iter().rev() {
            if let Err(restore_error) = std::fs::rename(&backup, &dest) {
                failures.push(format!("{} (backup {}): {restore_error}", dest.display(), backup.display()));
            }
        }
        for (dest, backup) in changed.into_iter().rev() {
            let restore = std::fs::remove_dir_all(&dest).and_then(|()| match &backup {
                Some(path) => std::fs::rename(path, &dest),
                None => Ok(()),
            });
            if let Err(restore_error) = restore {
                failures.push(format!("{} (backup {backup:?}): {restore_error}", dest.display()));
            }
        }
        if !failures.is_empty() {
            return Err(LoaderError::Other(format!("{error}; incomplete Workshop rollback: {}", failures.join(", "))));
        }
    } else {
        changed.extend(retired.into_iter().map(|(dest, backup)| (dest, Some(backup))));
        for (_, backup) in changed {
            if let Some(path) = backup {
                std::fs::remove_dir_all(&path).map_err(|error| LoaderError::Other(format!(
                    "Workshop import committed; could not remove backup {}: {error}", path.display()
                )))?;
            }
        }
    }
    result
}

fn package_destination(category: &Path, id: u64, inherit_disabled: bool) -> PathBuf {
    let enabled = category.join(id.to_string());
    let disabled = category.join(format!("{id}.disabled"));
    if !enabled.exists() && (disabled.exists() || inherit_disabled) {
        disabled
    } else {
        enabled
    }
}

fn import_plan(source: &Path) -> Result<Vec<(&'static str, PathBuf, bool)>> {
    // Validate the complete source before changing any existing package.
    let mut portable_paths = std::collections::HashSet::new();
    for entry in walkdir::WalkDir::new(source).follow_links(false) {
        let entry = entry.map_err(|e| LoaderError::InvalidArtefact(e.to_string()))?;
        validate_entry(entry.path(), entry.file_type())?;
        let relative = entry
            .path()
            .strip_prefix(source)
            .map_err(|e| LoaderError::Other(e.to_string()))?;
        if !portable_paths.insert(relative.to_string_lossy().to_lowercase()) {
            return Err(LoaderError::InvalidArtefact(
                "case-colliding package paths are not portable".into(),
            ));
        }
    }
    let content = source.join("content");
    let payload = if content.is_dir() {
        content
    } else {
        source.to_path_buf()
    };
    let mirrors = [
        ("Mods", "Mods", false),
        ("Plugins", "Melons", false),
        ("Melons", "Melons", false),
        ("UserLibs", "UserLibs", false),
        ("UserData", "ModConfigs", true),
        ("ModConfigs", "ModConfigs", true),
    ];
    let mut plan = Vec::new();
    for (input, output, seed) in mirrors {
        let path = payload.join(input);
        if !path.is_dir() {
            continue;
        }
        if plan.iter().any(|(existing, _, _)| *existing == output) {
            return Err(LoaderError::InvalidArtefact(format!(
                "ambiguous package folders targeting {output}"
            )));
        }
        plan.push((output, path, seed));
    }
    if !plan.is_empty() {
        if plan.iter().all(|(_, _, seed)| *seed) {
            return Err(LoaderError::InvalidArtefact(
                "config-only Workshop package has no loadable content".into(),
            ));
        }
        return Ok(plan);
    }
    let marker = source.join("greg-modmanager.meta.json");
    let kind = if marker.is_file() {
        let value: ModTypeMarker =
            serde_json::from_str(&std::fs::read_to_string(marker).map_err(io_err)?)
                .map_err(crate::error::json_err)?;
        match value.mod_type.as_deref() {
            Some(value) => ProjectContentKind::parse(value).ok_or_else(|| {
                LoaderError::InvalidArtefact(format!("unsupported modType: {value}"))
            })?,
            None => ProjectContentKind::PlacableObject,
        }
    } else {
        ProjectContentKind::PlacableObject
    };
    let folder = kind.installation_dir();
    Ok(vec![(folder, payload, false)])
}

/// Rejects symlinked managed paths and parents before a managed operation.
pub fn validate_managed_path(path: &Path) -> Result<()> {
    reject_links(path)
}

fn reject_links(path: &Path) -> Result<()> {
    for parent in path.ancestors() {
        if let Ok(meta) = std::fs::symlink_metadata(parent) {
            if meta.file_type().is_symlink() {
                return Err(LoaderError::InvalidArtefact(format!(
                    "symbolic link is not allowed: {}",
                    parent.display()
                )));
            }
        }
    }
    Ok(())
}

fn ensure_plain_dir(path: &Path) -> Result<()> {
    reject_links(path)?;
    std::fs::create_dir_all(path).map_err(io_err)
}

fn validate_entry(path: &Path, kind: std::fs::FileType) -> Result<()> {
    if kind.is_symlink() || !(kind.is_file() || kind.is_dir()) {
        return Err(LoaderError::InvalidArtefact(format!(
            "unsupported filesystem entry: {}",
            path.display()
        )));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| LoaderError::InvalidArtefact("non-Unicode package path".into()))?;
    validate_name(name)
}

fn validate_name(name: &str) -> Result<()> {
    let windows_stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let reserved_device = matches!(
        windows_stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || windows_stem
        .strip_prefix("COM")
        .or_else(|| windows_stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    if name.is_empty()
        || name.len() > 255
        || name.eq_ignore_ascii_case(OWNER_FILE)
        || name.eq_ignore_ascii_case(local_content::LOCAL_FOLDER_MARKER)
        || name.contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
        || name.ends_with(['.', ' '])
        || reserved_device
        || name.chars().any(char::is_control)
    {
        return Err(LoaderError::InvalidArtefact(format!(
            "unsafe package path component: {name:?}"
        )));
    }
    Ok(())
}

/// Identify an installed Workshop member by its package directory and ownership record.
pub fn workshop_item_for_file(managed: &Path, file: &Path) -> Option<u64> {
    let relative = file.strip_prefix(managed).ok()?;
    let mut parts = relative.iter();
    let category = parts.next()?.to_str()?;
    if !["Mods", "Melons", "UserLibs"].iter().any(|name| category.eq_ignore_ascii_case(name)) {
        return None;
    }
    let folder = parts.next()?.to_str()?;
    parts.next()?;
    let id = local_content::without_disabled_suffix(folder).parse::<u64>().ok()?;
    let package = managed.join(category).join(folder);
    (id != 0 && owned_by(&package, id)).then_some(id)
}

/// Toggle one imported Workshop category using the same rename operation as the UI.
pub fn set_workshop_category_enabled(base: &Path, id: u64, category: &str, enabled: bool) -> Result<PathBuf> {
    toggle_workshop_category(&base.join("GameModding"), id, category, enabled)
}

pub(crate) fn toggle_workshop_category(managed: &Path, id: u64, category: &str, enabled: bool) -> Result<PathBuf> {
    if id == 0 || !matches!(category, "Mods" | "Melons" | "UserLibs") {
        return Err(LoaderError::InvalidArtefact("invalid Workshop item or category".into()));
    }
    validate_managed_path(managed)?;
    let marker = managed.join(format!(".workshop-{id}.lock"));
    let _lock = lock_workshop_item(&marker)?;
    if marker.try_exists().map_err(io_err)? {
        return Err(LoaderError::Other("unfinished Workshop operation requires review".into()));
    }
    let folder = managed.join(category);
    let active = folder.join(id.to_string());
    let disabled = folder.join(format!("{id}.disabled"));
    validate_managed_path(&active)?;
    validate_managed_path(&disabled)?;
    let (path, was_enabled) = match (active.is_dir(), disabled.is_dir()) {
        (true, false) => (active, true),
        (false, true) => (disabled, false),
        _ => return Err(LoaderError::InvalidArtefact("missing or ambiguous Workshop package".into())),
    };
    if !owned_by(&path, id) {
        return Err(LoaderError::InvalidArtefact("Workshop ownership record does not match".into()));
    }
    local_content::rename_enabled_entry(&local_content::LocalContentEntry {
        name: id.to_string(), detail: String::new(), enabled: was_enabled, path,
    }, enabled)
}

pub(crate) fn is_workshop_package(path: &Path) -> bool {
    workshop_package_id(path).is_some()
}

pub(crate) fn workshop_package_id(path: &Path) -> Option<u64> {
    path.file_name().and_then(|name| name.to_str())
        .and_then(|name| local_content::without_disabled_suffix(name).parse::<u64>().ok())
        .filter(|id| *id != 0 && owned_by(path, *id))
}

fn owned_by(path: &Path, id: u64) -> bool {
    reject_links(&path.join(OWNER_FILE)).is_ok()
        && std::fs::read(path.join(OWNER_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Ownership>(&bytes).ok())
            .is_some_and(|owner| owner.schema_version == 1 && owner.published_file_id == id)
}

fn replace_package(id: u64, source: &Path, dest: &Path) -> Result<Option<(PathBuf, Option<PathBuf>)>> {
    reject_links(dest)?;
    if dest.exists() && !owned_by(dest, id) {
        return Err(LoaderError::InvalidArtefact(format!(
            "destination is not owned by this Workshop item: {}",
            dest.display()
        )));
    }
    if dest.is_dir() && trees_equal(source, dest)? {
        return Ok(None);
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let staging = dest.with_file_name(format!(".{id}.stage-{}-{nonce}", std::process::id()));
    let backup = dest.with_file_name(format!(".{id}.backup-{}-{nonce}", std::process::id()));
    let result = (|| {
        std::fs::create_dir(&staging).map_err(io_err)?;
        copy_dir(source, &staging)?;
        preserve_disabled_files(dest, &staging)?;
        let owner = serde_json::to_vec(&Ownership {
            schema_version: 1,
            published_file_id: id,
        })
        .map_err(crate::error::json_err)?;
        std::fs::write(staging.join(OWNER_FILE), owner).map_err(io_err)?;
        if dest.exists() {
            std::fs::rename(dest, &backup).map_err(io_err)?;
        }
        if let Err(error) = std::fs::rename(&staging, dest) {
            if backup.exists() {
                std::fs::rename(&backup, dest).map_err(io_err)?;
            }
            return Err(io_err(error));
        }
        let previous = backup.exists().then_some(backup);
        Ok(Some((dest.to_path_buf(), previous)))
    })();
    if staging.exists() {
        let _ = std::fs::remove_dir_all(staging);
    }
    result
}

fn preserve_disabled_files(previous: &Path, staging: &Path) -> Result<()> {
    if !previous.is_dir() {
        return Ok(());
    }
    for entry in walkdir::WalkDir::new(staging).follow_links(false) {
        let entry = entry.map_err(|error| LoaderError::InvalidArtefact(error.to_string()))?;
        if !entry.file_type().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy();
        if !name.to_ascii_lowercase().ends_with(".dll") {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(staging)
            .map_err(|error| LoaderError::Other(error.to_string()))?;
        let previous_disabled = previous
            .join(relative)
            .with_file_name(format!("{name}.disabled"));
        reject_links(&previous_disabled)?;
        if previous_disabled.is_file() {
            let disabled = entry.path().with_file_name(format!("{name}.disabled"));
            if !disabled.exists() {
                std::fs::rename(entry.path(), disabled).map_err(io_err)?;
            }
        }
    }
    Ok(())
}

fn copy_dir(source: &Path, dest: &Path) -> Result<()> {
    let mut portable_paths = std::collections::HashSet::new();
    for entry in walkdir::WalkDir::new(source)
        .follow_root_links(false)
        .follow_links(false)
    {
        let entry = entry.map_err(|e| LoaderError::InvalidArtefact(e.to_string()))?;
        validate_entry(entry.path(), entry.file_type())?;
        let relative = entry
            .path()
            .strip_prefix(source)
            .map_err(|e| LoaderError::Other(e.to_string()))?;
        if !portable_paths.insert(relative.to_string_lossy().to_lowercase()) {
            return Err(LoaderError::InvalidArtefact(
                "case-colliding package paths are not portable".into(),
            ));
        }
        let target = dest.join(relative);
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(target).map_err(io_err)?;
        } else {
            std::fs::copy(entry.path(), target).map_err(io_err)?;
        }
    }
    Ok(())
}

fn trees_equal(source: &Path, dest: &Path) -> Result<bool> {
    let mut source_files = 0;
    for entry in walkdir::WalkDir::new(source).follow_links(false) {
        let entry = entry.map_err(|e| LoaderError::InvalidArtefact(e.to_string()))?;
        let relative = entry
            .path()
            .strip_prefix(source)
            .map_err(|e| LoaderError::Other(e.to_string()))?;
        let mut target = dest.join(relative);
        if !target.exists()
            && entry.file_type().is_file()
            && entry
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
        {
            let disabled = target.with_file_name(format!(
                "{}.disabled",
                target.file_name().unwrap_or_default().to_string_lossy()
            ));
            if disabled.is_file() {
                target = disabled;
            }
        }
        reject_links(&target)?;
        if entry.file_type().is_dir() {
            if !target.is_dir() {
                return Ok(false);
            }
        } else {
            source_files += 1;
            if !files_equal(entry.path(), &target)? {
                return Ok(false);
            }
        }
    }
    let dest_files = walkdir::WalkDir::new(dest)
        .follow_links(false)
        .into_iter()
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| LoaderError::InvalidArtefact(e.to_string()))?;
    if dest_files.iter().any(|e| e.file_type().is_symlink()) {
        return Err(LoaderError::InvalidArtefact(
            "symlink in managed package".into(),
        ));
    }
    Ok(source_files + 1
        == dest_files
            .iter()
            .filter(|e| e.file_type().is_file())
            .count())
}

fn files_equal(source: &Path, dest: &Path) -> Result<bool> {
    if !dest.is_file()
        || std::fs::metadata(source).map_err(io_err)?.len()
            != std::fs::metadata(dest).map_err(io_err)?.len()
    {
        return Ok(false);
    }
    let mut a = std::fs::File::open(source).map_err(io_err)?;
    let mut b = std::fs::File::open(dest).map_err(io_err)?;
    let mut ab = [0; 64 * 1024];
    let mut bb = [0; 64 * 1024];
    loop {
        let n = a.read(&mut ab).map_err(io_err)?;
        b.read_exact(&mut bb[..n]).map_err(io_err)?;
        if ab[..n] != bb[..n] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

// Keep the journal marker for multi-step changes. A category toggle is a
// single rename and only needs the process-scoped lock.
fn lock_workshop_item(marker: &Path) -> Result<std::fs::File> {
    let path = marker.with_extension("mutex");
    reject_links(&path)?;
    let file = std::fs::OpenOptions::new()
        .write(true).create(true).truncate(false).open(path).map_err(io_err)?;
    file.try_lock()
        .map_err(|error| LoaderError::Io(format!("cannot lock Workshop item: {error}")))?;
    Ok(file)
}

struct ImportLock {
    marker: PathBuf,
    _file: std::fs::File,
}

impl ImportLock {
    fn acquire(marker: PathBuf) -> Result<Self> {
        let file = lock_workshop_item(&marker)?;
        std::fs::OpenOptions::new().write(true).create_new(true).open(&marker)
            .map_err(|e| LoaderError::Other(format!("cannot begin Workshop operation (an interrupted operation may need review): {e}")))?;
        Ok(Self { marker, _file: file })
    }
}

impl Drop for ImportLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.marker);
    }
}

/// Parks manager-owned Workshop content when Steam accepts an unsubscribe.
/// The workspace keeps editable configurations and the retired payload.
pub fn unsubscribe_managed_item(
    id: u64,
    manager_base: &Path,
    unsubscribe: impl FnOnce() -> Result<()>,
) -> Result<()> {
    retire_managed_item(id, manager_base, unsubscribe).map(|_| ())
}

fn retire_managed_item(
    id: u64,
    manager_base: &Path,
    unsubscribe: impl FnOnce() -> Result<()>,
) -> Result<Option<PathBuf>> {
    let root = manager_base.join("GameModding");
    reject_links(&root)?;
    if !root.exists() {
        return unsubscribe().map(|()| None);
    }
    let _lock = ImportLock::acquire(root.join(format!(".workshop-{id}.lock")))?;
    let mut sources = Vec::new();
    for folder in ["Mods", "Melons", "UserLibs"] {
        for name in [id.to_string(), format!("{id}.disabled")] {
            let path = root.join(folder).join(&name);
            reject_links(&path)?;
            if path.exists() {
                if !owned_by(&path, id) {
                    return Err(LoaderError::InvalidArtefact(
                        "refusing to retire unowned Workshop content".into(),
                    ));
                }
                sources.push((path, format!("{folder}-{name}")));
            }
        }
    }
    if sources.is_empty() {
        return unsubscribe().map(|()| None);
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let retired = root.join(format!(".workshop-retired-{id}-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&retired).map_err(io_err)?;
    let mut parked = Vec::new();
    let result = (|| {
        for (source, name) in sources {
            let destination = retired.join(name);
            std::fs::rename(&source, &destination).map_err(io_err)?;
            parked.push((source, destination));
        }
        unsubscribe()
    })();
    if let Err(error) = result {
        let mut rollback_errors = Vec::new();
        for (source, destination) in parked.into_iter().rev() {
            if std::fs::symlink_metadata(&source).is_ok() {
                rollback_errors.push(format!("destination occupied: {}", source.display()));
            } else if let Err(restore) = std::fs::rename(destination, source) {
                rollback_errors.push(restore.to_string());
            }
        }
        if rollback_errors.is_empty() {
            std::fs::remove_dir(&retired).map_err(io_err)?;
            return Err(error);
        }
        return Err(LoaderError::Other(format!(
            "{error}; Workshop rollback incomplete at {}: {}",
            retired.display(),
            rollback_errors.join("; ")
        )));
    }
    Ok(Some(retired))
}

/// Removes manager-owned imported payloads only. ModConfigs deliberately stay.
pub fn remove_managed_item(id: u64, manager_base: &Path) -> Result<bool> {
    let Some(retired) = retire_managed_item(id, manager_base, || Ok(()))? else {
        return Ok(false);
    };
    std::fs::remove_dir_all(&retired).map_err(|error| LoaderError::Other(format!(
        "Workshop content removed from load paths; cleanup failed at {}: {error}", retired.display()
    )))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn setup() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "greg-managed-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("source")).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn manual_import_routes_files_and_preserves_the_source_and_existing_copy() {
        let temp = setup();
        let root = temp.join("managed");
        std::fs::create_dir(&root).unwrap();
        for (kind, category, name) in [
            (LocalContentKind::Mods, "Mods", "Example.dll.disabled"),
            (LocalContentKind::Plugins, "Melons", "Example.DLL"),
            (LocalContentKind::Libs, "UserLibs", "data.bin"),
        ] {
            let source = temp.join("source").join(name);
            std::fs::write(&source, b"original").unwrap();
            let installed = import_local_content(&root, kind, &source).unwrap();
            assert_eq!(installed, root.join(category).join(name));
            assert_eq!(std::fs::read(&source).unwrap(), b"original");
            std::fs::write(&source, b"replacement").unwrap();
            assert!(import_local_content(&root, kind, &source).is_err());
            assert_eq!(std::fs::read(installed).unwrap(), b"original");
        }
        let enabled_copy = temp.join("source").join("Example.DLL");
        assert!(import_local_content(&root, LocalContentKind::Mods, &enabled_copy).is_err());
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn manual_import_copies_full_disabled_package_and_can_enable_it() {
        let temp = setup();
        let root = temp.join("managed");
        let source = temp.join("source/Custom mod.DISABLED");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir_all(source.join("assets")).unwrap();
        std::fs::write(source.join("Example.dll"), b"assembly").unwrap();
        std::fs::write(source.join("assets/asset.bin"), b"asset").unwrap();
        let installed = import_local_content(&root, LocalContentKind::Mods, &source).unwrap();
        assert_eq!(
            std::fs::read(installed.join("assets/asset.bin")).unwrap(),
            b"asset"
        );
        let content = local_content::scan_managed(&root, LocalContentKind::Mods);
        assert_eq!(content.len(), 1);
        assert_eq!(content[0].name, "Custom mod");
        assert!(!content[0].enabled);
        let enabled = local_content::set_enabled(&content[0], true).unwrap();
        assert_eq!(enabled, root.join("Mods/Custom mod"));
        assert!(enabled.join("Example.dll").is_file());
        let content = local_content::scan_managed(&root, LocalContentKind::Mods);
        assert_eq!(content.len(), 1);
        assert_eq!(content[0].name, "Custom mod");
        assert!(content[0].enabled);
        local_content::remove(&content[0]).unwrap();
        assert!(!enabled.exists());
        assert!(source.join("Example.dll").is_file());
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn manual_import_native_folder_retains_assets_and_rejects_reserved_markers() {
        let temp = setup();
        let root = temp.join("managed");
        let source = temp.join("source/Native objects");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("config.json"), b"{}").unwrap();
        std::fs::write(source.join("rack.obj"), b"asset").unwrap();
        let marker = source.join(local_content::LOCAL_FOLDER_MARKER);
        std::fs::write(&marker, b"belongs to source").unwrap();
        assert!(import_local_content(&root, LocalContentKind::Mods, &source).is_err());
        assert_eq!(std::fs::read(&marker).unwrap(), b"belongs to source");
        std::fs::remove_file(marker).unwrap();
        let installed = import_local_content(&root, LocalContentKind::Mods, &source).unwrap();
        assert_eq!(std::fs::read(installed.join("rack.obj")).unwrap(), b"asset");
        let content = local_content::scan_managed(&root, LocalContentKind::Mods);
        assert_eq!(content.len(), 1);
        assert_eq!(content[0].name, "Native objects");
        assert!(content[0].detail.starts_with("config.json"));
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn manual_zip_import_keeps_a_disabled_mod_package_and_its_assets() {
        let temp = setup();
        let root = temp.join("managed");
        let source = temp.join("source/Native pack.disabled.ZIP");
        std::fs::create_dir(&root).unwrap();
        write_test_zip(
            &source,
            &[
                ("config.json", b"{}"),
                ("Example.dll", b"assembly"),
                ("assets/object.bin", b"asset"),
            ],
        );
        let original = std::fs::read(&source).unwrap();

        let installed = import_local_content(&root, LocalContentKind::Mods, &source).unwrap();
        assert_eq!(installed, root.join("Mods/Native pack.disabled"));
        assert_eq!(std::fs::read(&source).unwrap(), original);
        assert_eq!(
            std::fs::read(installed.join("Example.dll")).unwrap(),
            b"assembly"
        );
        assert_eq!(
            std::fs::read(installed.join("assets/object.bin")).unwrap(),
            b"asset"
        );
        assert!(import_local_content(&root, LocalContentKind::Mods, &source).is_err());
        let content = local_content::scan_managed(&root, LocalContentKind::Mods);
        assert_eq!(content.len(), 1);
        assert_eq!(content[0].name, "Native pack");
        assert!(!content[0].enabled);
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn manual_zip_import_rejects_unsafe_archives_without_publishing_a_package() {
        let temp = setup();
        let root = temp.join("managed");
        let source = temp.join("source/invalid.zip");
        std::fs::create_dir(&root).unwrap();
        for unsafe_path in [
            "../outside.dll",
            "assets\\unsafe.dll",
            "Assets/other.dll",
            "assets/CON.txt",
            "assets/../other.dll",
            "assets/.greg-local-folder",
        ] {
            write_test_zip(
                &source,
                &[("assets/Example.dll", b"assembly"), (unsafe_path, b"x")],
            );
            assert!(
                import_local_content(&root, LocalContentKind::Mods, &source).is_err(),
                "accepted {unsafe_path}"
            );
            assert!(!root.join("Mods/invalid").exists());
        }

        let mut zip = zip::ZipWriter::new(std::fs::File::create(&source).unwrap());
        zip.add_symlink(
            "linked.dll",
            "../outside.dll",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.finish().unwrap();
        assert!(import_local_content(&root, LocalContentKind::Mods, &source).is_err());
        assert_eq!(std::fs::read_dir(root.join("Mods")).unwrap().count(), 1);
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn manual_zip_import_rejects_excessive_claimed_entry_counts_and_sizes() {
        let temp = setup();
        let root = temp.join("managed");
        let source = temp.join("source/oversized.zip");
        std::fs::create_dir(&root).unwrap();
        write_test_zip(&source, &[("Example.dll", b"assembly")]);
        let original = std::fs::read(&source).unwrap();
        let end = original
            .windows(4)
            .rposition(|bytes| bytes == b"PK\x05\x06")
            .unwrap();
        let directory_offset =
            u32::from_le_bytes(original[end + 16..end + 20].try_into().unwrap()) as usize;

        let mut wrong_count = original.clone();
        let count = ((MAX_ZIP_ENTRIES + 1) as u16).to_le_bytes();
        wrong_count[end + 8..end + 10].copy_from_slice(&count);
        wrong_count[end + 10..end + 12].copy_from_slice(&count);
        std::fs::write(&source, wrong_count).unwrap();
        let error = import_local_content(&root, LocalContentKind::Mods, &source).unwrap_err();
        assert!(error.to_string().contains("oversized ZIP directory"));

        let mut wrong_size = original;
        let size = ((MAX_ZIP_EXPANDED_BYTES + 1) as u32).to_le_bytes();
        wrong_size[directory_offset + 24..directory_offset + 28].copy_from_slice(&size);
        std::fs::write(&source, wrong_size).unwrap();
        let error = import_local_content(&root, LocalContentKind::Mods, &source).unwrap_err();
        assert!(error.to_string().contains("expanded size limit"));
        assert!(!root.join("Mods/oversized").exists());
        std::fs::remove_dir_all(temp).unwrap();
    }

    fn write_test_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        zip.set_comment("Manually downloaded content").unwrap();
        for (name, bytes) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn manual_import_rejects_unsupported_or_overlapping_content() {
        let temp = setup();
        let root = temp.join("managed");
        let source = temp.join("source");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(source.join("data.bin"), b"data").unwrap();
        assert!(import_local_content(&root, LocalContentKind::Mods, &source).is_err());
        assert!(
            import_local_content(&root, LocalContentKind::Mods, &source.join("data.bin")).is_err()
        );
        assert!(import_local_content(&root, LocalContentKind::Mods, &temp).is_err());
        assert!(!root.join("Mods/source").exists());
        assert_eq!(std::fs::read_dir(root.join("Mods")).unwrap().count(), 1);
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn mirror_routes_to_managed_tree_and_preserves_user_configs() {
        let root = setup();
        for folder in ["Mods", "Plugins", "UserLibs", "UserData"] {
            std::fs::create_dir_all(root.join("source/content").join(folder)).unwrap();
            std::fs::write(
                root.join("source/content").join(folder).join("test.dll"),
                b"first",
            )
            .unwrap();
        }
        let base = root.join("manager");
        let first = sync_managed_item(42, &root.join("source"), &base);
        assert!(first.success, "{:?}", first.error);
        for folder in ["Mods", "Melons", "UserLibs"] {
            assert!(base
                .join("GameModding")
                .join(folder)
                .join("42/test.dll")
                .is_file());
        }
        let config = base.join("ModConfigs/42/test.dll");
        std::fs::write(&config, b"user setting").unwrap();
        std::fs::write(root.join("source/content/Mods/test.dll"), b"second").unwrap();
        assert!(sync_managed_item(42, &root.join("source"), &base).success);
        assert_eq!(
            std::fs::read(base.join("GameModding/Mods/42/test.dll")).unwrap(),
            b"second"
        );
        assert_eq!(std::fs::read(&config).unwrap(), b"user setting");
        let failed = unsubscribe_managed_item(42, &base, || {
            Err(LoaderError::Other("Steam unavailable".into()))
        });
        assert!(failed.unwrap_err().to_string().contains("Steam unavailable"));
        assert!(base.join("GameModding/Mods/42/test.dll").is_file());
        std::fs::rename(
            base.join("GameModding/Melons/42"),
            base.join("GameModding/Melons/42.disabled"),
        ).unwrap();
        unsubscribe_managed_item(42, &base, || {
            assert!(!base.join("GameModding/Mods/42").exists());
            assert!(!base.join("GameModding/Melons/42.disabled").exists());
            assert!(!base.join("GameModding/UserLibs/42").exists());
            Ok(())
        }).unwrap();
        let retired = std::fs::read_dir(base.join("GameModding")).unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.file_name().unwrap().to_string_lossy().starts_with(".workshop-retired-42-"))
            .unwrap();
        assert!(retired.join("Melons-42.disabled/test.dll").is_file());
        assert_eq!(std::fs::read(&config).unwrap(), b"user setting");
        assert!(sync_managed_item(42, &root.join("source"), &base).success);
        assert!(base.join("GameModding/Melons/42/test.dll").is_file());
        assert!(remove_managed_item(42, &base).unwrap());
        assert!(config.is_file());
        assert!(root.join("source/content/Mods/test.dll").is_file());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn idempotent_import_keeps_file_timestamp_and_rejects_unowned_target() {
        let root = setup();
        std::fs::write(root.join("source/mod.dll"), b"first").unwrap();
        let base = root.join("manager");
        let dest = sync_managed_item(1, &root.join("source"), &base)
            .path
            .unwrap();
        let before = std::fs::metadata(dest.join("mod.dll"))
            .unwrap()
            .modified()
            .unwrap();
        assert!(sync_managed_item(1, &root.join("source"), &base).success);
        assert_eq!(
            std::fs::metadata(dest.join("mod.dll"))
                .unwrap()
                .modified()
                .unwrap(),
            before
        );
        std::fs::remove_file(dest.join(OWNER_FILE)).unwrap();
        assert!(!sync_managed_item(1, &root.join("source"), &base).success);
        assert_eq!(std::fs::read(dest.join("mod.dll")).unwrap(), b"first");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn workshop_updates_keep_disabled_assemblies_disabled() {
        let root = setup();
        std::fs::write(root.join("source/mod.dll"), b"old").unwrap();
        let base = root.join("manager");
        let dest = sync_managed_item(1, &root.join("source"), &base)
            .path
            .unwrap();
        std::fs::rename(dest.join("mod.dll"), dest.join("mod.dll.disabled")).unwrap();
        assert!(sync_managed_item(1, &root.join("source"), &base).success);
        assert!(!dest.join("mod.dll").exists());
        std::fs::write(root.join("source/mod.dll"), b"new version").unwrap();
        assert!(sync_managed_item(1, &root.join("source"), &base).success);
        assert!(!dest.join("mod.dll").exists());
        assert_eq!(
            std::fs::read(dest.join("mod.dll.disabled")).unwrap(),
            b"new version"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn game_tree_install_is_fail_closed() {
        let root = setup();
        assert!(
            !sync_item(
                &GameAdapterRegistry::with_defaults(),
                1,
                &root.join("source"),
                &root.join("game")
            )
            .success
        );
        assert!(!root.join("game").exists());
        std::fs::create_dir_all(root.join("manager/Data Center_Data")).unwrap();
        assert!(!sync_managed_item(1, &root.join("source"), &root.join("manager")).success);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_payload_without_replacing_previous_import() {
        let root = setup();
        std::fs::write(root.join("source/mod.dll"), b"first").unwrap();
        let base = root.join("manager");
        assert!(sync_managed_item(1, &root.join("source"), &base).success);
        std::os::unix::fs::symlink(root.join("source/mod.dll"), root.join("source/link.dll"))
            .unwrap();
        assert!(!sync_managed_item(1, &root.join("source"), &base).success);
        assert_eq!(
            std::fs::read(base.join("GameModding/Mods/1/mod.dll")).unwrap(),
            b"first"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
