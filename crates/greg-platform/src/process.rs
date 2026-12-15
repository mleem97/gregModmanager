//! Safe process / URL / folder launching (`SafeProcess` port).

use std::path::Path;

use crate::error::{PlatformError, Result};

/// Opens a URL in the default browser.
pub fn open_url(url: &str) -> Result<()> {
    open::that(url).map_err(|e| PlatformError::Other(format!("cannot open URL: {e}")))
}

/// Opens a folder in the system file manager.
pub fn open_folder(path: &Path) -> Result<()> {
    open::that(path).map_err(|e| PlatformError::Other(format!("cannot open folder: {e}")))
}

/// Reveals a file in the system file manager (falls back to its folder).
pub fn reveal_file(path: &Path) -> Result<()> {
    if open::that(path).is_ok() {
        return Ok(());
    }
    match path.parent() {
        Some(dir) => open_folder(dir),
        None => Err(PlatformError::Other("no parent folder".into())),
    }
}

/// Launches an executable with arguments (detached).
pub fn launch_app(exe: &Path, args: &[String]) -> Result<()> {
    std::process::Command::new(exe)
        .args(args)
        .spawn()
        .map(|_| ())
        .map_err(|e| PlatformError::Other(format!("cannot launch {}: {e}", exe.display())))
}

/// Launches a Windows Steam game through the installed Proton runner on Linux.
///
/// Calling `steam -applaunch` is not suitable here: this process itself uses
/// the game's AppID for Workshop access, so Steam sees the manager as the
/// already-running game. Starting Proton directly avoids that duplicate app
/// launch while the injected IDs still let the game initialize Steamworks.
#[cfg(target_os = "linux")]
pub fn launch_proton_app(exe: &Path, game_root: &Path, app_id: u32) -> Result<()> {
    spawn_proton_tracked_with_env(exe, game_root, app_id, &[]).map(|_| ())
}

/// Starts Proton with child-only environment overrides and tracks its runner.
#[cfg(target_os = "linux")]
pub fn spawn_proton_tracked_with_env(
    exe: &Path,
    game_root: &Path,
    app_id: u32,
    environment: &[(std::ffi::OsString, std::ffi::OsString)],
) -> Result<TrackedChild> {
    let common_dir = game_root
        .parent()
        .ok_or_else(|| PlatformError::Other("game path has no steamapps/common parent".into()))?;
    let library_root = common_dir
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| PlatformError::Other("cannot determine Steam library root".into()))?;
    let client_root = steam_client_root(library_root);
    let proton = find_proton_runner(common_dir).or_else(|original_error| {
        if client_root == library_root {
            return Err(original_error);
        }
        find_proton_runner(&client_root.join("steamapps/common"))
    })?;
    let compat_data = library_root
        .join("steamapps/compatdata")
        .join(app_id.to_string());
    std::fs::create_dir_all(&compat_data)
        .map_err(|e| PlatformError::Other(format!("cannot create Proton prefix: {e}")))?;

    // Steamworks uses these variables to recognize the game when it was not
    // started by Steam's `-applaunch` command. They are intentionally set on
    // the Proton child only; they must not change the manager's own process.
    let mut command = std::process::Command::new(&proton);
    command
        .arg("run")
        .arg(exe)
        .current_dir(game_root)
        .env("SteamAppId", app_id.to_string())
        .env("SteamAppID", app_id.to_string())
        .env("SteamGameId", app_id.to_string())
        // Steam's Proton launch wrapper sets this for MelonLoader's native
        // version.dll proxy. Without it the game starts, but MelonLoader is
        // silently skipped even though the installation is present.
        .env("WINEDLLOVERRIDES", "version=n,b")
        .env("STEAM_COMPAT_DATA_PATH", &compat_data)
        .env("STEAM_COMPAT_INSTALL_PATH", game_root)
        .env("STEAM_COMPAT_CLIENT_INSTALL_PATH", &client_root);
    for name in [
        "GREGMODMANAGER_MANAGED",
        "GREGMODMANAGER_ROOT",
        "GREGMODMANAGER_SESSION",
        "GREGMODMANAGER_READY",
        "GREGMODMANAGER_DESCRIPTOR_SHA256",
        "MELONLOADER_EXPECTED_PROFILE",
    ] {
        command.env_remove(name);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.envs(environment.iter().cloned());
    let child = command.spawn().map_err(|e| {
        PlatformError::Other(format!(
            "cannot launch {} through Proton ({}): {e}",
            exe.display(),
            proton.display()
        ))
    })?;
    let pid = child.id();
    Ok(TrackedChild {
        child,
        pid,
        started_at: std::time::SystemTime::now(),
    })
}

/// Maps an absolute Linux path into Proton's standard Z: host filesystem drive.
/// Native children receive the unchanged platform path.
pub fn path_for_child(path: &Path, windows_game: bool) -> Result<std::ffi::OsString> {
    #[cfg(target_os = "linux")]
    if windows_game {
        if !path.is_absolute() {
            return Err(PlatformError::Other("Proton paths must be absolute".into()));
        }
        let text = path
            .to_str()
            .ok_or_else(|| PlatformError::Other("Proton path must be Unicode".into()))?;
        if text.contains(['\\', ':']) {
            return Err(PlatformError::Other(
                "Linux path cannot be represented safely in Proton".into(),
            ));
        }
        return Ok(format!("Z:{}", text.replace('/', "\\")).into());
    }
    let _ = windows_game;
    Ok(path.as_os_str().to_owned())
}

#[cfg(target_os = "linux")]
fn steam_client_root(game_library: &Path) -> std::path::PathBuf {
    if let Some(root) = std::env::var_os("STEAM_COMPAT_CLIENT_INSTALL_PATH") {
        let path = std::path::PathBuf::from(root);
        if path.is_absolute() && path.is_dir() {
            return path;
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = std::path::PathBuf::from(home);
        for relative in [".steam/root", ".local/share/Steam", ".var/app/com.valvesoftware.Steam/data/Steam"] {
            let path = home.join(relative);
            if path.join("steamapps/libraryfolders.vdf").is_file() {
                return path;
            }
        }
    }
    game_library.to_owned()
}

#[cfg(target_os = "linux")]
fn find_proton_runner(common_dir: &Path) -> Result<std::path::PathBuf> {
    let preferred = [
        "Proton - Experimental",
        "Proton - Hotfix",
        "Proton 9.0",
        "Proton 8.0",
        "Proton 7.0",
    ];
    for name in preferred {
        let runner = common_dir.join(name).join("proton");
        if runner.is_file() {
            return Ok(runner);
        }
    }
    let mut candidates = std::fs::read_dir(common_dir)
        .map_err(|e| PlatformError::Other(format!("cannot scan Steam runtimes: {e}")))?
        .flatten()
        .map(|entry| entry.path().join("proton"))
        .filter(|runner| runner.is_file())
        .collect::<Vec<_>>();
    candidates.sort();
    candidates.into_iter().next().ok_or_else(|| {
        PlatformError::Other("no Proton runner found in Steam/steamapps/common".into())
    })
}

/// A supervised child process (game launch tracking).
///
/// The handle owns the `Child`: dropping it without `stop` leaves the
/// process running (detached), so callers must poll or stop explicitly.
pub struct TrackedChild {
    child: std::process::Child,
    pid: u32,
    started_at: std::time::SystemTime,
}

/// Spawns `exe` with `args` in `workdir` (or its parent dir) and tracks it.
pub fn spawn_tracked(exe: &Path, args: &[String], workdir: Option<&Path>) -> Result<TrackedChild> {
    spawn_tracked_with_env(exe, args, workdir, &[])
}

/// Spawns a supervised child with environment overrides local to that child.
pub fn spawn_tracked_with_env(
    exe: &Path,
    args: &[String],
    workdir: Option<&Path>,
    environment: &[(std::ffi::OsString, std::ffi::OsString)],
) -> Result<TrackedChild> {
    let dir: &Path = match workdir {
        Some(d) => d,
        None => exe.parent().unwrap_or_else(|| Path::new(".")),
    };
    let mut command = std::process::Command::new(exe);
    command.args(args).current_dir(dir);
    for name in [
        "GREGMODMANAGER_MANAGED",
        "GREGMODMANAGER_ROOT",
        "GREGMODMANAGER_SESSION",
        "GREGMODMANAGER_READY",
        "GREGMODMANAGER_DESCRIPTOR_SHA256",
        "MELONLOADER_EXPECTED_PROFILE",
    ] {
        command.env_remove(name);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .envs(environment.iter().cloned())
        .spawn()
        .map_err(|e| PlatformError::Other(format!("cannot launch {}: {e}", exe.display())))?;
    // Reap the pid eagerly: `id()` is only valid before any wait.
    let pid = child.id();
    // Touch the handle so a double-spawn bug surfaces early in logs/tests.
    let _ = child.try_wait();
    Ok(TrackedChild {
        child,
        pid,
        started_at: std::time::SystemTime::now(),
    })
}

impl TrackedChild {
    /// OS process id.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Spawn timestamp.
    pub fn started_at(&self) -> std::time::SystemTime {
        self.started_at
    }

    /// True while the process has not exited yet.
    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Exit code when the process already finished.
    pub fn exit_code(&mut self) -> Option<i32> {
        match self.child.try_wait() {
            Ok(Some(status)) => status.code(),
            _ => None,
        }
    }

    /// Kills the process (SIGKILL / TerminateProcess, no tree).
    pub fn kill(&mut self) -> Result<()> {
        self.child
            .kill()
            .map_err(|e| PlatformError::Other(format!("cannot kill pid {}: {e}", self.pid)))
    }

    /// Requests termination of this launch's full process tree without waiting.
    /// Unix children are spawned in their own process group; this prevents a
    /// killed Proton runner from leaving a child that starts the game later.
    pub fn request_tree_stop(&mut self) -> Result<()> {
        #[cfg(unix)]
        {
            let status = std::process::Command::new("kill")
                .args(["-KILL", "--", &format!("-{}", self.pid)])
                .status()
                .map_err(|error| PlatformError::Other(error.to_string()))?;
            if status.success() {
                Ok(())
            } else {
                Err(PlatformError::Other(format!(
                    "cannot terminate launch process group {}",
                    self.pid
                )))
            }
        }
        #[cfg(target_os = "windows")]
        {
            kill_tree(self.pid)
        }
    }

    /// True if this launch still has group members after a failed startup.
    pub fn process_tree_alive(&mut self) -> bool {
        if self.is_running() {
            return true;
        }
        #[cfg(target_os = "linux")]
        {
            process_group_has_live_members(self.pid)
        }
        #[cfg(all(unix, not(target_os = "linux")))]
        {
            std::process::Command::new("kill")
                .args(["-0", "--", &format!("-{}", self.pid)])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        }
        #[cfg(not(unix))]
        false
    }

    /// Waits for exit (up to `timeout`), killing the process when it
    /// outlives the wait. Returns the exit code when known.
    pub fn stop_blocking(&mut self, timeout: std::time::Duration) -> Option<i32> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return status.code(),
                Ok(None) => {}
                Err(_) => return None,
            }
            if std::time::Instant::now() >= deadline {
                let _ = self.child.kill();
                std::thread::sleep(std::time::Duration::from_millis(250));
                return self.exit_code();
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

/// Linux process groups can retain orphan zombies in containers; zombies cannot
/// create a delayed game child and must not keep a failed session locked forever.
#[cfg(target_os = "linux")]
fn process_group_has_live_members(group: u32) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return true;
    };
    entries.flatten().any(|entry| {
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            return false;
        };
        let Some((_, rest)) = stat.rsplit_once(')') else {
            return false;
        };
        let fields: Vec<_> = rest.split_whitespace().take(3).collect();
        fields.len() == 3
            && fields[0] != "Z"
            && fields[0] != "X"
            && fields[2].parse::<u32>().ok() == Some(group)
    })
}

/// Kills `pid` including its child tree.
///
/// Windows uses `taskkill /T /F` (kills zombies the game left behind);
/// Unix sends SIGKILL to the single pid (games here do not daemonize).
pub fn kill_tree(pid: u32) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        let status = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .status()
            .map_err(|e| PlatformError::Other(format!("taskkill failed: {e}")))?;
        if status.success() {
            Ok(())
        } else {
            Err(PlatformError::Other(format!(
                "taskkill exited with {status} for pid {pid}"
            )))
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let status = std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .status()
            .map_err(|e| PlatformError::Other(format!("kill failed: {e}")))?;
        if status.success() {
            Ok(())
        } else {
            Err(PlatformError::Other(format!(
                "kill exited with {status} for pid {pid}"
            )))
        }
    }
}

/// Give a SDK/build command an isolated process group on Unix.
/// Windows termination uses the process-tree API instead.
pub fn isolate_command(command: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(not(unix))]
    let _ = command;
}

/// Stop a command started with `isolate_command`, including child build tasks.
pub fn stop_isolated_command(pid: u32) -> Result<()> {
    #[cfg(unix)]
    {
        let status = std::process::Command::new("kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .status()
            .map_err(|error| PlatformError::Other(error.to_string()))?;
        if status.success() {
            Ok(())
        } else {
            Err(PlatformError::Other(format!(
                "cannot stop build process group {pid}"
            )))
        }
    }
    #[cfg(target_os = "windows")]
    {
        kill_tree(pid)
    }
}

/// Finds running pids whose executable file name matches (case-insensitive).
///
/// Used to detect stale game processes the manager did not start itself
/// (Windows zombie case): launch is refused until they are gone so Steam
/// and the game do not disagree about the running state.
pub fn find_pids_by_exe(file_name: &str) -> Vec<u32> {
    let want = file_name.to_lowercase();
    #[cfg(target_os = "windows")]
    {
        parse_tasklist_csv(&tasklist_csv(), &want)
    }
    #[cfg(target_os = "linux")]
    {
        scan_proc_exe(&want)
    }
    #[cfg(target_os = "macos")]
    {
        // Keep the original spelling: macOS process names are case-sensitive
        // for `pgrep -x`, while Linux matching below normalizes case.
        scan_pgrep(file_name)
    }
}

#[cfg(target_os = "windows")]
fn tasklist_csv() -> String {
    std::process::Command::new("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default()
}

/// Parses `tasklist /FO CSV /NH` output (`"name","pid",...` per line).
#[cfg(target_os = "windows")]
fn parse_tasklist_csv(csv: &str, want_lower: &str) -> Vec<u32> {
    let own = std::process::id();
    let mut out = Vec::new();
    for line in csv.lines() {
        let mut cells = line.split("\",\"");
        let name = cells.next().unwrap_or("").trim_matches('"').to_lowercase();
        let pid: Option<u32> = cells.next().unwrap_or("").trim_matches('"').parse().ok();
        if let Some(pid) = pid {
            if pid != own && name == *want_lower {
                out.push(pid);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Scans `/proc/<pid>/exe` symlinks on Linux.
#[cfg(target_os = "linux")]
fn scan_proc_exe(want_lower: &str) -> Vec<u32> {
    let own = std::process::id();
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(pid): std::result::Result<u32, _> = name.parse() else {
            continue;
        };
        if pid == own {
            continue;
        }
        let exe = std::fs::read_link(format!("/proc/{pid}/exe"));
        let file = exe
            .ok()
            .and_then(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_lowercase)
            })
            .unwrap_or_default();
        // Native Linux processes expose the executable through `/proc`. Wine
        // / Proton processes often expose the Wine loader instead, so inspect
        // the command line as a fallback and match the Windows `.exe` name
        // (only when the process itself is Wine/Proton or has the `.exe` as
        // `argv[0]`, never when a file manager like Dolphin has the game
        // folder open as an argument).
        let command_line_matches = want_lower.ends_with(".exe")
            && std::fs::read(format!("/proc/{pid}/cmdline"))
                .ok()
                .map(|bytes| {
                    let first = bytes
                        .split(|byte| *byte == 0)
                        .next()
                        .and_then(|arg| std::str::from_utf8(arg).ok())
                        .unwrap_or_default();
                    let first_name = std::path::Path::new(first)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .map(str::to_lowercase)
                        .unwrap_or_default();
                    let is_wine_or_exe = first_name == *want_lower
                        || file.contains("wine")
                        || file.contains("proton")
                        || first_name.contains("wine")
                        || first_name.contains("proton");
                    is_wine_or_exe
                        && bytes.split(|byte| *byte == 0).any(|arg| {
                            std::path::Path::new(std::str::from_utf8(arg).unwrap_or_default())
                                .file_name()
                                .and_then(|name| name.to_str())
                                .map(|name| name.to_lowercase() == *want_lower)
                                .unwrap_or(false)
                        })
                })
                .unwrap_or(false);
        if file == *want_lower || command_line_matches {
            out.push(pid);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Finds exact executable-name matches on macOS.
///
/// macOS has no `/proc` filesystem by default. `pgrep -x` is provided by the
/// operating system and avoids parsing localized process-list output.
#[cfg(target_os = "macos")]
fn scan_pgrep(file_name: &str) -> Vec<u32> {
    let own = std::process::id();
    let output = std::process::Command::new("pgrep")
        .args(["-x", file_name])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };

    let mut out: Vec<u32> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .filter(|pid| *pid != own)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn proton_path_translation_uses_host_drive_and_preserves_spaces() {
        assert_eq!(
            path_for_child(Path::new("/home/player/Mod Workspace"), true).unwrap(),
            std::ffi::OsString::from("Z:\\home\\player\\Mod Workspace")
        );
        assert!(path_for_child(Path::new("relative"), true).is_err());
        assert!(path_for_child(Path::new("/home/player/ambiguous:path"), true).is_err());
        assert_eq!(
            path_for_child(Path::new("/home/player/Workspace"), false).unwrap(),
            Path::new("/home/player/Workspace").as_os_str()
        );
    }

    #[cfg(unix)]
    #[test]
    fn environment_overrides_are_child_local() {
        let before = std::env::var_os("GREGMODMANAGER_SESSION");
        let environment = vec![(
            std::ffi::OsString::from("GREGMODMANAGER_SESSION"),
            std::ffi::OsString::from("child-local-check"),
        )];
        let args = vec![
            "-c".into(),
            "test \"$GREGMODMANAGER_SESSION\" = child-local-check".into(),
        ];
        let mut child =
            spawn_tracked_with_env(Path::new("/bin/sh"), &args, None, &environment).unwrap();
        assert_eq!(
            child.stop_blocking(std::time::Duration::from_secs(2)),
            Some(0)
        );
        assert_eq!(std::env::var_os("GREGMODMANAGER_SESSION"), before);
    }

    #[test]
    fn tracked_child_lifecycle() {
        #[cfg(target_os = "windows")]
        let prog = ("cmd", vec!["/C".to_string(), "exit 0".to_string()]);
        #[cfg(not(target_os = "windows"))]
        let prog = ("/bin/true", vec![]);
        let mut tracked = spawn_tracked(Path::new(prog.0), &prog.1, None).expect("spawn helper");
        assert!(tracked.pid() != std::process::id());
        // `true` exits immediately; poll until reaped (max ~2 s).
        let mut alive = true;
        for _ in 0..20 {
            if !tracked.is_running() {
                alive = false;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(!alive, "helper process should have exited");
    }

    #[test]
    fn finds_spawned_process_by_exe_name() {
        // Spawn a sleeper, prove the scan sees its pid, then clean up.
        // No `current_exe`: the scan must work for foreign processes.
        #[cfg(target_os = "windows")]
        let (prog, name, args) = (
            Path::new("powershell.exe"),
            "powershell.exe",
            vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                "Start-Sleep -Seconds 30".to_string(),
            ],
        );
        #[cfg(not(target_os = "windows"))]
        let (prog, name, args) = (Path::new("/bin/sleep"), "sleep", vec!["30".to_string()]);
        let mut tracked = spawn_tracked(prog, &args, None).expect("spawn sleeper");
        let pid = tracked.pid();
        assert!(find_pids_by_exe(name).contains(&pid));
        assert!(find_pids_by_exe("definitely-not-a-real-process-xyz123").is_empty());
        let _ = tracked.stop_blocking(std::time::Duration::from_secs(5));
        assert!(!tracked.is_running());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn parses_tasklist() {
        let csv = "\"game.exe\",\"1234\",\"Console\",\"1\",\"10.000 K\"\r\n\"other.exe\",\"99\",\"Console\",\"1\",\"1 K\"\r\n";
        assert_eq!(parse_tasklist_csv(csv, "game.exe"), vec![1234]);
        assert!(parse_tasklist_csv(csv, "missing.exe").is_empty());
    }
}
