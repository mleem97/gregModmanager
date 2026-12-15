# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Check or install a pinned Android APK on a selected ADB device with `gregcli loader-adb` and a verified embedded installer. The default interpreter is `python` on Windows and `python3` on Unix.

- Select a .NET 6–11 installation profile in desktop setup. The default is .NET 10. Configure a pinned mirror per profile with `GREG_RUNTIME_MIRROR_URL_NET<major>` and `GREG_RUNTIME_MIRROR_SHA256_NET<major>`.
- Show the verified bundle’s target framework in the desktop install preview.

- Read and verify embedded MelonLoader catalogs and select a loader ZIP by runtime major and platform for later deployment.
- Extract a verified loader ZIP with the `loader-profile-extract` CLI command.
- Preserve the selected CoreCLR loader path and digest in managed runtime installation previews.
- Require the verified CoreCLR profile when launching a managed game.
- Stage a verified local runtime bundle outside the game via `runtime-bundle-stage`.
- Install a verified local runtime bundle into a stopped game via `runtime-bundle-install`, retaining replaced files.
- Apply a reviewed runtime bundle from the desktop setup dialog and display the retained backup location.
- Allow the runtime preview to download a pinned HTTPS mirror asset instead of discovering a GitHub release.
- Move managed Workshop payloads out of the active workspace on unsubscribe while preserving their configuration.
- Keep the Workshop detail view responsive while Steam confirms a subscription change.
- Apply modpacks in the background and postpone game launches until the changes finish.

### Fixed

- Show the recovery directory when a pending runtime installation blocks validation, installation, or game launch.
- Recover a journaled interrupted runtime installation before launching Data Center from the desktop app.

### Release distribution

- Publish stable GitHub Releases automatically after successful main-branch
  checks and Windows/Linux package builds; omit the incompatible Alpine APK.
- Prepare Windows installers and Linux packages with upgrade-safe installation,
  GitHub release publishing, and an in-app update check.

### Changed

- Open Workshop discovery from the sidebar and prioritize search, installation,
  and the return to My Mods.
- Link runtime-related launch errors to setup and verify the selected game's
  installed runtime files locally.

- Give Mods, Plugins and Libraries one searchable list, status filtering and
  direct access to the appropriate catalog when empty.

- Show actionable game-start errors in the window, distinguish starting without
  mods, identify the Assembly Fixer installation button accurately, and ask
  before stopping a game started outside the manager.
- Migrated the quality/build matrix to Jenkins, then restored GitHub Actions
  for builds and stable releases while Jenkins is inactive. Coverage uploads
  and notifications still require replacement jobs.

- Unified the manager base under `$HOME/GregModmanager` (custom bases retained),
  with Configs, Logs, Workshop, GameModding and ModConfigs; added cached SQLite
  settings with legacy import and a reviewed base-switch dialog.
- Added controlled Workshop installation into managed Mods/Melons/UserLibs,
  typed Modstore installs and a shared publishing configuration for both services.
- Added an editor build-test dialog with real SDK diagnostics and dependency paths.
- Moved local content scanning off the UI thread and cached search results;
  replaced synthetic preview pixels with bounded real image decoding and caches.
- Added verified managed-runtime launch gating and a reviewable external
  gregCore/Companion/loader integration patch; live runtime verification remains
  a deployment prerequisite.
- Added optional loader integrity verification to the managed-runtime descriptor,
  verified runtime-bundle download and a shared bundle-validation CLI. Runtime
  installation and updates are not yet available.
- Added a localized runtime setup preview in Settings. Installation stays
  disabled until the runtime passes the required security and game tests.

- Replaced Steam, gregAPI and MelonLoader status dots with uniformly sized,
  monochrome service logos, including the upstream MelonWiki logo. Icons show
  red for unavailable, gray for unknown/checking and green for available.
- Updated the application logo and window icon (`G.svg`).
- Expanded `.env.example` with runtime/CI settings, separate proposed Discord
  destinations, Grafana/Loki credentials and GitHub/Bugsink/MantisNext/Plane
  integration configuration; documented active consumers and full-sync gaps.

### Added

- Select multiple Workshop entries across result pages, review the selection,
  and install it with results for each item.

- Import local ZIP packages alongside files and folders. The library shows
  imported packages as a single entry.

- Manually add files and custom folders from existing libraries to managed
  Mods, Plugins and Libraries without replacing existing content.

- "Browse Plugins" modal and "Install Plugins" button in the "My Plugins" view: "Browse Plugins" lets users select and install official MelonLoader plugins (`Il2CppAssemblyFixerPlugin.dll`, `gregPlugin.Companion.dll`, `gregPlugin.ExplorerBridge.dll`, `gregPlugin.SteamModfix.dll`), while "Install Plugins" automatically downloads and installs the latest release of the IL2CPP Assembly Fixer directly from Datacentermods (`git.datacentermods.com`) with automatic fallback to GitHub releases.
- Two-tier Steam Workshop metadata and preview image resolver (`greg-steam::web_api` + `WorkshopService::item_details` / `fetch_item_metadata_and_preview`): queries local Steamworks IPC first and falls back to the Steam Web API (`IPublishedFileService/GetDetails/v1/` + `ISteamRemoteStorage/GetPublishedFileDetails/v1/` + `ISteamUser/GetPlayerSummaries/v0002/`) when an optional Steam Web API key is configured, with asynchronous preview image downloading and full `BrowsePage` UI integration (including direct lookup by Workshop Item ID such as `3741628037`).
- Complete 100% Internationalization (i18n) across the Slint frontend (`Tr` global singleton in `ui/i18n.slint`) and Rust backend (`greg-core::l10n` across all 9 supported languages `en`, `de`, `fr`, `es`, `it`, `ja`, `pl`, `ru`, `zh` with transparent English fallback and live language switching in `SettingsPage`).
- "Install Libraries" button (`+`) and modal in the "My Libs" view to select and install the 9 gregFramework runtime libraries (`Acornima.dll`, `Jint.dll`, `LiteDB.dll`, `Mono.Cecil.dll`, `MoonSharp.Interpreter.dll`, `NLayer.dll`, `Newtonsoft.Json.dll`, `Python.Runtime.dll`, `dnlib.dll`) into `{GameRoot}/UserLibs` (from local NuGet cache or NuGet v3 flat container), plus case-sensitive Linux scanning of `UserLibs`.
- Cross-platform build infrastructure: `build-profiles/` (9 targets), `schemas/build-manifest.schema.json`, `build-images/` container definitions, `smoke/` programs, and `cargo xtask profiles|validate`.
- Documentation: `docs/PLATFORMS.md`, `docs/APPLE-SDK-LICENSING.md`, `docs/CONTAINERS.md`, `docs/CI-CD.md`, `docs/TROUBLESHOOTING.md`, `docs/ROADMAP.md`.

- Optional error reporting via Bugsink (Sentry-SDK compatible) for the CLI,
  enabled by setting `BUGSINK_DSN` / `SENTRY_DSN`.
- New crates `eu-greg-error-reporting` and `eu-greg-bug-report-form` with structured error reports and bug-report form model/validation.
- Fixed `cli-main` crate import alias for steam integration and removed stray doc comments causing clippy errors.
- CI: Codacy code coverage — workspace-weites LCOV-Report via `cargo tarpaulin`, hochgeladen mit dem Codacy
  Coverage Reporter bei jedem Push/PR (Job `coverage` in `rust.yml`); benötigt das Geheimnis `CODACY_PROJECT_TOKEN`.
### Fixed

- Prevent a crash when logging the warning that blocks installation while
  the game is running, and show the warning on the Workshop page.
- FULL-RUST configuration alignment: devcontainer moved from the .NET/Avalonia
  SDK image to a Rust (rustup + Slint) image with the Rust VS Code extension;
  release-changelog version promotion now bumps the workspace `Cargo.toml` (the
  referenced .NET project no longer exists); the stale C# GitHub build workflow
  was removed and the release-train CI (promote/train + quality gates) moved
  into the byte-identical Forgejo/Gitea workflow set; build wrapper, Steam/Proton
  notes, and documentation were aligned to the Rust workspace.
- Residual C# era tooling removed after the full-Rust migration: obsolete
  .NET/Avalonia build scripts (builder menus, PowerShell build helpers, Avalonia
  package scripts, apt/local-test/Linux-package scripts) deleted; quality gates
  (`scripts/greg-gates.sh`) reduced to the Rust toolchain path; Codacy
  language/tool configuration switched from C# to Rust; Windows installer
  signing/installer documentation aligned to the Rust-era scripts.

- Der Modmanager wurde nach einem Spielstart unbenutzbar — es gab keinen
  funktionierenden Weg, das Spiel aus der App zu stoppen. `stop_game()`
  killt laufende Game-Prozesse und reconnectet Steamworks danach; der
  Stop-Button im Header ersetzt die Start-Buttons während ein Spiel läuft.

### Added

- Local developer workflow scripts in `scripts/` (quality gate, dev build, app
  start from source, headless CLI, release builds incl. Windows/Linux/macOS) and
  the recurring local-workflow inventory in `AUDIT_LOCAL_DEV_WORKFLOWS.md`.
- Universal Report Assistant: new central `Report` tab in the modmanager
  navigation (replaces the former bug-only link-out entry). Category
  selection (bug, crash, feature, improvement, performance, compatibility,
  UI/UX, documentation, installation, configuration, security, other),
  free-text description and category-dependent fields (steps, expected /
  actual behavior, logs, environment), plus a generated Markdown preview
  with validation, secret redaction and log truncation from the new
  `greg-core::report` domain. Submission to GitHub issues follows in a
  later phase; the local fallback tracker hand-off stays available.
- Universal Report Assistant foundation completed: versioned shared report
  schema (`REPORT_SCHEMA_VERSION`, report id, creation timestamp, source
  product, transmission mode, submission state, external issue reference),
  typed submission lifecycle (`draft` → `in_progress` → `submitted` / `failed`
  / `cancelled`) and transmission modes (`user_direct` / `operator_service` /
  `local_export`), environment snapshot (OS + app version) auto-collected for
  new drafts, optional user-provided environment override, optional
  additional context section in the generated issue body, and local Markdown
  export (`greg_core::report::export_markdown`) via user-chosen save location.
- Universal Report Assistant UI: submission state surfaced in the page,
  attachment intake (validated user-selected file names) and a submission
  confirmation step before any delivery attempt; local export writes the
  sanitized Markdown body to disk. Submission via direct GitHub or operator
  service channels is intentionally not claimed before the backend report
  intake is deployed; the local export remains the supported delivery path.
- Universal Report Assistant: env-gated GitHub issue delivery implemented via
  the GitHub Issues API (`POST /repos/{repo}/issues`) using
  `GREG_GITHUB_TOKEN` + `GREG_GITHUB_ISSUE_TARGET_REPO`; delivery is only
  attempted when the credentials are configured, otherwise the local export
  fallback remains active. Committed `.env.example` documents the
  configuration keys for builds and CI (secrets are never committed).

- Experimental macOS support for Steam library discovery, Unity `.app` game
  bundles, and macOS process supervision. Native Mac validation, signing, and
  notarization remain release prerequisites.
- Lucide icons everywhere (`lucide-slint` 1.49.1 as build dependency,
  `@lucide` Slint library in `build.rs`, shared `ui/icons.slint`
  `AppIcon` wrapper): icon bar, window buttons, list rows, status and
  check indicators, pager and toolbar buttons. All unicode glyphs and
  emoji (icon bar, window controls, Prev/Next, check marks, severity
  markers, workshop star ratings) are replaced by Lucide icons.
- My Mods / Plugins / Libs are split into Active and Disabled sections,
  each with its own count and a fixed-frame scroll box, so long mod
  lists scroll inside their box instead of growing past the window.
- Unified `GregButton` (ghost/primary/danger + optional Lucide icon)
  and `ListCard` components in `ui/theme.slint`: all pages share the
  same button, list, card and dropdown look, with a subtle neumorphic
  touch (10px radius, faint top highlight, soft shadow).
- Linux cleanup (`gregmodmanager-cleanup.sh`, runs on DEB pre/post
  install) now also removes orphan `gregmodmanager-local-test` start
  menu entries, binaries and `/opt` leftovers, plus stale user-level
  `gregmodmanager.desktop` copies whose `Exec` no longer points at the
  packaged `/usr/bin/gregmodmanager`. Only the DEB installation
  remains in the start menu.
- GitHub Actions release workflow for native Windows installer/portable,
  Linux portable/packages, and experimental macOS x64/arm64 artifacts;
  `v*` tags publish the collected artifacts as a GitHub Release. Forgejo
  workflows remain Linux-only.

### Added

- Modstore publish: `gregcli publish --to modstore` (API token via
  `--token`/`GREG_MODSTORE_TOKEN`, `--mod-id`, `--category`, `--license`,
  `--api-url`, `--file`) and an editor "Modstore Upload" button sharing
  one flow (`greg-modstore::publish`: zip `content/`, presigned URL, PUT,
  submit). The Modstore id persists in `metadata.json` (`modstore_id`)
  for updates; outcome names mod, release and scan status.
- Supervised game launch: Start Game (without mods) and With Mods start the
  game exe directly as a tracked child (PID, play time, exit code in log and
  status bar) with a header Stop button. The Steamworks session releases
  before the start and reconnects after exit, so Steam no longer sees the
  game as running through the manager. Stale game processes block a new
  start and can be killed via Stop (also from the Problems inbox).
- Real vanilla mode: Start Game temporarily renames active mod assemblies to
  `.disabled` inside `Mods/` and restores them on game exit; leftovers from
  killed sessions recover at the next start. Mod changes (toggle, remove,
  pack apply) are refused while the game runs.

### Fixed

- Vertically centered the top-bar buttons so their top and bottom padding is balanced.
- Fixed startup recovery incorrectly leaving the Mods folder parked after a vanilla launch.
- Vanilla mode now keeps all mods inside `Mods/` and only disables active assemblies.

- The manager now checks for MelonLoader during startup and blocks only the
  With Mods action when it is missing; the regular Start Game action remains
  available for a vanilla launch.
- The header now has two unambiguous launch actions: Start Game runs
  without local mods, while With Mods explicitly enables the installed mods.
  The redundant No Mods button was removed.
- Linux now starts the Windows game directly through the installed Proton
  runner with `SteamAppId`/`SteamGameId`, avoiding Steam's self-launch
  `AppError_16` because the manager already owns the game's AppID.
- Linux Proton launches now set `WINEDLLOVERRIDES=version=n,b`, allowing
  MelonLoader's native proxy to load so With Mods actually initializes
  MelonLoader, gregCore, and the installed mods.
- Linux Steam/Proton launches now wait for all background Steamworks handles
  to shut down before requesting the game, preventing Steam's "game already
  running" / `AppError_16` state from the manager process.
- Layout: all list pages (My Mods/Plugins/Libs, Problems, Modpacks/
  Collections, Projects, Workshop Browse, Modstore Catalog/Updates) fill
  the viewport and scroll their list regions internally (`ScrollView` +
  stretch) instead of growing past the window; verified with 30–40-row
  headless screenshots. The content wrapper no longer uses
  `alignment: start` (it ignored stretch and collapsed scroll boxes).

### Changed

- Header buttons (Start Game, With Mods, Login) are now flat
  custom `TopBarButton`s: transparent at rest, slightly lighter
  (`container-high`) on hover.

## [1.7.1] - 2026-09-28

### Fixed

- Modstore E2E (live `datacentermods.com` verified 2026-09-28): catalog
  (`GET /api/v1/mods`), updates (`POST /api/v1/mods/updates/check`),
  collections (`GET /api/collections`), upload (`POST /api/upload-url` +
  `POST /api/mods/submit`, 401 without Bearer) and the OAuth browser flow
  (`GET /auth/login` → 307, `POST /auth/token`, `POST /auth/logout`)
  match the desktop client. Store is live but empty
  (`{"schemaVersion":1,"mods":[]}`).
- OAuth session restore no longer accepts a `200 null` get-session body:
  `BetterAuthClient::verify_session` is fail-closed and accepts both the
  flat `{id, email}` shape and BetterAuth's `{user, session}` wrapper.
  Expired/invalid tokens now force a fresh browser login instead of a
  stale session.

## [1.7.0] - 2026-09-28

### Added

- Modmanager core loop: My Mods/Plugins/Libs (enable/disable/remove),
  local Modpacks (create, apply, export/import) and shareable Steam-like
  Collections, Problems inbox with jump actions, Report-a-Bug tracker link.
  Browse unifies Browse/Subscribed/Favorited with auto-load (My Uploads
  removed — own uploads live in Projects).
- `cargo xtask dist`: portable release packages with native Steam libraries
  staged next to the binaries — Windows `steam_api64.dll` (`.zip`),
  Linux `libsteam_api.so` (`.tar.gz`), macOS `libsteam_api.dylib` (`.tar.gz`),
  plus `steam_appid.txt`, docs, and SHA-256 sidecars. Cross-builds via
  `--target` (win-x64 verified with mingw).
- Rust workspace restart (`feat/rust-workspace`): `greg-core` (models, Keep a
  Changelog/SemVer, Markdown→Steam-BBCode, upload checks, l10n en/de),
  `greg-platform` (workspace, prefs, logs, protocol, repro bundles, telemetry),
  `greg-steam` (`steamworks` crate backend with publish/browse/subscribe/
  download), `greg-modstore` (catalog, updates, atomic installs, intents,
  auth), `greg-loader` (game adapters, health checks, sync, channels,
  installers, templates), `greg-cli` headless publish/status/list, `greg-app`
  Slint main window (icon bar, conditional navigation, Steam/GregApi status
  bar with Modstore gating), and `xtask`. C# sources moved to
  `.reference/modmanager-old/`.

- Dual CI: `.gitea/workflows/` added as byte-identical copy of
  `.forgejo/workflows/` (Gitea Actions alongside Forgejo Actions, guarded by a
  `parity` job). GitHub has no workflows directory and runs no automation —
  it is a read-only archive mirror only.
- File-based project docs: `README.md` (Markdown) is the description source and
  `CHANGELOG.md` (Keep a Changelog + SemVer) is the changelog source. Steam
  uploads get converted BBCode/plain text automatically — the Modstore keeps
  native Markdown. The changelog section matching `metadata.json`'s version is
  auto-read, so updates need no manual input in the app or `--changelog` flag.
  New template projects ship both files; upload checks validate SemVer and the
  Keep a Changelog format.
- Workshop gallery upload: editor screenshots (`additional_previews`) are
  attached in a second update after publish (≤ 1 MiB each, larger/missing
  files logged and skipped). Steam appends gallery files (no replace API).
- Workshop gallery download: import fetches an item's gallery into
  `screenshots/` and records it in `additional_previews`.
- Modstore API calls use the OAuth session: catalog and update checks send
  the access token as Bearer when logged in (release downloads stay
  unsigned CDN URLs).
- List thumbnails: My Mods shows sibling previews (`Foo.png`/`.jpg` next
  to the file), Projects shows the project preview file, the editor shows
  a large preview box, and Browse/Modstore download remote previews into
  a cache in the background (placeholder box until loaded).

### Changed

### Deprecated

### Removed

### Fixed

- Main-window page layout: content pages are compact and top-anchored again
  (no void above lists, no bottom-anchored rows). Root causes: the content
  wrapper packed stretch-less pages at the end, `vertical-stretch` on
  fixed-content list containers only propagated tallness upward while bare
  status texts absorbed the free space mid-page, and `TabWidget` sized its
  `Flickable` tab content to zero height. The Modstore now uses custom tab
  buttons with conditional content panels instead of `TabWidget`.
- My Mods auto-scan: reopening/refreshing a local page re-scans the content
  directories on change (signature-based change detection).
- Upload freeze fixed: project sync-state hashing (SHA-256 over every
  `content/` byte) ran synchronously on the UI thread on every Projects
  refresh/save/Upload click, freezing the app for large mods. Hashing now
  runs in a background job with a sync-state cache — lists paint instantly
  ("?" while unknown) and flip to SYNCED/UPDATED! when the job drains.
  Covered by the `project_sync_hashes_off_ui_thread` regression test.
- Empty changelog no longer blocks the first publish (warning only), and
  a blocked Save & Upload now names the failing checks in the status line
  instead of doing nothing. Worker panics surface as failed outcomes.
- Health check looks for `Mods/gregCore.dll` (renamed assembly).
- OAuth session flow: `greg://auth/callback` (plus legacy `greg://v1/…`)
  handled at startup and forwarded from second instances (single-instance
  guard + handoff file), request-id validation, session restore on boot,
  profile card + session menu (My Mods, Upload, Settings, Logout).
- Rust CI (`rust.yml`, byte-identical in `.forgejo/` + `.gitea/`): fmt,
  clippy, tests, Linux dist build, Windows cross-build.

### Security

## [1.6.1] - 2026-09-25

### Added

- Unified open-source documentation layout (gregCore template): `LICENSE`
  (Apache 2.0 — replaces the undocumented MIT claim), `VERSION` file as the
  single source of truth (`.csproj` stays in sync as fallback, CI reads
  `VERSION` first), `CONTRIBUTING.md`, `QUICKSTART.md`, and a rewritten
  `README.md` with for-the-badge badges, links, compatibility, features,
  installation, dependencies, credits, and team sections.
- Forgejo Actions CI in `.forgejo/workflows/` (build, test, Linux packages,
  Forgejo releases, one Discord notification per run). Windows artifacts are
  cross-built on Linux runners; the Inno Setup EXE is best-effort under Wine.
- Headless publish accepts `--changelog <text>` (alias `--change-note`) so
  Steam Workshop updates carry a change note for version control.

- Shared Terminal Core components for secondary, compact, danger, and active-tab
  buttons as well as reusable card and content-surface containers.
- Docker Buildx targets for deterministic test runs, Windows cross-publish,
  and macOS x64/arm64 cross-publish; a Windows-container Dockerfile is
  available for compatible Windows Docker hosts.
- SSH-based workflow to build, test, and prepare a manual GUI test on a real
  macOS host from a Linux development machine.
- Source-backed user, creator, contributor, build, and codebase documentation
  now identifies its scope, evidence, maintainer ownership, and review triggers.
- Headless Workshop publishing, the mode-dependent Steam Workshop Mod Store,
  local session storage, telemetry defaults, and reproduction-bundle privacy
  boundaries are documented.

### Fixed

- **Linux Steam publish**: replaced the broken Facepunch `Editor` publish path
  with direct native `ISteamUGC` calls via reflection (`NativePublishAsync`).
  `SetItemContent`/`SetItemPreview` through the `Editor` wrapper returned
  `FileNotFound` on Linux even though every file existed and was readable.
  The preview is staged to a temp copy before the upload (locked originals —
  file manager, image viewer, or our own UI — no longer block Steam), live
  progress and elapsed time are reported during the upload, and the wait loop
  exits early on `CommittingChanges` instead of hanging. `TrimmerRoots.xml`
  is now referenced from the Avalonia project so trimmed release builds keep
  the `ISteamUGC` update methods.
- **Linux Steam connection**: replaced the bundled Linux `libsteam_api.so` /
  `libsteam_api64.so` (Steamworks SDK 1.62 interface set, `SteamApps_v009`) with
  the SDK 1.61 build (`SteamApps_v008`/`SteamFriends_v017`) matching
  `Cherry.Facepunch.Steamworks 2.5.0`. `SteamClient.Init` failed with
  `EntryPointNotFoundException` before, so the app permanently showed
  "Steam Disconnected" on Linux; Workshop browse, subscribe, and publish work
  again against a running Steam client.
- **Project editing**: each project card now has an explicit Edit/Bearbeiten
  button (reliable `Click` handling alongside tap-to-open). Opening a project
  can no longer fail silently: navigation and load errors are logged and shown
  as a dialog instead of leaving the Projects page without feedback.
  Navigation resolves the main window via the DI singleton with a visual-tree
  fallback.
- **Merged Projects/My Uploads page**: the separate My Uploads page is gone.
  The Projects page now has two tabs — local projects (search, refresh, edit)
  and Workshop uploads (refresh, import selected, edit/add-update/download/view
  on Steam, paging). Importing an item refreshes the local list and opens the
  editor directly. The sidebar entry and profile-menu link point here.
- **Steam native-load diagnostics**: `SteamApiNativeLoader` now records every
  searched candidate path, so the "not found" hint actually lists where the
  loader looked instead of an empty path list.
- **Modstore authentication routing**: desktop login, token exchange, logout,
  and Better Auth now use `datacentermods.com` as the primary service and
  fail over to the trusted `datacentermods.home` endpoint only when the public
  endpoint is unreachable or unavailable.
- **Steam fallback**: invalid Steam API initializations no longer cause project
  opening or the My Uploads list to crash; local projects remain editable when
  Workshop metadata cannot be refreshed.
- **Workshop editing**: the editor and Mod Store now use consistent tab and
  action states, while item actions remain usable on narrow desktop windows.
- **Linux Steam detection**: native Steam API discovery now also checks the
  Flatpak Steam installation and accepts whitespace-formatted Steam library
  VDF files.
- **Linux release artifacts**: portable CI builds exclude the Windows Steam DLL
  and include both supported Linux Steam API library names.
- **Linux protocol registration**: desktop entries correctly quote application
  paths and refresh the actual applications directory.
- **CI Build Error**: Replaced MAUI `Preferences.Default` and Avalonia `SettingsPage` references in Core services with platform-agnostic `S.Preferences` and `AppSettings` APIs, restoring Windows/Linux build compatibility.
- **Build consistency**: aligned GitHub Actions with the SDK pinned in
  `global.json`, updated non-MelonLoader package/action dependencies, and
  replaced the stale root Linux build pipeline with a compatibility wrapper.
- **Build usability**: corrected the interactive Bash builder's release-script
  paths and host-specific commands.

### Removed

- GitHub Actions workflows (`.github/workflows/`): GitHub is now a read-only
  mirror, all automation lives in `.forgejo/workflows/`. The standalone
  Discord release workflow is gone — the main pipeline sends exactly one
  Discord message per completed run.

## [1.6.1] - 2026-06-29

### Fixed

- **CI Build Error**: Replaced MAUI `Preferences.Default` and Avalonia `SettingsPage` references in Core services with platform-agnostic `S.Preferences` and `AppSettings` APIs, restoring Windows/Linux build compatibility.

### Added

- **JSON Source Generation (AOT Support)**: Centralized registry in `AppJsonContext.cs` for all serialized models (`AuthResponse`, `DebugLogPayload`, `RalphTaskStatus`, `AssetModMetadata`, etc.) to ensure stability in trimmed builds.
- `global.json`: Pinned .NET SDK to 9.0.313 for build reproducibility and to bypass broken preview SDKs.
- `DESIGN.md` documenting the **Terminal Core** design system (colors, typography, layout grid, component specs, forbidden patterns).
- `EXTERNAL_DEPENDENCIES.md` fully updated to reflect Avalonia UI / .NET 9 stack and current repository layout.

### Changed

- **AOT Optimization**: Migrated `BetterAuthService`, `TelemetryService`, `RalphSyncService`, and `WorkspaceService` to use source-generated JSON serialization, eliminating `IL2026` trim warnings.
- **Compiler Warning Cleanup**: Refactored `SafeProcess`, `SessionManager`, and `SteamUgcPreviews` to resolve `CS1998` (async missing await).
- **Null Safety**: Updated `SettingsPage`, `NewProjectPage`, and `ProjectsPage` to resolve `CS8618` (uninitialized non-nullable fields) in Avalonia views.
- **Build artifacts naming convention** changed to `gregModmanager-{semVersion}{-pre}{-OS}.{ext}` across all platforms (Windows EXE/ZIP, Linux tarball/packages).
- `README.md` updated with **GitHub Actions status badges** (Build & Release, Linux Packages) in `for-the-badge` style.
- `README.md` now references official ecosystem hubs [gregframework.eu](https://gregframework.eu) and [datacentermods.com](https://datacentermods.com).
- `AGENTS.md` paths updated to match `src/` / `tests/` / `build/` directory layout.

### Fixed

- `build/builder.ps1` — renamed `Pause-AnyKey` to `Wait-KeyPress` to comply with PowerShell approved verbs (PSScriptAnalyzer).
- `build/installer/sign-authenticode.ps1` — `$PfxPassword` changed to `[Security.SecureString]`; automatic variable `$args` renamed to `$signArgs`.
- `build/scripts/linux/build-avalonia-packages.sh` — package names now follow consistent `gregModmanager-*-Linux.*` scheme.
- `.github/workflows/build-and-release.yml` — artifact upload/download globs aligned with new naming convention.
- `.github/workflows/linux-packages.yml` — artifact paths aligned with new naming convention.
- All build scripts, installer script, and CI workflows updated to support `-pre` suffix for prerelease/dev-branch builds.

## [1.5.1] - 2026-05-05

### Added

- Pre-release detection in build scripts: non-main branches and SemVer prerelease identifiers append `-pre` to artifact names.
- `build/scripts/linux/build-avalonia-packages.ps1` now forwards `-IsPre` flag to the underlying shell script via WSL.

### Changed

- Build output directory consolidated under `build/installer/Output/` (Windows) and `artifacts/` (Linux).
- `Get-ProjectVersion` helper in `build.ps1` now returns `IsPre`/`PreSuffix` properties for downstream naming.

### Fixed

- CI artifact attestations now point to correct artifact paths after rename.

## [1.5.0] - 2026-05-05

### Added

- **Avalonia UI 11.2 migration** — complete rewrite of the desktop UI layer replacing the legacy MAUI stack.
- **Linux packaging support** — DEB, RPM, Arch packages via `nfpm`; tar.gz portable builds for `linux-x64`.
- **Linux headless CLI support** — Steam Deck compatible mod management without GUI.
- **GitHub Actions CI/CD** — native Linux build job, artifact attestation, and optional GHCR container publishing.
- **Code signing pipeline** — Authenticode signing with ephemeral self-signed fallback for local builds; PFX support in CI.
- **Steamworks integration** — `Facepunch.Steamworks` for game root auto-detection and Workshop publishing.
- **Beta plugin source** — server API integration for beta plugin distribution.
- **SubDirectoryFixer** — MelonLoader `net6.0` plugin built and bundled during publish.
- **Localization** — multi-language resource files (en, de, es, it, ja, pl, ru, zh) with `GregModmanager.Localization.S` accessor.
- **Inno Setup installer** — Windows Setup EXE with automatic uninstall of older versions.
- **Interactive builder** — `build/builder.ps1` and `build/builder.sh` with Terminal Core styled CLI menu.
- **Unit tests** — xUnit project with `ContentStats` coverage and project sanity checks.

### Changed

- **Project layout restructured** to `src/` / `tests/` / `build/` for maintainability.
- Single source of truth for version: `src/GregModmanager.Avalonia/GregModmanager.Avalonia.csproj`.
- Size-optimized publish: `<PublishTrimmed>true</PublishTrimmed>`, `<TrimMode>full</TrimMode>`, `<PublishSingleFile>true</PublishSingleFile>`.

### Fixed

- **Security** — URL validation added to `Process.Start` to prevent insecure process launches.
- **Security** — secure process launch and URL opening hardened across all entry points.
- `steam_api64.dll` excluded from Authenticode signing loops (not a valid PE for signing).
- `nfpm` installation switched to GitHub releases due to broken apt repository.

## [1.0.3] - 2026-04-07

### Added

- Discord release notification workflow for Windows builds.
- Comprehensive GitHub issue templates (bug report, crash report, documentation, feature request, installer problem, performance, questions).
- Code-signing status documentation in README.
- Self-signed setup workflow for local development.

### Changed

- CI workflow enforces signed release gates before Discord notification.
- README updated with sponsorship information and badges.

### Fixed

- Windows build now signs app EXE before packaging into the installer.
- Test artifacts excluded from publish output.

## [1.0.2-pre.2] - 2026-04-07

### Fixed

- Pre-release packaging and workflow alignment fixes.

## [1.0.2-pre.1] - 2026-04-07

### Added

- Initial prerelease packaging pipeline.

## [1.0.0] - 2026-04-07

### Added

- Initial public release migrated from the GregTools monorepo to a standalone repository.
- ModManagerPage UI with store, installed, favorites, and diagnostics views.
- Project creator with real source code templates (`.csproj`, `.cs`) for ModStore and Workshop.
- Complete template coverage: UXML, Models, Textures, Audio.
- Authentication and install intent handling.
- Multi-language support infrastructure.
- WebView2 user data folder configuration.
- Logging and crash reporting across multiple pages.
- Directory writable checks and improved error handling.

---

[Unreleased]: https://github.com/mleem97/gregModmanager/compare/v1.5.1...HEAD
[1.5.1]: https://github.com/mleem97/gregModmanager/compare/v1.5.0...v1.5.1
[1.5.0]: https://github.com/mleem97/gregModmanager/compare/v1.0.3...v1.5.0
[1.0.3]: https://github.com/mleem97/gregModmanager/compare/v1.0.0...v1.0.3
[1.0.0]: https://github.com/mleem97/gregModmanager/releases/tag/v1.0.0
