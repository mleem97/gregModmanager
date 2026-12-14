//! Application state: services, caches, background channels.
//!
//! Workers never touch the UI directly; a 150 ms Slint timer drains all
//! channels and applies results to properties.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use greg_core::l10n;

/// Process-wide log sink (buffer + file). `AppState::append_log` writes here
/// instead of locking the `AppState` mutex, so it can never deadlock when the
/// caller already holds the state guard.
static LOG_SINK: OnceLock<(Arc<Mutex<Vec<String>>>, FileLog)> = OnceLock::new();
use greg_core::models::ActiveSession;
use greg_core::models::{ProjectSyncState, WorkshopMetadata};
use greg_core::prefs::Preferences;
use greg_platform::filelog::FileLog;
use greg_steam::backend::{BackendStatus, SteamBackend};
use greg_steam::service::WorkshopService;

use crate::worker::JobHandle;
use crate::MainWindow;
use slint::ComponentHandle;

/// Icon ids.
pub const ICON_MODMANAGER: &str = "modmanager";
pub const ICON_WORKSHOP: &str = "workshop";
pub const ICON_MODSTORE: &str = "modstore";
pub const ICON_SETTINGS: &str = "settings";

/// Events from background threads, applied on the UI thread.
pub enum UiEvent {
    /// Local runtime deployment check for the selected game and workspace.
    RuntimeDeployment {
        generation: u64,
        game_root: PathBuf,
        workspace_root: PathBuf,
        melonloader_detected: bool,
        result: Result<Option<String>, String>,
    },
    /// A requested runtime release and its proposed file changes.
    RuntimePreview {
        generation: u64,
        game_root: PathBuf,
        result: Result<greg_loader::runtime_install::RuntimeInstallPlan, (&'static str, String)>,
    },
    /// Result of applying the reviewed runtime plan.
    RuntimeInstalled(Result<PathBuf, String>),
    /// Steam backend finished connecting (swap into the service).
    BackendReady(Arc<dyn SteamBackend>),
    /// GregApi reachability tick.
    Probe { gregapi_ok: bool },
    /// OAuth browser flow completed (exchange succeeded).
    AuthSessionEstablished(ActiveSession),
    /// OAuth browser flow failed (message for the log).
    AuthSessionFailed(String),
    /// Local content scan completed without blocking the UI thread.
    LocalScanDone {
        generation: u64,
        root: std::path::PathBuf,
        kind: greg_loader::local_content::LocalContentKind,
        signature: String,
        entries: Option<Vec<greg_loader::local_content::LocalContentEntry>>,
    },
    /// Report submission finished (background GitHub delivery task).
    ReportSubmissionDone {
        /// Whether the issue was created.
        success: bool,
        /// Human-readable outcome (no secret content).
        message: String,
        /// External issue URL when creation succeeded.
        issue_url: Option<String>,
    },
}

/// Shared application state (behind the Slint callbacks).
pub struct AppState {
    /// UI handle (weak; the strong owner lives in `main`).
    pub weak: slint::Weak<MainWindow>,
    /// UI language code.
    pub lang: String,
    /// Preferences store.
    pub prefs: greg_platform::prefs::SqlitePreferences,
    /// Workspace handle.
    pub workspace: greg_platform::workspace::Workspace,
    /// Workshop service (swapped when the backend connects).
    pub steam: Arc<WorkshopService>,
    /// Raw backend (swapped on connect).
    pub backend: Arc<dyn SteamBackend>,
    /// Tokio runtime for async Modstore calls.
    pub runtime: tokio::runtime::Runtime,
    /// File log.
    pub file_log: FileLog,
    /// UI log lines.
    pub log_lines: Arc<Mutex<Vec<String>>>,

    /// Project rows cache: (root, file_id).
    pub project_rows: Vec<(PathBuf, u64)>,
    /// Cached sync states: project root -> (published_file_id, state).
    /// Content hashing runs in a background job — never on the UI thread.
    pub project_sync: HashMap<PathBuf, (u64, ProjectSyncState)>,
    /// Background sync-state computation.
    pub sync_job: Option<JobHandle>,
    /// Thumbnail cache: row key (workshop id / store slug) -> local file.
    pub thumb_done: HashMap<String, PathBuf>,
    /// Preview URL associated with each downloaded/in-flight cache key.
    pub thumb_urls: HashMap<String, String>,
    /// Thumbnail download queue: (key, url), drained by the thumb job.
    pub thumb_pending: Vec<(String, String)>,
    /// Background thumbnail downloads.
    pub thumb_job: Option<JobHandle>,

    /// Editor state.
    pub editor_root: Option<PathBuf>,
    pub editor_meta: WorkshopMetadata,
    pub editor_changelog: String,
    pub editor_dep_ids: Vec<u64>,
    pub publish_job: Option<JobHandle>,
    pub build_job: Option<JobHandle>,
    pub build_plan: Option<greg_loader::build_test::BuildPlan>,

    /// Browse caches.
    pub browse_items: Vec<(u64, String)>,
    pub browse_detail_id: Option<u64>,
    pub browse_job: Option<JobHandle>,
    /// Desired subscription state while the Workshop worker is active.
    pub browse_subscription_pending: Option<bool>,
    pub browse_selection: Vec<(u64, String)>,
    pub browse_install_review: Option<(PathBuf, Vec<(u64, String)>)>,
    pub browse_install_running: bool,

    /// Modstore caches.
    pub store_items: Vec<greg_modstore::models::ModStoreCatalogItem>,
    pub store_updates: Vec<greg_modstore::models::ModStoreUpdate>,
    pub store_job: Option<JobHandle>,

    /// Local content cache + pending removal for the confirm dialog.
    pub local_entries: Vec<greg_loader::local_content::LocalContentEntry>,
    pub pending_remove: Option<std::path::PathBuf>,
    /// Last scan signature of the visible local page (change detection).
    pub local_sig: String,
    pub local_cache_root: std::path::PathBuf,
    pub local_cache_kind: Option<greg_loader::local_content::LocalContentKind>,
    pub local_scan_generation: u64,
    pub local_scan_running: bool,
    pub local_scan_pending: bool,
    pub local_import_job: Option<JobHandle>,
    /// Selection flags for the "Install Libraries" modal (`FRAMEWORK_LIBRARIES` order).
    pub lib_selected: Vec<bool>,
    /// Background job for installing selected framework libraries.
    pub lib_job: Option<JobHandle>,
    /// Selection flags for the "Browse Plugins" modal (`FRAMEWORK_PLUGINS` order).
    pub plugin_selected: Vec<bool>,
    /// Background job for installing MelonLoader plugins.
    pub plugin_job: Option<JobHandle>,
    /// Active Modstore session (OAuth browser flow).
    pub session: Option<ActiveSession>,
    /// Tracked game session (supervised direct-exe launch).
    pub game_session: Option<greg_loader::launch::GameSession>,
    pub runtime_deployment_generation: u64,
    pub runtime_preview_generation: u64,
    pub runtime_check_inflight: bool,
    pub runtime_preview: Option<greg_loader::runtime_install::RuntimeInstallPlan>,
    /// Steamworks session released for the play session (see actions).
    pub steam_released: bool,
    /// OAuth request id awaiting the `greg://` callback (replay guard).
    pub pending_request_id: Option<String>,

    /// Problem actions cache: (action id, target) parallel to the rows.
    pub problem_actions: Vec<(String, String)>,

    /// Pack catalog (packs + shareable collections) + selection.
    pub pack_service: greg_core::models::ModCollectionService,
    /// Selected pack id.
    pub selected_pack: Option<String>,
    /// Applying a pack can wait for Steam callbacks and change managed files.
    pub pack_apply_job: Option<JobHandle>,
    /// Pack ids in row order (resolves list indices).
    pub pack_order: Vec<String>,

    /// Last applied settings language index (watch for changes).
    pub settings_lang_index: i32,

    /// Event channel (background → UI tick).
    pub events_tx: Sender<UiEvent>,
    pub events_rx: Receiver<UiEvent>,

    /// Wakes the probe loop for an immediate live check.
    pub probe_wake: Arc<std::sync::atomic::AtomicBool>,
    /// Single-instance guard (held for the process lifetime; heartbeated).
    pub instance_guard: Option<greg_platform::instance::InstanceGuard>,

    /// Tick counter (Steam re-check every ~60 s).
    pub tick_count: u64,
}

impl AppState {
    /// Upgraded UI handle (the window outlives the app).
    pub fn ui(&self) -> MainWindow {
        self.weak.upgrade().expect("window gone")
    }

    /// Compose the presentation with explicitly provided storage services.
    pub fn with_services(
        weak: slint::Weak<MainWindow>,
        prefs: greg_platform::prefs::SqlitePreferences,
        workspace: greg_platform::workspace::Workspace,
    ) -> Arc<Mutex<Self>> {
        let ui = weak.upgrade().expect("window gone");
        let lang = {
            let saved = prefs.get_string("AppLanguage", "");
            if saved.is_empty() {
                "en".to_string()
            } else {
                saved
            }
        };
        let _ = workspace.ensure_structure();
        greg_platform::filelog::register_sensitive_path(workspace.root());
        let configured_game_root = prefs.get_string("GameRootPath", "");
        if !configured_game_root.trim().is_empty() {
            greg_platform::filelog::register_sensitive_path(std::path::Path::new(
                configured_game_root.trim(),
            ));
        }
        let pack_service = crate::actions::load_packs(&workspace);

        let web_api_key = prefs.get_string("SteamWebApiKey", "");
        let backend: Arc<dyn SteamBackend> =
            Arc::from(greg_steam::backend::UnavailableBackend::new("connecting…"));
        let steam = Arc::new(WorkshopService::new(Arc::clone(&backend), lang.clone()));
        if !web_api_key.trim().is_empty() {
            steam.set_web_api_key(Some(web_api_key));
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        #[cfg(not(test))]
        let file_log = FileLog::shared().clone();
        #[cfg(test)]
        let file_log = FileLog::open(Some(workspace.logs_dir().join("test.log")));
        file_log.scrub_history(&workspace.logs_dir());
        let (events_tx, events_rx) = mpsc::channel();
        let probe_wake = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let log_lines = Arc::new(Mutex::new(Vec::new()));
        let _ = LOG_SINK.set((Arc::clone(&log_lines), file_log.clone()));

        let state = Arc::new(Mutex::new(Self {
            weak,
            lang,
            prefs,
            workspace,
            steam,
            backend,
            runtime,
            file_log,
            log_lines,
            project_rows: Vec::new(),
            project_sync: HashMap::new(),
            sync_job: None,
            thumb_done: HashMap::new(),
            thumb_urls: HashMap::new(),
            thumb_pending: Vec::new(),
            thumb_job: None,
            editor_root: None,
            editor_meta: WorkshopMetadata::default(),
            editor_changelog: String::new(),
            editor_dep_ids: Vec::new(),
            publish_job: None,
            build_job: None,
            build_plan: None,
            browse_items: Vec::new(),
            browse_detail_id: None,
            browse_job: None,
            browse_subscription_pending: None,
            browse_selection: Vec::new(),
            browse_install_review: None,
            browse_install_running: false,
            store_items: Vec::new(),
            store_updates: Vec::new(),
            store_job: None,
            local_entries: Vec::new(),
            pending_remove: None,
            local_sig: String::new(),
            local_cache_root: std::path::PathBuf::new(),
            local_cache_kind: None,
            local_scan_generation: 0,
            local_scan_running: false,
            local_scan_pending: false,
            local_import_job: None,
            lib_selected: vec![false; greg_loader::local_content::FRAMEWORK_LIBRARIES.len()],
            lib_job: None,
            plugin_selected: vec![false; greg_loader::local_content::FRAMEWORK_PLUGINS.len()],
            plugin_job: None,
            session: None,
            game_session: None,
            runtime_deployment_generation: 0,
            runtime_preview_generation: 0,
            runtime_check_inflight: false,
            runtime_preview: None,
            steam_released: false,
            pending_request_id: None,
            problem_actions: Vec::new(),
            pack_service,
            selected_pack: None,
            pack_apply_job: None,
            pack_order: Vec::new(),
            settings_lang_index: -1,
            events_tx,
            events_rx,
            probe_wake: Arc::clone(&probe_wake),
            instance_guard: None,
            tick_count: 0,
        }));

        // Static models.
        ui.set_app_version(env!("CARGO_PKG_VERSION").into());
        ui.set_new_templates(model_of(&[
            "Vanilla object (decoration)",
            "MelonLoader mod",
            "gregCore mod",
            "UXML UI override",
            "Standalone 3D model",
            "Standalone texture",
            "Standalone audio",
        ]));
        ui.set_ed_visibilities(model_of(&["Public", "FriendsOnly", "Private"]));
        ui.set_ed_profiles(model_of(&["decoration", "code"]));
        ui.set_ed_modtypes(model_of(&[
            "PlacableObject",
            "MelonloaderPlugin",
            "Userlib",
            "DataCenterMod",
        ]));
        // One browse page with a list switcher; own uploads live in Projects.
        ui.set_br_lists(model_of(&["Browse", "Subscribed", "Favorited"]));
        ui.set_br_sorts(model_of(&[
            "Updated",
            "Newest",
            "Top rated",
            "Trending",
            "Subscribed",
            "Title A–Z",
        ]));
        ui.set_se_langs(model_of(&[
            "System default",
            "English",
            "Deutsch",
            "Français",
            "Español",
            "Italiano",
            "日本語",
            "Polski",
            "Русский",
            "中文",
        ]));
        ui.set_steam_text("Steam: connecting…".into());
        ui.set_gregapi_text("gregAPI: probing…".into());
        ui.set_melonloader_text("MelonLoader: checking…".into());
        ui.set_login_visible(false);
        ui.set_modstore_available(false);
        ui.set_br_page(1);

        // Initial navigation: projects icon.
        Self::apply_icon_state(&ui, ICON_MODMANAGER, "mymods");

        // Background: Steam connect, then GregApi probes. No AppState
        // crosses threads here; the UI timer (owned by `main`) drains.
        // Disabled under `cfg(test)` so parallel unit tests creating `AppState`
        // do not race on the process-global Steamworks C++ singleton
        // (`SteamAPI_Init` / `SteamAPI_Shutdown`) or fire live HTTP probes.
        if !cfg!(test) {
            Self::spawn_probe(
                state.lock().expect("state").events_tx.clone(),
                Arc::clone(&probe_wake),
                true,
            );
        }
        {
            let mut guard = state.lock().expect("state");
            crate::actions::apply_ui_translations(&mut guard);
            crate::actions::refresh_projects(&mut guard);
            crate::actions::refresh_settings(&mut guard);
            // Crash recovery: files disabled by a killed vanilla session are
            // restored when no game process is running anymore.
            crate::actions::recover_parked_mods(&mut guard);
            // Initial scan so My Mods is populated from the first frame.
            // This must run after recovery: local_refresh may create an empty
            // Mods/ directory, which would otherwise block restoring the
            // manager's vanilla-disabled file manifest.
            crate::actions::local_refresh(&mut guard);
            // Game status starts stopped.
            guard.ui().set_game_running(false);
            let stopped = l10n::get(&guard.lang, "Game_StatusStopped").into();
            guard.ui().set_game_text(stopped);
        }
        crate::actions::check_melon_loader_on_start(&state);
        state
    }

    /// Switches icon + navigation items (Rust side of `icon-clicked`).
    pub fn apply_icon_state(ui: &MainWindow, icon: &str, page: &str) {
        ui.set_current_icon(icon.into());
        ui.set_current_page(page.into());
        let tr = ui.global::<crate::Tr>();
        match icon {
            ICON_MODMANAGER => {
                ui.set_nav_visible(true);
                ui.set_nav_title(tr.get_nav_modmanager());
                let mymods = tr.get_nav_my_mods();
                let browse = tr.get_nav_browse();
                let myplugins = tr.get_nav_my_plugins();
                let mylibs = tr.get_nav_my_libs();
                let modpacks = tr.get_nav_modpacks();
                let collections = tr.get_nav_collections();
                let problems = tr.get_nav_problems();
                let report = tr.get_nav_report();
                ui.set_nav_items(model_of_structs(vec![
                    ("mymods", mymods.as_str()),
                    ("browse", browse.as_str()),
                    ("myplugins", myplugins.as_str()),
                    ("mylibs", mylibs.as_str()),
                    ("modpacks", modpacks.as_str()),
                    ("collections", collections.as_str()),
                    ("problems", problems.as_str()),
                    ("report", report.as_str()),
                ]));
            }
            ICON_WORKSHOP => {
                ui.set_nav_visible(true);
                ui.set_nav_title(tr.get_nav_workshop_upload());
                let projects = tr.get_nav_projects();
                let new_project = tr.get_nav_new_project();
                let browse = tr.get_nav_browse();
                let subscribed = tr.get_nav_subscribed();
                let favorited = tr.get_nav_favorited();
                ui.set_nav_items(model_of_structs(vec![
                    ("browse", browse.as_str()),
                    ("subscribed", subscribed.as_str()),
                    ("favorited", favorited.as_str()),
                    ("projects", projects.as_str()),
                    ("new", new_project.as_str()),
                ]));
            }
            _ => {
                // Modstore needs no navigation (tabs suffice); settings is one page.
                ui.set_nav_visible(false);
                ui.set_nav_title("".into());
                ui.set_nav_items(model_of_structs(vec![]));
            }
        }
    }

    /// Applies probe results to the shell (gating included).
    pub fn apply_probe(
        ui: &MainWindow,
        steam_ok: bool,
        steam_user: Option<String>,
        steam_hint: String,
        gregapi_ok: bool,
    ) {
        let tr = ui.global::<crate::Tr>();
        ui.set_steam_known(true);
        if steam_ok {
            ui.set_steam_ok(true);
            let base = tr.get_status_steam_connected();
            ui.set_steam_text(
                format!(
                    "{base}{}",
                    steam_user.map(|u| format!(" · {u}")).unwrap_or_default()
                )
                .into(),
            );
        } else {
            ui.set_steam_ok(false);
            let base = tr.get_status_steam_disconnected();
            ui.set_steam_text(if steam_hint.is_empty() {
                base
            } else {
                format!("{base} · {steam_hint}").into()
            });
        }
        ui.set_gregapi_ok(gregapi_ok);
        ui.set_gregapi_text(if gregapi_ok {
            tr.get_status_gregapi_connected()
        } else {
            tr.get_status_gregapi_disconnected()
        });
        // Gating: GregApi red → login hidden, Modstore unavailable.
        let modstore_enabled = greg_core::models::settings::is_modstore_enabled();
        let available = gregapi_ok && modstore_enabled;
        ui.set_modstore_available(available);
        // Login is only offered when the API is reachable and no session exists.
        // (Session handling arrives with the OAuth callback flow.)
        ui.set_login_visible(gregapi_ok && !ui.get_profile_visible());
        if !available && ui.get_current_page() == "modstore" {
            Self::apply_icon_state(ui, ICON_MODMANAGER, "mymods");
        }
    }

    /// Spawns the connect + probe loop (30 s cadence, immediate on demand
    /// via the shared wake flag).
    fn spawn_probe(
        tx: Sender<UiEvent>,
        wake: Arc<std::sync::atomic::AtomicBool>,
        connect_first: bool,
    ) {
        use std::sync::atomic::Ordering;
        std::thread::spawn(move || {
            if connect_first {
                let backend =
                    greg_steam::backend::connect(greg_core::models::settings::DATA_CENTER_APP_ID);
                let _ = tx.send(UiEvent::BackendReady(Arc::from(backend)));
            }
            loop {
                if tx
                    .send(UiEvent::Probe {
                        gregapi_ok: probe_gregapi(),
                    })
                    .is_err()
                {
                    break;
                }
                // Sleep in 1 s slices so an on-demand probe wakes us early.
                for _ in 0..30 {
                    if wake.swap(false, Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        });
    }

    /// Re-reads Steam status into the shell (cheap local IPC).
    pub fn refresh_steam_status(&self) {
        let (ok, user, hint) = match self.backend.status() {
            BackendStatus::Available { user_name } => (true, Some(user_name), String::new()),
            BackendStatus::Unavailable { hint } => (false, None, hint),
        };
        let ui = self.ui();
        // Keep the GregApi side untouched; gating recomputed by caller.
        let gregapi_ok = ui.get_gregapi_ok();
        Self::apply_probe(&ui, ok, user, hint, gregapi_ok);
    }

    /// Requests an immediate live probe (Modstore nav, store refresh).
    pub fn request_probe(state: &Arc<Mutex<Self>>) {
        let flag = state.lock().expect("state").probe_wake.clone();
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Logs to buffer + file.
    /// Appends a log line from `&mut self` contexts (tick/drains).
    pub fn push_log(&mut self, line: &str) {
        self.log_line(line);
    }

    /// Appends a log line through a shared `&self`. Use this while the caller
    /// already holds the `AppState` guard: `append_log(state, ..)` re-locks the
    /// non-reentrant mutex and would deadlock the UI thread.
    pub fn log_line(&self, line: &str) {
        let line = FileLog::redact_diagnostic_text(line);
        if let Ok(mut lines) = self.log_lines.lock() {
            lines.push(line.clone());
            if lines.len() > 500 {
                lines.remove(0);
            }
        }
        self.file_log.info(&line);
    }

    /// Logs to buffer + file.
    pub fn append_log(state: &Arc<Mutex<Self>>, line: &str) {
        let line = FileLog::redact_diagnostic_text(line);
        let (lines, file_log) = match LOG_SINK.get() {
            Some((lines, file_log)) => (Arc::clone(lines), file_log.clone()),
            None => {
                let guard = state.lock().expect("state");
                (Arc::clone(&guard.log_lines), guard.file_log.clone())
            }
        };
        {
            let mut guard = lines.lock().expect("log lock");
            guard.push(line.clone());
            if guard.len() > 500 {
                guard.remove(0);
            }
        }
        file_log.info(&line);
    }

    /// Current log snapshot for the settings page.
    pub fn log_snapshot(&self) -> Vec<String> {
        self.log_lines
            .lock()
            .expect("log lock")
            .iter()
            .map(|line| FileLog::redact_diagnostic_text(line))
            .collect()
    }

    /// Localized string with the current language.
    pub fn tr(&self, key: &str) -> String {
        l10n::get(&self.lang, key)
    }
}

/// Live API probe: `GET {api}/api/v1/mods` must answer 2xx + JSON.
/// Redirects, error pages, timeouts and DNS failures all mean OFFLINE —
/// a bare domain answering (e.g. 307 → 503 parking) is not a live API.
fn probe_gregapi() -> bool {
    if !greg_core::models::settings::is_modstore_enabled() {
        return false;
    }
    let base = greg_core::models::settings::modstore_api_url();
    let url = format!("{}/api/v1/mods", base.trim_end_matches('/'));
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build();
    let Ok(client) = client else {
        return false;
    };
    match client.get(&url).send() {
        Ok(response) => {
            let status = response.status().as_u16();
            let is_json = response.json::<serde_json::Value>().is_ok();
            api_is_live(status, is_json)
        }
        Err(_) => false,
    }
}

/// Liveness rule, pure and unit-tested: only a successful JSON answer counts.
fn api_is_live(status: u16, body_is_json: bool) -> bool {
    (200..300).contains(&status) && body_is_json
}

/// String list → Slint model.
pub fn model_of(items: &[&str]) -> slint::ModelRc<slint::SharedString> {
    let model = std::rc::Rc::new(slint::VecModel::from(
        items
            .iter()
            .map(|s| slint::SharedString::from(*s))
            .collect::<Vec<_>>(),
    ));
    model.into()
}

/// Nav items → Slint model.
pub fn model_of_structs(items: Vec<(&str, &str)>) -> slint::ModelRc<crate::NavItem> {
    let model = std::rc::Rc::new(slint::VecModel::from(
        items
            .into_iter()
            .map(|(id, label)| crate::NavItem {
                id: id.into(),
                label: label.into(),
            })
            .collect::<Vec<_>>(),
    ));
    model.into()
}

#[cfg(test)]
mod probe_tests {
    use super::api_is_live;

    #[test]
    fn only_successful_json_counts() {
        assert!(api_is_live(200, true));
        assert!(api_is_live(201, true));
        assert!(!api_is_live(200, false));
        assert!(!api_is_live(307, true));
        assert!(!api_is_live(404, false));
        assert!(!api_is_live(503, false));
        assert!(!api_is_live(500, true));
    }
}
