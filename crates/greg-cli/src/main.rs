//! Headless CLI (`HeadlessRunner` port): `publish`, `status`, `list`.
//!
//! Legacy `--mode publish --path …` invocations are translated to the
//! subcommand form, so existing scripts keep working.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use greg_core::docs::project_docs;
use greg_core::models::{ProjectSyncState, RalphTaskStatus};

const DEFAULT_PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };

const APP_ID: u32 = greg_core::models::settings::DATA_CENTER_APP_ID;

/// gregModmanager headless uploader.
#[derive(Debug, Parser)]
#[command(name = "gregcli", version, about = "Headless Steam Workshop publish")]
struct Cli {
    /// Mirror the file log to stdout.
    #[arg(long, global = true)]
    verbose: bool,

    /// Same as --verbose.
    #[arg(long = "console-log", global = true)]
    console_log: bool,

    /// Write the log file here instead of the default.
    #[arg(long = "log-file", global = true)]
    log_file: Option<PathBuf>,

    /// Legacy mode selector (`publish`, `status`, `list`).
    #[arg(long, global = true)]
    mode: Option<String>,

    /// Legacy alias for `--mode publish`.
    #[arg(long, global = true)]
    upload: bool,

    /// Project root (must contain `content/` and `metadata.json`).
    #[arg(long, global = true)]
    path: Option<PathBuf>,

    /// Change note attached to the Steam update.
    #[arg(long, global = true)]
    changelog: Option<String>,

    /// Alias for --changelog.
    #[arg(long = "change-note", global = true)]
    change_note: Option<String>,

    /// Write `.ralph/tasks/status.json` on completion.
    #[arg(long, global = true)]
    autocommit: bool,

    /// Publish target: `steam` (default) or `modstore`.
    #[arg(long, global = true)]
    to: Option<String>,

    /// Modstore API token (or `GREG_MODSTORE_TOKEN`).
    #[arg(long, global = true)]
    token: Option<String>,

    /// Modstore mod id for updates (or stored from the last publish).
    #[arg(long = "mod-id", global = true)]
    mod_id: Option<String>,

    /// Modstore category (defaults to the project profile).
    #[arg(long, global = true)]
    category: Option<String>,

    /// Modstore license (server default when omitted).
    #[arg(long, global = true)]
    license: Option<String>,

    /// Modstore API base URL (or `GREG_MODSTORE_API_URL`).
    #[arg(long = "api-url", global = true)]
    api_url: Option<String>,

    /// Upload one raw file instead of the zipped `content/` folder.
    #[arg(long, global = true)]
    file: Option<PathBuf>,

    /// Action to run.
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Clone, Subcommand)]
enum Command {
    /// Publish a local workshop project.
    Publish,
    /// Show sync state of one project (exit 0 = synced).
    Status,
    /// List all workspace projects with sync state.
    List,
    /// Check a built runtime bundle against its expected digest and loader version.
    RuntimeBundleVerify {
        archive: PathBuf,
        sha256: String,
        loader: String,
    },
    /// Verify a local runtime bundle and stage its files outside the game.
    RuntimeBundleStage {
        archive: PathBuf,
        sha256: String,
        loader: String,
        game_root: PathBuf,
        output: PathBuf,
    },
    /// Import an already downloaded Steam Workshop item into the managed workspace.
    WorkshopImport {
        item_id: u64,
        download: PathBuf,
        manager_base: PathBuf,
    },
    /// Enable or disable an imported Workshop package in one managed category.
    WorkshopSetEnabled {
        item_id: u64,
        manager_base: PathBuf,
        #[arg(value_parser = ["Mods", "Melons", "UserLibs"])]
        category: String,
        #[arg(action = clap::ArgAction::Set)]
        enabled: bool,
    },
    /// Install a verified local runtime bundle into a stopped game and retain replaced files.
    RuntimeBundleInstall {
        archive: PathBuf,
        sha256: String,
        loader: String,
        game_root: PathBuf,
    },
    /// Verify the installed runtime and print its framework (legacy if unspecified).
    RuntimeProfile {
        game_root: PathBuf,
        manager_base: PathBuf,
        #[arg(long)]
        expect: Option<String>,
    },
    /// Inspect or roll back an interrupted runtime installation in a stopped game.
    RuntimeBundleRecover {
        game_root: PathBuf,
        #[arg(long)]
        apply: bool,
    },
    /// Check or install an Android APK using the ADB helper in a pinned installer.
    LoaderAdb {
        catalog: PathBuf,
        sha256: String,
        apk: PathBuf,
        #[arg(long)]
        apk_sha256: String,
        #[arg(long)]
        serial: String,
        /// Use the ADB executable from the selected Android SDK.
        #[arg(long)]
        adb_path: Option<PathBuf>,
        #[arg(long, default_value = DEFAULT_PYTHON)]
        python: PathBuf,
        /// Maximum wait in seconds per ADB command.
        #[arg(long, default_value_t = 300, value_parser = clap::value_parser!(u32).range(1..))]
        timeout: u32,
        #[arg(long, conflicts_with = "replace")]
        check: bool,
        #[arg(long)]
        replace: bool,
    },
    /// List the profiles in a verified embedded release catalog as JSON.
    LoaderProfileList {
        catalog: PathBuf,
        sha256: String,
    },
    /// Validate and extract one loader profile from a trusted embedded release catalog.
    LoaderProfileExtract {
        catalog: PathBuf,
        sha256: String,
        major: u8,
        rid: String,
        output: PathBuf,
    },
}

fn main() {
    let code = run(std::env::args().collect());
    std::process::exit(code);
}

fn run(raw_args: Vec<String>) -> i32 {
    let args = translate_legacy(raw_args);
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(e) => {
            // Clap handles --help/--version with exit code 0 via its own error.
            let _ = e.print();
            return if e.kind() == clap::error::ErrorKind::DisplayHelp
                || e.kind() == clap::error::ErrorKind::DisplayVersion
            {
                0
            } else {
                2
            };
        }
    };

    let log = greg_platform::filelog::FileLog::open(cli.log_file.clone());
    if cli.verbose || cli.console_log {
        log.set_mirror_to_console(true);
    }
    log.start_session();

    let command = cli.command.clone().or_else(|| {
        cli.mode
            .as_deref()
            .and_then(|m| match m.to_lowercase().as_str() {
                "publish" => Some(Command::Publish),
                "status" => Some(Command::Status),
                "list" => Some(Command::List),
                _ => None,
            })
    });
    let command = match command {
        Some(c) => c,
        None if cli.upload => Command::Publish,
        None => {
            eprintln!("No command given. Use publish, status or list (--help).");
            return 2;
        }
    };

    let manual = cli
        .changelog
        .clone()
        .or(cli.change_note.clone())
        .filter(|s| !s.trim().is_empty());
    let code = match command {
        Command::Publish => match cli.path.clone() {
            Some(path) => {
                let target = cli.to.as_deref().unwrap_or("steam");
                if target.eq_ignore_ascii_case("modstore") {
                    run_publish_modstore(&log, &cli, &path, manual.as_deref(), cli.autocommit)
                } else {
                    run_publish(&log, &path, manual.as_deref(), cli.autocommit)
                }
            }
            None => {
                eprintln!("Missing --path <dir>.");
                2
            }
        },
        Command::Status => match cli.path.clone() {
            Some(path) => run_status(&path),
            None => {
                eprintln!("Missing --path <dir>.");
                2
            }
        },
        Command::List => run_list(),
        Command::RuntimeBundleVerify {
            archive,
            sha256,
            loader,
        } => {
            let result = greg_loader::runtime_bundle::VerifiedRuntimeBundle::open_local(
                &archive, &sha256, &loader,
            );
            match result {
                Ok(bundle) => {
                    println!(
                        "Validated runtime {} for MelonLoader {}",
                        bundle.manifest().bundle_version,
                        bundle.manifest().loader_version
                    );
                    0
                }
                Err(error) => {
                    eprintln!("Runtime bundle validation failed: {error}");
                    1
                }
            }
        }
        Command::RuntimeBundleStage {
            archive,
            sha256,
            loader,
            game_root,
            output,
        } => {
            use greg_loader::{
                runtime_bundle::VerifiedRuntimeBundle, runtime_install::RuntimeInstallPlan,
            };
            let result = VerifiedRuntimeBundle::open_local(&archive, &sha256, &loader)
                .and_then(|bundle| RuntimeInstallPlan::prepare(bundle, &game_root))
                .and_then(|plan| plan.stage_in(&output));
            match result {
                Ok(()) => {
                    println!("Staged verified runtime files in {}", output.display());
                    0
                }
                Err(error) => {
                    eprintln!("Runtime bundle staging failed: {error}");
                    1
                }
            }
        }
        Command::LoaderAdb { catalog, sha256, apk, apk_sha256, serial, adb_path, python, timeout, check, replace } => {
            use greg_loader::embedded_profiles::EmbeddedProfiles;
            let mut args = vec!["--serial".into(), serial.into(), "--sha256".into(), apk_sha256.into(),
                                "--timeout".into(), timeout.to_string().into()];
            if let Some(path) = adb_path {
                args.push("--adb-path".into());
                args.push(path.into_os_string());
            }
            if check { args.push("--check".into()); }
            if replace { args.push("--replace".into()); }
            args.push("--".into());
            args.push(apk.into_os_string());
            let result = std::fs::File::open(catalog)
                .map_err(greg_loader::error::io_err)
                .and_then(|file| EmbeddedProfiles::open_file(file, &sha256))
                .and_then(|mut catalog| catalog.run_adb_helper(&python, &args));
            match result {
                Ok(status) => status.code().unwrap_or(1),
                Err(error) => {
                    eprintln!("Android loader installer failed: {error}");
                    1
                }
            }
        }
        Command::LoaderProfileList { catalog, sha256 } => {
            use greg_loader::embedded_profiles::EmbeddedProfiles;
            let result = std::fs::File::open(catalog)
                .map_err(greg_loader::error::io_err)
                .and_then(|file| EmbeddedProfiles::open_file(file, &sha256));
            match result {
                Ok(catalog) => {
                    println!("{}", serde_json::json!({"schemaVersion": 1, "profiles": catalog.profiles()}));
                    0
                }
                Err(error) => {
                    eprintln!("Loader profile catalog could not be read: {error}");
                    1
                }
            }
        }
        Command::WorkshopSetEnabled { item_id, manager_base, category, enabled } => {
            match greg_loader::sync::set_workshop_category_enabled(&manager_base, item_id, &category, enabled) {
                Ok(path) => { println!("{}", path.display()); 0 }
                Err(error) => { eprintln!("Workshop state change failed: {error}"); 1 }
            }
        }
        Command::WorkshopImport { item_id, download, manager_base } => {
            let outcome = greg_loader::sync::sync_managed_item(item_id, &download, &manager_base);
            if let Some(path) = outcome.path {
                println!("{}", path.display());
                0
            } else {
                eprintln!("Workshop import failed: {}", outcome.error.unwrap_or_default());
                1
            }
        }
        Command::LoaderProfileExtract {
            catalog,
            sha256,
            major,
            rid,
            output,
        } => match extract_loader_profile(&catalog, &sha256, major, &rid, &output) {
            Ok(()) => {
                println!(
                    "Extracted verified .NET {major} / {rid} loader to {}",
                    output.display()
                );
                0
            }
            Err(error) => {
                eprintln!("Loader profile extraction failed: {error}");
                1
            }
        },
        Command::RuntimeProfile { game_root, manager_base, expect } => {
            match greg_loader::managed_runtime::verified_runtime_profile(&game_root, &manager_base) {
                Ok(profile) => {
                    let actual = profile.as_deref().unwrap_or("legacy");
                    if let Some(expected) = expect.filter(|expected| expected != actual) {
                        eprintln!("Expected installed framework {expected}, found {actual}");
                        1
                    } else {
                        println!("{actual}");
                        0
                    }
                }
                Err(error) => {
                    eprintln!("Installed runtime verification failed: {error}");
                    1
                }
            }
        }
        Command::RuntimeBundleRecover { game_root, apply } => {
            use greg_loader::runtime_install::{preview_runtime_recovery, recover_runtime_install};
            let result = if apply {
                recover_runtime_install(&game_root).map(|retained| {
                    println!("Restored previous runtime. Recovery files: {}", retained.display());
                })
            } else {
                preview_runtime_recovery(&game_root).map(|actions| {
                    for action in actions {
                        println!("{action:?}");
                    }
                })
            };
            match result {
                Ok(()) => 0,
                Err(error) => {
                    eprintln!("Runtime recovery failed: {error}");
                    1
                }
            }
        }
        Command::RuntimeBundleInstall {
            archive,
            sha256,
            loader,
            game_root,
        } => {
            use greg_loader::{
                runtime_bundle::VerifiedRuntimeBundle, runtime_install::RuntimeInstallPlan,
            };
            let result = VerifiedRuntimeBundle::open_local(&archive, &sha256, &loader)
                .and_then(|bundle| RuntimeInstallPlan::prepare(bundle, &game_root))
                .and_then(RuntimeInstallPlan::commit);
            match result {
                Ok(backup) => {
                    println!("Installed verified runtime. Backup: {}", backup.display());
                    0
                }
                Err(error) => {
                    eprintln!("Runtime bundle installation failed: {error}");
                    1
                }
            }
        }
    };
    log.end_session();
    code
}

fn extract_loader_profile(
    catalog: &Path,
    sha256: &str,
    major: u8,
    rid: &str,
    output: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    use greg_loader::embedded_profiles::EmbeddedProfiles;

    EmbeddedProfiles::open_file(std::fs::File::open(catalog)?, sha256)?
        .extract_package(major, rid, output)?;
    Ok(())
}

/// Translates legacy `--mode X` / `--upload` invocations to subcommands.
fn translate_legacy(raw: Vec<String>) -> Vec<String> {
    let has_subcommand = raw
        .iter()
        .any(|a| matches!(a.as_str(), "publish" | "status" | "list"));
    if has_subcommand {
        return raw;
    }
    let mode = raw
        .iter()
        .position(|a| a == "--mode")
        .and_then(|i| raw.get(i + 1))
        .map(|s| s.to_lowercase());
    let upload = raw.iter().any(|a| a == "--upload");
    let subcommand = match mode.as_deref() {
        Some("publish") => Some("publish"),
        Some("status") => Some("status"),
        Some("list") => Some("list"),
        _ if upload => Some("publish"),
        _ => None,
    };
    match subcommand {
        Some(sub) => {
            let mut out = vec![raw[0].clone(), sub.to_string()];
            let mut skip_next = false;
            for arg in raw.iter().skip(1) {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                if arg == "--mode" {
                    skip_next = true;
                    continue;
                }
                if arg == "--upload" {
                    continue;
                }
                out.push(arg.clone());
            }
            out
        }
        None => raw,
    }
}

fn workspace_for_listing() -> greg_platform::workspace::Workspace {
    let prefs = greg_platform::prefs::SqlitePreferences::open();
    // Derive the base from the opened database, matching the desktop app.
    // A copied legacy CustomWorkspacePath must not override GREG_WORKSPACE.
    let path = prefs.path();
    let base = path
        .parent()
        .and_then(Path::parent)
        .expect("settings database has base directory");
    greg_platform::workspace::Workspace::resolve(base.to_str(), None)
}

fn effective_description(project_root: &Path, lang: &str) -> String {
    let meta = greg_platform::workspace::load_metadata(project_root).unwrap_or_default();
    project_docs::build_effective_steam_description(lang, project_root, &meta)
}

fn run_status(project_root: &Path) -> i32 {
    let root = project_root.to_path_buf();
    if !root.is_dir() {
        eprintln!("Project path not found: {}", root.display());
        return 2;
    }
    let meta = greg_platform::workspace::load_metadata(&root).unwrap_or_default();
    let desc = effective_description(&root, "en");
    let ws = workspace_for_listing();
    let state = ws
        .sync_state(&root, &desc)
        .unwrap_or(ProjectSyncState::Unknown);
    let name = root.file_name().and_then(|n| n.to_str()).unwrap_or("?");
    println!("project: {name}");
    println!("path: {}", root.display());
    println!(
        "workshop-id: {}",
        if meta.published_file_id == 0 {
            "none".to_string()
        } else {
            meta.published_file_id.to_string()
        }
    );
    println!("sync-state: {}", format!("{state:?}").to_uppercase());
    println!(
        "last-published-hash: {}",
        if meta.last_published_hash.is_empty() {
            "none".to_string()
        } else {
            format!(
                "{}…",
                &meta.last_published_hash[..meta.last_published_hash.len().min(16)]
            )
        }
    );
    if state == ProjectSyncState::Synced {
        0
    } else {
        1
    }
}

fn run_list() -> i32 {
    let ws = workspace_for_listing();
    let projects = match ws.scan_projects() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Workspace unreadable ({}): {e}", ws.root().display());
            return 2;
        }
    };
    println!("workspace: {}", ws.root().display());
    println!("projects: {}", projects.len());
    for project in projects {
        let meta = greg_platform::workspace::load_metadata(&project.root_path).unwrap_or_default();
        let desc = effective_description(&project.root_path, "en");
        let state = ws
            .sync_state(&project.root_path, &desc)
            .unwrap_or(ProjectSyncState::Unknown);
        let id = if meta.published_file_id == 0 {
            "none".to_string()
        } else {
            meta.published_file_id.to_string()
        };
        println!("{} | id={id} | {:?}", project.name, state);
    }
    0
}

fn run_publish(
    log: &greg_platform::filelog::FileLog,
    project_root: &Path,
    manual_changelog: Option<&str>,
    autocommit: bool,
) -> i32 {
    let root = project_root.to_path_buf();
    if !root.is_dir() {
        eprintln!("Project path not found: {}", root.display());
        if autocommit {
            write_ralph_status(&root, "publish", false, "Project path not found.");
        }
        return 1;
    }
    if !root.join("content").is_dir() {
        eprintln!("Missing content folder: {}", root.join("content").display());
        if autocommit {
            write_ralph_status(&root, "publish", false, "Missing content folder.");
        }
        return 1;
    }
    let mut meta = greg_platform::workspace::load_metadata(&root).unwrap_or_default();

    // Readiness gate (same checks as the UI).
    let checks = greg_core::upload::check("en", &root, &meta, manual_changelog);
    if !greg_core::models::is_ready_to_upload(&checks) {
        for result in checks
            .iter()
            .filter(|r| r.severity == greg_core::models::UploadCheckSeverity::Error)
        {
            eprintln!("CHECK {}: {}", result.label, result.detail);
        }
        if autocommit {
            write_ralph_status(&root, "publish", false, "Upload checks failed.");
        }
        return 1;
    }

    let backend = greg_steam::backend::connect(APP_ID);
    let service = greg_steam::service::WorkshopService::new(Arc::from(backend), "en");
    let cancel = AtomicBool::new(false);
    let file_log = log.clone();
    let outcome = service.publish(
        &root,
        &mut meta,
        manual_changelog,
        &|p| println!("Upload {:.0}%", p * 100.0),
        &|s| {
            println!("{s}");
            file_log.info(s);
        },
        &cancel,
    );
    if !outcome.success {
        eprintln!("{}", outcome.message);
        log.error(&format!("Headless publish failed: {}", outcome.message));
        if autocommit {
            write_ralph_status(&root, "publish", false, &outcome.message);
        }
        return 1;
    }
    println!("Published. Workshop file id: {}", outcome.published_file_id);
    if autocommit {
        write_ralph_status(
            &root,
            "publish",
            true,
            &format!("Published file id {}", outcome.published_file_id),
        );
    }
    0
}

/// Publishes a project to the Modstore (presigned upload + submit).
fn run_publish_modstore(
    log: &greg_platform::filelog::FileLog,
    cli: &Cli,
    project_root: &Path,
    manual_changelog: Option<&str>,
    autocommit: bool,
) -> i32 {
    use greg_modstore::publish::{PublishMetadata, PublishPayload, PublishPlan};
    use greg_modstore::upload_client::ModStoreUploadClient;

    let root = project_root.to_path_buf();
    if !root.is_dir() {
        eprintln!("Project path not found: {}", root.display());
        return 2;
    }
    let token = cli
        .token
        .clone()
        .or_else(|| std::env::var("GREG_MODSTORE_TOKEN").ok())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let Some(token) = token else {
        eprintln!("Missing Modstore API token (--token or GREG_MODSTORE_TOKEN).");
        eprintln!("Create one in the Modstore: Profile -> API Keys.");
        return 2;
    };
    let base_url = cli
        .api_url
        .clone()
        .or_else(|| std::env::var("GREG_MODSTORE_API_URL").ok())
        .unwrap_or_else(greg_core::models::settings::modstore_api_url);

    let mut meta = greg_platform::workspace::load_metadata(&root).unwrap_or_default();
    meta.normalize();

    // Readiness gate (same content checks as the UI/Steam flow).
    let checks = greg_core::upload::check("en", &root, &meta, manual_changelog);
    if !greg_core::models::is_ready_to_upload(&checks) {
        for result in checks
            .iter()
            .filter(|r| r.severity == greg_core::models::UploadCheckSeverity::Error)
        {
            eprintln!("CHECK {}: {}", result.label, result.detail);
        }
        if autocommit {
            write_ralph_status(&root, "modstore-publish", false, "Upload checks failed.");
        }
        return 1;
    }

    // Payload: one raw file or the zipped content folder.
    let payload = match cli.file.clone() {
        Some(file) if file.is_file() => PublishPayload::File { path: file },
        Some(file) => {
            eprintln!("File not found: {}", file.display());
            return 2;
        }
        None => {
            let content = root.join("content");
            if !content.is_dir() {
                eprintln!("Missing content folder: {}", content.display());
                return 2;
            }
            let folder = root.file_name().and_then(|n| n.to_str()).unwrap_or("mod");
            PublishPayload::Directory {
                dir: content,
                file_name: format!("{folder}.zip"),
            }
        }
    };

    let description = project_docs::resolve_modstore_description(&root, &meta.description).text;
    let changelog =
        project_docs::resolve_modstore_changelog(&root, &meta.version, manual_changelog).text;
    let mod_id = cli
        .mod_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!meta.modstore_id.trim().is_empty()).then(|| meta.modstore_id.clone()));
    let mut publish_metadata = PublishMetadata::from_workshop(&meta, description, changelog);
    publish_metadata.mod_id = mod_id;
    if let Some(category) = cli.category.clone() {
        publish_metadata.category = Some(category);
    }
    if let Some(license) = cli.license.clone() {
        publish_metadata.license = Some(license);
    }
    let plan = match PublishPlan::from_project(&payload, &publish_metadata) {
        Ok(plan) => plan,
        Err(e) => {
            eprintln!("Packaging failed: {e}");
            return 1;
        }
    };

    let client = match ModStoreUploadClient::new(vec![base_url]) {
        Ok(client) => client.with_token(token),
        Err(e) => {
            eprintln!("Modstore client: {e}");
            return 2;
        }
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("Runtime: {e}");
            return 2;
        }
    };
    println!(
        "Uploading {} ({} bytes) as {}...",
        plan.file_name,
        plan.bytes.len(),
        plan.method
    );
    let outcome = runtime.block_on(plan.execute(&client, &|p| {
        if p % 25 == 0 {
            println!("Upload {p}%");
        }
    }));
    match outcome {
        Ok(response) => {
            println!("Submitted. Mod id: {}", response.mod_id);
            println!("Release id: {}", response.release_id);
            println!("Scan status: {}", response.scan_status);
            if response.manual_review_required {
                println!("Manual review required — watch the moderation status.");
            }
            if !response.mod_id.trim().is_empty() {
                meta.modstore_id = response.mod_id.clone();
                let _ = greg_platform::workspace::save_metadata(&root, &meta);
            }
            log.info(&format!(
                "Headless modstore publish: {} -> mod {}",
                root.display(),
                response.mod_id
            ));
            if autocommit {
                write_ralph_status(
                    &root,
                    "modstore-publish",
                    true,
                    &format!("Submitted mod {}", response.mod_id),
                );
            }
            0
        }
        Err(e) => {
            eprintln!("Modstore publish failed: {e}");
            log.error(&format!("Headless modstore publish failed: {e}"));
            if autocommit {
                write_ralph_status(&root, "modstore-publish", false, &e.to_string());
            }
            1
        }
    }
}

/// Writes `.ralph/tasks/status.json` beside the project on `--autocommit`.
fn write_ralph_status(project_root: &Path, command: &str, ok: bool, message: &str) {
    let status = RalphTaskStatus {
        last_command: command.to_string(),
        ok,
        message: message.to_string(),
        timestamp: greg_core::util::today_ymd(),
    };
    if let Ok(text) = serde_json::to_string_pretty(&status) {
        let dir = project_root.join(".ralph").join("tasks");
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(dir.join("status.json"), text);
        }
    }
}
