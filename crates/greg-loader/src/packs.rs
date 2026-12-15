//! Modpack apply logic (enable/disable members, subscribe workshop entries).
//!
//! Steam access arrives as closures so this crate never depends on
//! `greg-steam` (see `RUST_GRAPH.md`).

use std::path::Path;

use greg_core::models::ModCollectionDefinition;

use crate::error::{LoaderError, Result};

/// What applying one pack did.
#[derive(Debug, Default)]
pub struct ApplyReport {
    /// Local files enabled.
    pub enabled_local: usize,
    /// Local files disabled.
    pub disabled_local: usize,
    /// Workshop ids subscribed.
    pub subscribed: Vec<u64>,
    /// Workshop ids unsubscribed.
    pub unsubscribed: Vec<u64>,
    /// Workshop ids skipped (no Steam).
    pub skipped_no_steam: Vec<u64>,
    /// Non-fatal errors.
    pub errors: Vec<String>,
}

impl ApplyReport {
    /// One-line summary for logs and the UI status.
    pub fn summary(&self) -> String {
        format!(
            "enabled {}, disabled {}, subscribed {}, unsubscribed {}, skipped {}, errors {}",
            self.enabled_local,
            self.disabled_local,
            self.subscribed.len(),
            self.unsubscribed.len(),
            self.skipped_no_steam.len(),
            self.errors.len()
        )
    }
}

/// Applies a pack: local members follow `entry.enabled`, workshop members
/// are (un)subscribed when Steam is available (`subscribe` is `None` without
/// Steam — those ids land in `skipped_no_steam`).
pub fn apply_pack(
    collection: &ModCollectionDefinition,
    game_root: &Path,
    subscribe: Option<&dyn Fn(u64) -> std::result::Result<(), String>>,
    unsubscribe: Option<&dyn Fn(u64) -> std::result::Result<(), String>>,
) -> Result<ApplyReport> {
    apply_pack_while(collection, game_root, subscribe, unsubscribe, || Ok(()))
}

/// Stop between entries while retaining the outcome of completed operations.
pub fn apply_pack_while(
    collection: &ModCollectionDefinition,
    game_root: &Path,
    subscribe: Option<&dyn Fn(u64) -> std::result::Result<(), String>>,
    unsubscribe: Option<&dyn Fn(u64) -> std::result::Result<(), String>>,
    check_running: impl Fn() -> std::result::Result<(), String>,
) -> Result<ApplyReport> {
    let mut report = ApplyReport::default();
    if !collection.enabled {
        report.errors.push(format!(
            "pack '{}' is disabled — nothing applied",
            collection.name
        ));
        return Ok(report);
    }
    let disabled: std::collections::HashSet<_> = collection.items.iter()
        .filter(|item| !item.enabled && item.local_path.is_none())
        .map(|item| item.published_file_id)
        .collect();
    // Reject contradictory instructions before changing local files or Steam subscriptions.
    for entry in collection.items.iter().filter(|item| item.enabled) {
        for id in &entry.workshop_dependency_ids {
            if *id == 0 || disabled.contains(id) {
                report.errors.push(format!("{}: invalid or disabled Workshop dependency {id}", entry.title));
            }
        }
    }
    if !report.errors.is_empty() {
        return Ok(report);
    }
    // Schedule declared pack members first, retaining pack order among ready entries.
    let mut members = std::collections::HashMap::new();
    for (index, item) in collection.items.iter().enumerate() {
        if item.local_path.is_none() && item.published_file_id != 0
            && members.insert(item.published_file_id, index).is_some()
        {
            report.errors.push(format!("Duplicate Workshop member {}", item.published_file_id));
            return Ok(report);
        }
    }
    let count = collection.items.len();
    let mut remaining = vec![0usize; count];
    let mut dependents = vec![Vec::new(); count];
    for (index, item) in collection.items.iter().enumerate().filter(|(_, item)| item.enabled) {
        for dependency in &item.workshop_dependency_ids {
            if let Some(&parent) = members.get(dependency) {
                dependents[parent].push(index);
                remaining[index] += 1;
            }
        }
    }
    let mut ready: std::collections::BTreeSet<_> = (0..count).filter(|&i| remaining[i] == 0).collect();
    let mut order = Vec::with_capacity(count);
    while let Some(index) = ready.pop_first() {
        order.push(index);
        for &child in &dependents[index] {
            remaining[child] -= 1;
            if remaining[child] == 0 {
                ready.insert(child);
            }
        }
    }
    if order.len() != count {
        report.errors.push("Workshop dependency cycle in modpack".into());
        return Ok(report);
    }
    for index in order {
        let entry = &collection.items[index];
        if let Err(reason) = check_running() {
            report.errors.push(reason);
            break;
        }
        if entry.enabled {
            let mut ready = true;
            for &id in &entry.workshop_dependency_ids {
                if report.subscribed.contains(&id) {
                    continue;
                }
                if members.contains_key(&id) {
                    report.errors.push(format!("{}: prerequisite {id} was not installed", entry.title));
                    ready = false;
                    break;
                }
                if let Err(reason) = check_running() {
                    report.errors.push(reason);
                    return Ok(report);
                }
                match subscribe {
                    Some(install) => match install(id) {
                        Ok(()) => report.subscribed.push(id),
                        Err(error) => {
                            report.errors.push(format!("{}: dependency {id}: {error}", entry.title));
                            ready = false;
                            break;
                        }
                    },
                    None => {
                        if !report.skipped_no_steam.contains(&id) {
                            report.skipped_no_steam.push(id);
                        }
                        ready = false;
                    }
                }
            }
            if !ready {
                continue;
            }
        }
        if let Some(path) = entry.local_path.as_deref() {
            let member_path = game_root.join(path);
            let path = member_path.as_path();
            // Collection files can be imported from untrusted sources. Local
            // entries are only allowed below the selected managed content root.
            if let Err(error) = validate_local_member(game_root, path) {
                report.errors.push(format!("{}: {error}", entry.title));
                continue;
            }
            let mut actual = path.to_path_buf();
            if !actual.exists() {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let enabled_name = crate::local_content::without_disabled_suffix(&name);
                actual = if enabled_name == name {
                    path.with_file_name(format!("{name}.disabled"))
                } else {
                    path.with_file_name(enabled_name)
                };
            }
            if let Err(error) = validate_local_member(game_root, &actual) {
                report.errors.push(format!("{}: {error}", entry.title));
                continue;
            }
            if !actual.exists() {
                report.errors.push(format!("{}: local pack member is missing: {}", entry.title, path.display()));
                continue;
            }
            let name = actual.file_name().unwrap_or_default().to_string_lossy();
            let currently_enabled = crate::local_content::without_disabled_suffix(&name) == name;
            let probe = crate::local_content::LocalContentEntry {
                name: entry.title.clone(),
                detail: String::new(),
                enabled: currently_enabled,
                path: actual,
            };
            match crate::local_content::set_enabled(&probe, entry.enabled) {
                Ok(_) => {
                    if entry.enabled {
                        report.enabled_local += 1;
                    } else {
                        report.disabled_local += 1;
                    }
                }
                Err(e) => report.errors.push(format!("{}: {e}", entry.title)),
            }
            continue;
        }
        if entry.published_file_id == 0 {
            report.errors.push(format!(
                "{}: entry has neither file id nor path",
                entry.title
            ));
            continue;
        }
        let id = entry.published_file_id;
        if entry.enabled {
            if report.subscribed.contains(&id) { continue; }
            match subscribe {
                Some(subscribe) => match subscribe(id) {
                    Ok(()) => report.subscribed.push(id),
                    Err(e) => report.errors.push(format!("subscribe {id}: {e}")),
                },
                None => report.skipped_no_steam.push(id),
            }
        } else {
            match unsubscribe {
                Some(unsubscribe) => match unsubscribe(id) {
                    Ok(()) => report.unsubscribed.push(id),
                    Err(e) => report.errors.push(format!("unsubscribe {id}: {e}")),
                },
                None => report.skipped_no_steam.push(id),
            }
        }
    }
    Ok(report)
}

fn validate_local_member(root: &Path, path: &Path) -> Result<()> {
    crate::sync::validate_managed_path(root)?;
    crate::sync::validate_managed_path(path)?;
    let root = root.canonicalize().map_err(crate::error::io_err)?;
    // An enabled or disabled spelling may currently exist.
    let parent = path
        .parent()
        .ok_or_else(|| LoaderError::InvalidArtefact("local pack entry has no parent".into()))?;
    let parent = parent.canonicalize().map_err(crate::error::io_err)?;
    if !parent.starts_with(&root) {
        return Err(LoaderError::InvalidArtefact(
            "local pack entry is outside managed content".into(),
        ));
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if name.is_empty() || name.contains(['/', '\\']) {
        return Err(LoaderError::InvalidArtefact(
            "invalid local pack file name".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use greg_core::models::{CollectionKind, ModCollectionEntry, ModCollectionService};

    fn pack_with(entries: Vec<ModCollectionEntry>) -> ModCollectionDefinition {
        let mut svc = ModCollectionService::new();
        let id = svc.create(CollectionKind::Pack, "Pack", "");
        for entry in entries {
            svc.add_item(&id, entry);
        }
        svc.get(&id).unwrap().clone()
    }

    #[test]
    fn toggles_local_files() {
        let dir = std::env::temp_dir().join(format!(
            "greg-pack-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let dll = dir.join("m.dll");
        std::fs::write(&dll, b"123").unwrap();
        let pack = pack_with(vec![ModCollectionEntry {
            title: "m.dll".into(),
            local_path: Some(dll.to_string_lossy().to_string()),
            enabled: false,
            ..Default::default()
        }]);
        let report = apply_pack(&pack, &dir, None, None).unwrap();
        assert_eq!(report.disabled_local, 1);
        assert!(dll.to_string_lossy().ends_with(".disabled") || !dll.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn refuses_local_paths_outside_managed_root() {
        let base = std::env::temp_dir().join(format!(
            "greg-pack-bounds-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("GameModding");
        std::fs::create_dir_all(&root).unwrap();
        let outside = base.join("outside.dll");
        std::fs::write(&outside, b"user file").unwrap();
        let pack = pack_with(vec![ModCollectionEntry {
            title: "outside".into(),
            local_path: Some(outside.to_string_lossy().into_owned()),
            enabled: false,
            ..Default::default()
        }]);
        let report = apply_pack(&pack, &root, None, None).unwrap();
        assert_eq!(report.disabled_local, 0);
        assert_eq!(report.errors.len(), 1);
        assert!(outside.is_file());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn workshop_chain_orders_installs_and_propagates_dependency_failures() {
        let item = |published_file_id, workshop_dependency_ids| ModCollectionEntry {
            published_file_id,
            workshop_dependency_ids,
            ..Default::default()
        };
        let mut pack = pack_with(vec![item(1, vec![2]), item(2, vec![3]), item(3, vec![])]);
        let report = apply_pack(&pack, Path::new("."), Some(&|_| Ok(())), None).unwrap();
        assert!(report.errors.is_empty());
        assert_eq!(report.subscribed, [3, 2, 1]);

        let calls = std::cell::RefCell::new(Vec::new());
        let unavailable = |id| {
            calls.borrow_mut().push(id);
            Err("download unavailable".into())
        };
        let report = apply_pack(&pack, Path::new("."), Some(&unavailable), None).unwrap();
        assert_eq!(*calls.borrow(), [3]);
        assert!(report.subscribed.is_empty());
        assert_eq!(report.errors.len(), 3);

        pack.items[2].workshop_dependency_ids.push(1);
        calls.borrow_mut().clear();
        let report = apply_pack(&pack, Path::new("."), Some(&unavailable), None).unwrap();
        assert!(calls.borrow().is_empty());
        assert!(report.errors.iter().any(|message| message.contains("cycle")));
    }

    #[test]
    fn subscribes_workshop_entries() {
        let pack = pack_with(vec![
            ModCollectionEntry {
                published_file_id: 11,
                title: "on".into(),
                enabled: true,
                ..Default::default()
            },
            ModCollectionEntry {
                published_file_id: 22,
                title: "off".into(),
                enabled: false,
                ..Default::default()
            },
        ]);
        let report = apply_pack(
            &pack,
            Path::new("/nonexistent"),
            Some(&|_| Ok(())),
            Some(&|_| Ok(())),
        )
        .unwrap();
        assert_eq!(report.subscribed, vec![11]);
        assert_eq!(report.unsubscribed, vec![22]);
    }

    #[test]
    fn pack_unsubscribe_retires_confirmed_items_and_restores_rejected_items() {
        let base = std::env::temp_dir().join(format!(
            "greg-pack-unsubscribe-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let source = base.join("steam");
        let workspace = base.join("manager");
        let mods = source.join("content/Mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("mod.dll"), b"workshop mod").unwrap();
        for id in [21, 22] {
            let result = crate::sync::sync_managed_item(id, &source, &workspace);
            assert!(result.success, "{:?}", result.error);
        }
        let configs = workspace.join("ModConfigs/21");
        std::fs::create_dir_all(&configs).unwrap();
        std::fs::write(configs.join("settings.json"), b"user settings").unwrap();
        let pack = pack_with(
            [21, 22]
                .into_iter()
                .map(|id| ModCollectionEntry {
                    published_file_id: id,
                    title: id.to_string(),
                    enabled: false,
                    ..Default::default()
                })
                .collect(),
        );
        let game_modding = workspace.join("GameModding");
        let unsubscribe = |id| {
            crate::sync::unsubscribe_managed_item(id, &workspace, || {
                if id == 22 {
                    return Err(LoaderError::Other("Steam rejected request".into()));
                }
                Ok(())
            })
            .map_err(|error| error.to_string())
        };
        let report = apply_pack(&pack, &game_modding, None, Some(&unsubscribe)).unwrap();
        assert_eq!(report.unsubscribed, vec![21]);
        assert_eq!(report.errors, ["unsubscribe 22: Steam rejected request"]);
        assert!(!game_modding.join("Mods/21").exists());
        assert!(game_modding.join("Mods/22/mod.dll").is_file());
        assert_eq!(
            std::fs::read(configs.join("settings.json")).unwrap(),
            b"user settings"
        );
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn skips_workshop_without_steam() {
        let pack = pack_with(vec![ModCollectionEntry {
            published_file_id: 11,
            title: "on".into(),
            ..Default::default()
        }]);
        let report = apply_pack(&pack, Path::new("/nonexistent"), None, None).unwrap();
        assert_eq!(report.skipped_no_steam, vec![11]);
    }

    #[test]
    fn disabled_pack_applies_nothing() {
        let mut svc = ModCollectionService::new();
        let id = svc.create(CollectionKind::Pack, "Pack", "");
        svc.toggle(&id);
        let pack = svc.get(&id).unwrap().clone();
        let report = apply_pack(&pack, Path::new("/nonexistent"), None, None).unwrap();
        assert_eq!(report.errors.len(), 1);
        assert_eq!(report.enabled_local, 0);
    }
}
