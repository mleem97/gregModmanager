//! Validation of a managed runtime bundle before it can be offered for installation.
//!
//! The archive digest must come from the authenticated GitHub release metadata,
//! not from a file inside the archive. This module never writes to the game.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::error::{LoaderError, Result};

const METADATA108_FILES: [&str; 3] = [
    "MelonLoader/Dependencies/Il2CppAssemblyGenerator/Cpp2IL-metadata108/Cpp2IL.exe",
    "MelonLoader/Dependencies/Il2CppAssemblyGenerator/Cpp2IL-metadata108/Plugins/Cpp2IL.Plugin.StrippedCodeRegSupport.dll",
    "MelonLoader/Dependencies/Il2CppAssemblyGenerator/Cpp2IL-metadata108/LICENSE",
];
const MAX_ARCHIVE: usize = 512 * 1024 * 1024;
const MAX_CONTENT: u64 = 1024 * 1024 * 1024;
const MAX_ENTRY: u64 = 256 * 1024 * 1024;
const MAX_MANIFEST: u64 = 1024 * 1024;
const MAX_FILES: usize = 4096;
const RELEASE_API: &str =
    "https://api.github.com/repos/mleem97/gregPlugin.Companion/releases?per_page=100";
const ASSET_PREFIX: &str = "https://github.com/mleem97/gregPlugin.Companion/releases/download/";
const MAX_RELEASE_METADATA: u64 = 8 * 1024 * 1024;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
    size: u64,
}

/// The verified preview and the exact archive bytes used to produce it.
/// Construction is restricted to the authenticated release download path.
pub struct VerifiedRuntimeBundle {
    manifest: RuntimeBundle,
    bytes: Vec<u8>,
}

/// Preview only; every destination must be revalidated when applying changes.
#[derive(Debug, PartialEq, Eq)]
pub struct RuntimeFileChange {
    pub path: String,
    pub action: RuntimeFileAction,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RuntimeFileAction {
    Create,
    Replace,
}

impl VerifiedRuntimeBundle {
    /// Validate a local copy with a digest obtained independently from trusted release metadata.
    pub fn open_local(path: &Path, asset_digest: &str, expected_loader: &str) -> Result<Self> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .map_err(crate::error::io_err)?
            .take(MAX_ARCHIVE as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(crate::error::io_err)?;
        let manifest = inspect_runtime_bundle(&bytes, asset_digest, expected_loader)?;
        Ok(Self { manifest, bytes })
    }

    pub fn manifest(&self) -> &RuntimeBundle {
        &self.manifest
    }

    pub fn archive(&self) -> &[u8] {
        &self.bytes
    }

    /// Read-only preview, not an authorization to modify these paths later.
    pub fn preview(&self, game_root: &Path) -> Result<Vec<RuntimeFileChange>> {
        let root = game_root.canonicalize().map_err(crate::error::io_err)?;
        if !root.is_dir() {
            return Err(invalid("game root is not a directory"));
        }
        let mut changes = Vec::with_capacity(self.manifest.files.len() + 1);
        for file in &self.manifest.files {
            let path = root.join(&file.path);
            crate::sync::validate_managed_path(&path)?;
            let action = match std::fs::symlink_metadata(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => RuntimeFileAction::Create,
                Err(e) => return Err(crate::error::io_err(e)),
                Ok(metadata) if !metadata.is_file() => {
                    return Err(invalid("runtime destination is not a regular file"))
                }
                Ok(_) => RuntimeFileAction::Replace,
            };
            changes.push(RuntimeFileChange {
                path: file.path.clone(),
                action,
            });
        }
        let descriptor = "UserData/gregModmanager/runtime-v1.json";
        let path = root.join(descriptor);
        crate::sync::validate_managed_path(&path)?;
        let action = match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => RuntimeFileAction::Create,
            Err(e) => return Err(crate::error::io_err(e)),
            Ok(metadata) if metadata.is_file() => RuntimeFileAction::Replace,
            Ok(_) => {
                return Err(invalid(
                    "runtime descriptor destination is not a regular file",
                ))
            }
        };
        changes.push(RuntimeFileChange {
            path: descriptor.into(),
            action,
        });
        Ok(changes)
    }
}

fn runtime_version(tag: &str) -> &str {
    tag.strip_prefix("data-center-v")
        .or_else(|| tag.strip_prefix('v'))
        .unwrap_or(tag)
}

fn select_release_asset<'a>(release: &'a Release, loader: &str, name: &str) -> Result<&'a ReleaseAsset> {
    if release.draft || release.prerelease || !matches!(loader, "0.7.3" | "0.7.4") {
        return Err(invalid("no stable runtime release for the selected loader"));
    }
    let version = runtime_version(&release.tag_name);
    if version.is_empty()
        || version.len() > 64
        || !version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
    {
        return Err(invalid("invalid runtime release tag"));
    }
    if !name.starts_with(&format!("greg-runtime-{version}-melonloader-{loader}-")) {
        return Err(invalid("runtime asset does not match the requested loader"));
    }
    let mut matches = release.assets.iter().filter(|asset| asset.name == name);
    let asset = matches
        .next()
        .ok_or_else(|| invalid("no compatible runtime bundle in the latest release"))?;
    if matches.next().is_some()
        || asset.size == 0
        || asset.size > MAX_ARCHIVE as u64
        || asset.browser_download_url != format!("{ASSET_PREFIX}{}/{name}", release.tag_name)
        || !asset
            .digest
            .as_deref()
            .and_then(|s| s.strip_prefix("sha256:"))
            .is_some_and(valid_digest)
    {
        return Err(invalid("invalid runtime release asset metadata"));
    }
    Ok(asset)
}

fn select_compatible_release<'a>(
    releases: &'a [Release],
    loader: &str,
    major: Option<i32>,
) -> Result<(&'a Release, &'a ReleaseAsset)> {
    if !matches!(loader, "0.7.3" | "0.7.4") {
        return Err(invalid("unsupported loader version"));
    }
    let major = major.unwrap_or(10);
    let suffix = format!("-net{major}");
    let mut legacy = None;
    for release in releases.iter().filter(|r| !r.draft && !r.prerelease) {
        let version = runtime_version(&release.tag_name);
        let prefix = format!("greg-runtime-{version}-melonloader-{loader}");
        for qualifier in [suffix.as_str(), ""] {
            let name = format!("{prefix}{qualifier}-win-x64.zip");
            if !release.assets.iter().any(|asset| asset.name == name) {
                continue;
            }
            if qualifier.is_empty() && major != 10 {
                // Older Companion tags did not encode their framework in the filename.
                // Modern Data Center releases reserve the unqualified name for .NET 10.
                if legacy.is_none() && !release.tag_name.starts_with("data-center-v") {
                    legacy = Some((release, name));
                }
                continue;
            }
            return Ok((release, select_release_asset(release, loader, &name)?));
        }
    }
    if let Some((release, name)) = legacy {
        return Ok((release, select_release_asset(release, loader, &name)?));
    }
    Err(invalid(
        "no compatible runtime bundle in the recent stable releases",
    ))
}

/// Fetch and validate a pinned mirror bundle or a compatible GitHub release
/// without changing any files.
/// Call from a worker thread because network and decompression are blocking.
pub fn download_latest_runtime(loader: &str) -> Result<VerifiedRuntimeBundle> {
    download_runtime(loader, None)
}

/// Resolve a profile-specific mirror when configured and verify the actual loader
/// framework before passing the bundle to the installer.
pub fn download_runtime_profile(loader: &str, major: i32) -> Result<VerifiedRuntimeBundle> {
    if !(6..=11).contains(&major) {
        return Err(invalid("unsupported runtime profile"));
    }
    let bundle = download_runtime(loader, Some(major))?;
    if bundle.manifest.loader_framework()? != format!("net{major}.0") {
        return Err(invalid("runtime bundle does not contain the selected .NET profile"));
    }
    Ok(bundle)
}

fn download_runtime(loader: &str, major: Option<i32>) -> Result<VerifiedRuntimeBundle> {
    let (mirror_url, mirror_digest) = major
        .map(|major| (
            std::env::var_os(format!("GREG_RUNTIME_MIRROR_URL_NET{major}")),
            std::env::var_os(format!("GREG_RUNTIME_MIRROR_SHA256_NET{major}")),
        ))
        .filter(|(url, digest)| url.is_some() || digest.is_some())
        .unwrap_or_else(|| (
            std::env::var_os("GREG_RUNTIME_MIRROR_URL"),
            std::env::var_os("GREG_RUNTIME_MIRROR_SHA256"),
        ));
    let (api_client, asset_client) = runtime_clients()?;
    if let Some((url, digest)) = mirror_configuration(mirror_url, mirror_digest)? {
        let response = asset_client
            .get(url)
            .send()
            .and_then(|r| r.error_for_status())
            .map_err(|error| LoaderError::Network(error.to_string()))?;
        let bytes = read_runtime_asset(response, MAX_ARCHIVE as u64)?;
        let manifest = inspect_runtime_bundle(&bytes, &digest, loader)?;
        return Ok(VerifiedRuntimeBundle { manifest, bytes });
    }

    let response = api_client
        .get(RELEASE_API)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| LoaderError::Network(e.to_string()))?;
    if !response.status().is_success() {
        return Err(invalid("runtime release metadata request was redirected"));
    }
    let mut metadata = Vec::new();
    response
        .take(MAX_RELEASE_METADATA + 1)
        .read_to_end(&mut metadata)
        .map_err(crate::error::io_err)?;
    if metadata.len() as u64 > MAX_RELEASE_METADATA {
        return Err(invalid("runtime release metadata is too large"));
    }
    let releases: Vec<Release> =
        serde_json::from_slice(&metadata).map_err(crate::error::json_err)?;
    let (release, asset) = select_compatible_release(&releases, loader, major)?;
    let response = asset_client
        .get(&asset.browser_download_url)
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| LoaderError::Network(e.to_string()))?;
    let bytes = read_runtime_asset(response, asset.size)?;
    if bytes.len() as u64 != asset.size {
        return Err(invalid("runtime release asset size mismatch"));
    }
    let manifest =
        inspect_runtime_bundle(&bytes, asset.digest.as_deref().unwrap_or_default(), loader)?;
    if manifest.bundle_version
        != runtime_version(&release.tag_name)
    {
        return Err(invalid("runtime bundle version does not match release"));
    }
    Ok(VerifiedRuntimeBundle { manifest, bytes })
}

fn mirror_configuration(
    url: Option<std::ffi::OsString>,
    digest: Option<std::ffi::OsString>,
) -> Result<Option<(reqwest::Url, String)>> {
    let (url, digest) = match (url, digest) {
        (None, None) => return Ok(None),
        (Some(url), Some(digest)) => (url, digest),
        _ => return Err(invalid("runtime mirror requires a URL and pinned SHA-256")),
    };
    let url = url
        .to_str()
        .and_then(|url| reqwest::Url::parse(url).ok())
        .filter(|url| {
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
        })
        .ok_or_else(|| invalid("invalid runtime mirror HTTPS URL"))?;
    let digest = digest
        .to_str()
        .filter(|digest| valid_digest(digest))
        .ok_or_else(|| invalid("invalid runtime mirror SHA-256"))?;
    Ok(Some((url, format!("sha256:{digest}"))))
}

fn runtime_clients() -> Result<(reqwest::blocking::Client, reqwest::blocking::Client)> {
    let api_client = reqwest::blocking::Client::builder()
        .user_agent(concat!("gregModmanager/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| LoaderError::Network(e.to_string()))?;
    let asset_client = reqwest::blocking::Client::builder()
        .user_agent(concat!("gregModmanager/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() >= 10
                || url.scheme() != "https"
                || !url.username().is_empty()
                || url.password().is_some()
            {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|e| LoaderError::Network(e.to_string()))?;
    Ok((api_client, asset_client))
}

fn read_runtime_asset(response: reqwest::blocking::Response, limit: u64) -> Result<Vec<u8>> {
    if !response.status().is_success() || response.content_length().is_some_and(|size| size > limit)
    {
        return Err(invalid("invalid runtime release asset response"));
    }
    let mut bytes = Vec::new();
    response
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(crate::error::io_err)?;
    if bytes.len() as u64 > limit {
        return Err(invalid("runtime release asset is too large"));
    }
    Ok(bytes)
}

/// A reviewed installation preview. Paths are relative to the game root.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeBundle {
    pub schema_version: u32,
    pub bundle_version: String,
    pub loader_version: String,
    pub platform: String,
    pub files: Vec<RuntimeBundleFile>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeBundleFile {
    pub path: String,
    pub sha256: String,
}

pub(crate) fn profile_from_loader_path(path: &str) -> Option<&str> {
    let directory = path.strip_prefix("MelonLoader/")?.strip_suffix("/MelonLoader.dll")?;
    match directory {
        "net6" => Some("net6.0"),
        "net6.0" | "net7.0" | "net8.0" | "net9.0" | "net10.0" | "net11.0" => Some(directory),
        _ => None,
    }
}

pub(crate) fn is_profile_loader_path(path: &str) -> bool {
    profile_from_loader_path(path).is_some()
}

impl RuntimeBundle {
    /// Target framework of the single loader shipped by this runtime bundle.
    pub fn loader_framework(&self) -> Result<&str> {
        profile_from_loader_path(&self.profile_loader()?.path)
            .ok_or_else(|| invalid("missing loader framework directory"))
    }

    pub(crate) fn profile_loader(&self) -> Result<&RuntimeBundleFile> {
        let mut files = self
            .files
            .iter()
            .filter(|file| is_profile_loader_path(&file.path));
        match (files.next(), files.next()) {
            (Some(loader), None) => Ok(loader),
            _ => Err(invalid(
                "runtime bundle must contain exactly one supported CoreCLR loader",
            )),
        }
    }
}

fn invalid(message: impl Into<String>) -> LoaderError {
    LoaderError::InvalidArtefact(message.into())
}

pub(crate) fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn validate_path(path: &str) -> Result<()> {
    if path.is_empty() || path.len() > 512 || !path.is_ascii() {
        return Err(invalid("invalid runtime bundle path"));
    }
    for component in path.split('/') {
        let stem = component
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && matches!(stem.as_bytes()[3], b'1'..=b'9'));
        if component.is_empty()
            || component == "."
            || component == ".."
            || component.ends_with(['.', ' '])
            || reserved
            || component.contains(['\\', ':', '<', '>', '"', '|', '?', '*'])
            || component.chars().any(char::is_control)
        {
            return Err(invalid(format!("unsafe runtime bundle path: {path}")));
        }
    }
    Ok(())
}

pub(crate) fn allowed_file(path: &str) -> bool {
    path == "version.dll"
        || path == "Mods/gregCore.dll"
        || path == "Plugins/gregPlugin.Companion.dll"
        || path.starts_with("MelonLoader/")
}

/// Verify the complete ZIP and its manifest using a trusted release asset digest.
pub fn inspect_runtime_bundle(
    bytes: &[u8],
    asset_digest: &str,
    expected_loader: &str,
) -> Result<RuntimeBundle> {
    if bytes.is_empty() || bytes.len() > MAX_ARCHIVE {
        return Err(invalid("invalid runtime bundle size"));
    }
    let expected = asset_digest
        .strip_prefix("sha256:")
        .ok_or_else(|| invalid("missing release asset digest"))?;
    if !valid_digest(expected) || !hex::encode(Sha256::digest(bytes)).eq_ignore_ascii_case(expected)
    {
        return Err(invalid("runtime bundle checksum mismatch"));
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| invalid(format!("invalid runtime ZIP: {e}")))?;
    if zip.len() > MAX_FILES + 1 {
        return Err(invalid("runtime bundle contains too many entries"));
    }
    let mut entries = HashMap::new();
    let mut paths = HashMap::new();
    let mut total = 0u64;
    let mut manifest = None;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|e| invalid(format!("bad ZIP entry: {e}")))?;
        let raw_name = entry
            .name()
            .map_err(|e| invalid(format!("bad ZIP name: {e}")))?
            .into_owned();
        if entry.is_symlink() {
            return Err(invalid("runtime bundle contains a symbolic link"));
        }
        let name = raw_name.trim_end_matches('/');
        validate_path(name)?;
        if paths
            .insert(name.to_ascii_lowercase(), entry.is_dir())
            .is_some()
        {
            return Err(invalid("duplicate runtime bundle path"));
        }
        if entry.is_dir() {
            continue;
        }
        if entry.unix_mode().is_some_and(|mode| {
            let kind = mode & 0o170000;
            kind != 0 && kind != 0o100000
        }) {
            return Err(invalid("runtime bundle contains a special file"));
        }
        if entries.contains_key(&name.to_ascii_lowercase())
            || (name == "runtime-bundle.json" && manifest.is_some())
        {
            return Err(invalid("duplicate runtime bundle entry"));
        }
        total = total
            .checked_add(entry.size())
            .ok_or_else(|| invalid("runtime bundle is too large"))?;
        if total > MAX_CONTENT || entry.size() > MAX_ENTRY {
            return Err(invalid("runtime bundle is too large"));
        }
        if entry.size() == 0 && name.to_ascii_lowercase().ends_with(".dll") {
            return Err(invalid(format!("empty runtime bundle DLL: {name}")));
        }
        if name == "runtime-bundle.json" {
            if entry.size() > MAX_MANIFEST {
                return Err(invalid("runtime manifest is too large"));
            }
            let mut data = Vec::new();
            entry
                .by_ref()
                .take(MAX_MANIFEST + 1)
                .read_to_end(&mut data)
                .map_err(crate::error::io_err)?;
            if data.len() as u64 > MAX_MANIFEST {
                return Err(invalid("runtime manifest is too large"));
            }
            manifest = Some(
                serde_json::from_slice::<RuntimeBundle>(&data).map_err(crate::error::json_err)?,
            );
        } else {
            if !allowed_file(name) {
                return Err(invalid(format!("unexpected runtime file: {name}")));
            }
            let mut hasher = Sha256::new();
            let mut buffer = [0u8; 65536];
            let mut read_total = 0u64;
            loop {
                let n = entry.read(&mut buffer).map_err(crate::error::io_err)?;
                if n == 0 {
                    break;
                }
                read_total += n as u64;
                if read_total > entry.size() || read_total > MAX_ENTRY {
                    return Err(invalid("runtime entry exceeds declared size"));
                }
                hasher.update(&buffer[..n]);
            }
            if read_total != entry.size() {
                return Err(invalid("runtime entry has wrong size"));
            }
            entries.insert(
                name.to_ascii_lowercase(),
                (name.to_owned(), hex::encode(hasher.finalize())),
            );
        }
    }
    for path in paths.keys() {
        let mut ancestor = path.as_str();
        while let Some((parent, _)) = ancestor.rsplit_once('/') {
            if paths.get(parent) == Some(&false) {
                return Err(invalid("runtime bundle file conflicts with a directory"));
            }
            ancestor = parent;
        }
    }
    let manifest = manifest.ok_or_else(|| invalid("runtime manifest is missing"))?;
    if manifest.schema_version != 1
        || manifest.platform != "win-x64"
        || !matches!(manifest.loader_version.as_str(), "0.7.3" | "0.7.4")
        || manifest.loader_version != expected_loader
        || manifest.bundle_version.is_empty()
        || manifest.bundle_version.len() > 64
        || !manifest
            .bundle_version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
        || manifest.files.len() != entries.len()
    {
        return Err(invalid("unsupported runtime bundle identity"));
    }
    let mut listed = HashSet::new();
    for file in &manifest.files {
        validate_path(&file.path)?;
        if !allowed_file(&file.path)
            || !valid_digest(&file.sha256)
            || !listed.insert(file.path.to_ascii_lowercase())
        {
            return Err(invalid("invalid runtime manifest entry"));
        }
        match entries.get(&file.path.to_ascii_lowercase()) {
            Some((actual_path, actual_hash))
                if actual_path == &file.path && actual_hash.eq_ignore_ascii_case(&file.sha256) => {}
            _ => {
                return Err(invalid(format!(
                    "runtime file checksum mismatch: {}",
                    file.path
                )))
            }
        }
    }
    for required in [
        "version.dll",
        "Mods/gregCore.dll",
        "Plugins/gregPlugin.Companion.dll",
    ] {
        if !entries
            .get(&required.to_ascii_lowercase())
            .is_some_and(|(path, _)| path == required)
        {
            return Err(invalid(format!("runtime bundle is missing {required}")));
        }
    }
    {
        let bootstrap = zip.by_name("version.dll").map_err(|e| invalid(e.to_string()))?;
        verify_windows_x64_bootstrap(bootstrap)?;
    }
    let loader = manifest.profile_loader()?;
    if loader.path != "MelonLoader/net6/MelonLoader.dll" {
        for path in ["MelonLoader/net35/MelonLoader.dll", "MelonLoader/net472/MelonLoader.dll"] {
            if !manifest.files.iter().any(|file| file.path == path) {
                return Err(invalid(format!("runtime bundle is missing {path}")));
            }
        }
    }
    let native_host = loader.path.replace("/MelonLoader.dll", "/MelonLoader.NativeHost.dll");
    if !manifest.files.iter().any(|file| file.path == native_host) {
        return Err(invalid(format!("runtime bundle is missing {native_host}")));
    }
    let config_path = loader.path.replace("/MelonLoader.dll", "/MelonLoader.runtimeconfig.json");
    let config = zip.by_name(&config_path)
        .map_err(|_| invalid(format!("runtime bundle is missing {config_path}")))?;
    let options: serde_json::Value = serde_json::from_reader(config)
        .map_err(crate::error::json_err)?;
    let framework = manifest.loader_framework()?;
    if options.pointer("/runtimeOptions/tfm").and_then(|value| value.as_str()) != Some(framework) {
        return Err(invalid(format!("{config_path} must target {framework}")));
    }
    if matches!(framework, "net10.0" | "net11.0") {
        for name in METADATA108_FILES {
            let entry = zip.by_name(name)
                .map_err(|_| invalid(format!("runtime bundle is missing {name}")))?;
            if entry.is_dir() || entry.size() == 0 {
                return Err(invalid(format!("empty generator file: {name}")));
            }
        }
    }
    let deps_path = loader.path.replace("/MelonLoader.dll", "/MelonLoader.deps.json");
    let deps = zip.by_name(&deps_path)
        .map_err(|_| invalid(format!("runtime bundle is missing {deps_path}")))?;
    let metadata: serde_json::Value = serde_json::from_reader(deps)
        .map_err(crate::error::json_err)?;
    let libraries = metadata.get("libraries").and_then(|value| value.as_object())
        .ok_or_else(|| invalid(format!("missing library versions in {deps_path}")))?;
    let mut versions = libraries.keys().filter_map(|key| key.strip_prefix("MelonLoader/"));
    if versions.next() != Some(expected_loader) || versions.next().is_some() {
        return Err(invalid(format!("{deps_path} must identify MelonLoader {expected_loader}")));
    }
    Ok(manifest)
}

fn verify_windows_x64_bootstrap(mut binary: impl Read) -> Result<()> {
    let bad_header = || invalid("version.dll must be a Windows x64 DLL");
    let mut dos = [0u8; 64];
    binary.read_exact(&mut dos).map_err(|_| bad_header())?;
    let offset = u32::from_le_bytes(dos[60..64].try_into().unwrap());
    if &dos[..2] != b"MZ" || offset < 64 {
        return Err(bad_header());
    }
    let skip = u64::from(offset - 64);
    if std::io::copy(&mut binary.by_ref().take(skip), &mut std::io::sink())
        .map_err(crate::error::io_err)? != skip {
        return Err(bad_header());
    }
    let mut pe = [0u8; 26];
    binary.read_exact(&mut pe).map_err(|_| bad_header())?;
    if &pe[..4] != b"PE\0\0" || pe[4..6] != 0x8664u16.to_le_bytes()
        || u16::from_le_bytes([pe[20], pe[21]]) < 2
        || u16::from_le_bytes([pe[22], pe[23]]) & 0x2002 != 0x2002
        || pe[24..26] != 0x20bu16.to_le_bytes() {
        return Err(bad_header());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const BOOTSTRAP: &[u8] = &{
        let mut header = [0u8; 90];
        header[0] = b'M';
        header[1] = b'Z';
        header[60] = 64;
        header[64] = b'P';
        header[65] = b'E';
        header[68] = 0x64;
        header[69] = 0x86;
        header[84] = 2;
        header[86] = 2;
        header[87] = 0x20;
        header[88] = 0x0b;
        header[89] = 2;
        header
    };

    #[test]
    fn mirror_configuration_requires_https_and_a_pinned_digest() {
        let url = "https://forge.example/releases/download/v1/runtime.zip";
        let sha = "a".repeat(64);
        assert!(mirror_configuration(None, None).unwrap().is_none());
        assert!(mirror_configuration(Some(url.into()), None).is_err());
        assert!(mirror_configuration(None, Some(sha.clone().into())).is_err());
        for unsafe_url in [
            "http://forge.example/runtime.zip",
            "https://login:password@forge.example/runtime.zip",
            "https://forge.example/runtime.zip#fragment",
        ] {
            assert!(
                mirror_configuration(Some(unsafe_url.into()), Some(sha.clone().into())).is_err()
            );
        }
        assert!(mirror_configuration(Some(url.into()), Some("bad".into())).is_err());
        let (parsed, digest) = mirror_configuration(Some(url.into()), Some(sha.clone().into()))
            .unwrap()
            .unwrap();
        assert_eq!(parsed.as_str(), url);
        assert_eq!(digest, format!("sha256:{sha}"));
    }

    #[test]
    fn selects_only_exact_stable_release_assets_with_a_digest() {
        let mut release = Release {
            tag_name: "v1.2.3".into(),
            draft: false,
            prerelease: false,
            assets: vec![ReleaseAsset {
                name: "greg-runtime-1.2.3-melonloader-0.7.3-win-x64.zip".into(),
                browser_download_url: format!(
                    "{ASSET_PREFIX}v1.2.3/greg-runtime-1.2.3-melonloader-0.7.3-win-x64.zip"
                ),
                digest: Some(format!("sha256:{}", "a".repeat(64))),
                size: 10,
            }],
        };
        assert!(select_release_asset(&release, "0.7.3", &release.assets[0].name).is_ok());
        assert!(select_release_asset(&release, "0.7.4", &release.assets[0].name).is_err());
        release.prerelease = true;
        assert!(select_release_asset(&release, "0.7.3", &release.assets[0].name).is_err());
        release.prerelease = false;
        release.assets[0].browser_download_url = "https://github.com.evil.invalid/file".into();
        assert!(select_release_asset(&release, "0.7.3", &release.assets[0].name).is_err());
        release.assets[0].browser_download_url =
            format!("{ASSET_PREFIX}v1.2.3/greg-runtime-1.2.3-melonloader-0.7.3-win-x64.zip");
        release.assets[0].digest = None;
        assert!(select_release_asset(&release, "0.7.3", &release.assets[0].name).is_err());
    }

    #[test]
    fn plugin_only_release_does_not_hide_earlier_runtime() {
        let releases: Vec<Release> = serde_json::from_value(serde_json::json!([
            {"tag_name":"v1.2.4", "draft":false, "prerelease":false, "assets":[]},
            {"tag_name":"v1.2.3", "draft":false, "prerelease":false, "assets":[{
                "name":"greg-runtime-1.2.3-melonloader-0.7.3-win-x64.zip",
                "browser_download_url": format!("{ASSET_PREFIX}v1.2.3/greg-runtime-1.2.3-melonloader-0.7.3-win-x64.zip"),
                "digest": format!("sha256:{}", "a".repeat(64)), "size":10
            }]}
        ])).unwrap();
        assert_eq!(
            select_compatible_release(&releases, "0.7.3", None)
                .unwrap()
                .0
                .tag_name,
            "v1.2.3"
        );
        assert!(select_compatible_release(&releases, "0.7.4", None).is_err());
    }

    fn bundle(extra: Option<(&str, &[u8])>, wrong_hash: bool) -> Vec<u8> {
        bundle_with_loader("MelonLoader/net6/MelonLoader.dll", extra, wrong_hash)
    }

    fn bundle_with_loader<'a>(
        loader: &'a str,
        extra: Option<(&'a str, &'a [u8])>,
        wrong_hash: bool,
    ) -> Vec<u8> {
        let native_host = loader.replace("/MelonLoader.dll", "/MelonLoader.NativeHost.dll");
        let config_path = loader.replace("/MelonLoader.dll", "/MelonLoader.runtimeconfig.json");
        let framework = loader.split('/').nth(1).unwrap();
        let framework = if framework == "net6" { "net6.0" } else { framework };
        let config = serde_json::to_vec(&serde_json::json!({"runtimeOptions": {"tfm": framework}})).unwrap();
        let deps_path = loader.replace("/MelonLoader.dll", "/MelonLoader.deps.json");
        let mut files: Vec<(&str, &[u8])> = vec![
            ("version.dll", BOOTSTRAP),
            (loader, b"loader"),
            (&native_host, b"host"),
            (&config_path, &config),
            (&deps_path, br#"{"libraries":{"MelonLoader/0.7.3":{}}}"#),
            ("Mods/gregCore.dll", b"core"),
            ("Plugins/gregPlugin.Companion.dll", b"companion"),
        ];
        if loader != "MelonLoader/net6/MelonLoader.dll" {
            files.push(("MelonLoader/net35/MelonLoader.dll", b"mono"));
            files.push(("MelonLoader/net472/MelonLoader.dll", b"mono"));
        }
        if matches!(framework, "net10.0" | "net11.0") {
            for path in METADATA108_FILES {
                files.push((path, b"generator fixture"));
            }
        }
        if let Some(file) = extra {
            files.push(file);
        }
        let list: Vec<_> = files.iter().map(|(path, data)| {
            serde_json::json!({"path": path, "sha256": if wrong_hash { "0".repeat(64) } else { hex::encode(Sha256::digest(data)) }})
        }).collect();
        let manifest = serde_json::json!({"schemaVersion": 1, "bundleVersion": "1.0.0", "loaderVersion": "0.7.3", "platform": "win-x64", "files": list});
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("runtime-bundle.json", options).unwrap();
        writer
            .write_all(&serde_json::to_vec(&manifest).unwrap())
            .unwrap();
        for (path, data) in files {
            writer.start_file(path, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn digest(bytes: &[u8]) -> String {
        format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
    }

    #[test]
    fn validates_complete_bundle_against_release_and_file_digests() {
        let bytes = bundle(None, false);
        let plan = inspect_runtime_bundle(&bytes, &digest(&bytes), "0.7.3").unwrap();
        assert_eq!(plan.files.len(), 7);
        assert!(
            inspect_runtime_bundle(&bytes, &format!("sha256:{}", "0".repeat(64)), "0.7.3").is_err()
        );
        assert!(inspect_runtime_bundle(&bytes, &digest(&bytes), "0.7.4").is_err());
        let wrong = bundle(None, true);
        assert!(inspect_runtime_bundle(&wrong, &digest(&wrong), "0.7.3").is_err());
    }

    #[test]
    fn validates_net10_bundle_and_rejects_ambiguous_loader_identity() {
        let modern = "MelonLoader/net10.0/MelonLoader.dll";
        let bytes = bundle_with_loader(modern, None, false);
        let manifest = inspect_runtime_bundle(&bytes, &digest(&bytes), "0.7.3").unwrap();
        assert_eq!(manifest.profile_loader().unwrap().path, modern);
        let ambiguous = bundle_with_loader(
            modern,
            Some(("MelonLoader/net6/MelonLoader.dll", b"legacy")),
            false,
        );
        assert!(inspect_runtime_bundle(&ambiguous, &digest(&ambiguous), "0.7.3").is_err());
    }

    #[test]
    fn recovers_runtime_after_installer_exit_without_unwinding() {
        use crate::runtime_install::{
            recover_pending_runtime_install, RuntimeInstallPlan, INSTALL_LOCK,
        };

        const CHILD_ROOT: &str = "GREG_RUNTIME_ABORT_TEST_ROOT";
        const INTERRUPTED: i32 = 73;
        if let Some(game) = std::env::var_os(CHILD_ROOT) {
            let game = std::path::PathBuf::from(game);
            let bytes = bundle(None, false);
            let manifest = inspect_runtime_bundle(&bytes, &digest(&bytes), "0.7.3").unwrap();
            let plan =
                RuntimeInstallPlan::prepare(VerifiedRuntimeBundle { manifest, bytes }, &game)
                    .unwrap();
            if std::env::var_os("GREG_RUNTIME_ABORT_BEFORE_JOURNAL").is_some() {
                plan.commit_transaction(|| std::process::exit(INTERRUPTED), |_| Ok(()))
                    .unwrap();
                panic!("test installer never reached staging");
            }
            plan.commit_with(|path| {
                if path == "Mods/gregCore.dll" {
                    assert_eq!(
                        std::fs::read(game.join("version.dll")).unwrap(),
                        BOOTSTRAP
                    );
                    std::process::exit(INTERRUPTED);
                }
                Ok(())
            })
            .unwrap();
            panic!("test installer never reached the interruption point");
        }

        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let game = std::env::temp_dir().join(format!(
            "greg-runtime-abort-{}-{suffix}",
            std::process::id()
        ));
        std::fs::create_dir(&game).unwrap();
        std::fs::write(game.join("version.dll"), b"previous").unwrap();
        let staged_child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "runtime_bundle::tests::recovers_runtime_after_installer_exit_without_unwinding",
            ])
            .env(CHILD_ROOT, &game)
            .env("GREG_RUNTIME_ABORT_BEFORE_JOURNAL", "1")
            .output()
            .unwrap();
        assert_eq!(
            staged_child.status.code(),
            Some(INTERRUPTED),
            "{staged_child:?}"
        );
        assert_eq!(
            std::fs::read(game.join("version.dll")).unwrap(),
            b"previous"
        );
        assert!(!game.join(INSTALL_LOCK).exists());
        assert!(recover_pending_runtime_install(&game).unwrap().is_none());

        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "runtime_bundle::tests::recovers_runtime_after_installer_exit_without_unwinding",
            ])
            .env(CHILD_ROOT, &game)
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(INTERRUPTED), "{child:?}");
        assert_eq!(
            std::fs::read(game.join("version.dll")).unwrap(),
            BOOTSTRAP
        );
        assert!(game.join(INSTALL_LOCK).join("journal-v1.json").is_file());

        let retained = recover_pending_runtime_install(&game).unwrap().unwrap();
        assert_eq!(
            std::fs::read(game.join("version.dll")).unwrap(),
            b"previous"
        );
        assert_eq!(
            std::fs::read(retained.join("previous/version.dll")).unwrap(),
            b"previous"
        );
        assert!(!game.join(INSTALL_LOCK).exists());
        assert!(!game.join("Mods/gregCore.dll").exists());
        std::fs::remove_dir_all(game).unwrap();
    }

    #[test]
    fn stages_verified_net10_payload_without_changing_the_game() {
        let loader = "MelonLoader/net10.0/MelonLoader.dll";
        let bytes = bundle_with_loader(loader, None, false);
        let manifest = inspect_runtime_bundle(&bytes, &digest(&bytes), "0.7.3").unwrap();
        let verified = VerifiedRuntimeBundle { manifest, bytes };
        let root = std::env::temp_dir().join(format!(
            "greg-runtime-stage-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let game = root.join("game");
        let staged = root.join("staged");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(game.join("version.dll"), b"previous").unwrap();

        let conflict_game = root.join("conflict-game");
        std::fs::create_dir(&conflict_game).unwrap();
        std::fs::write(conflict_game.join("version.dll"), b"previous").unwrap();
        let conflict_bundle = VerifiedRuntimeBundle {
            manifest: verified.manifest.clone(),
            bytes: verified.bytes.clone(),
        };
        let conflict_plan =
            crate::runtime_install::RuntimeInstallPlan::prepare(conflict_bundle, &conflict_game)
                .unwrap();
        let error = conflict_plan
            .commit_with(|path| {
                if path == "Mods/gregCore.dll" {
                    std::fs::write(conflict_game.join("version.dll"), b"external edit").unwrap();
                    return Err(invalid("injected replacement failure"));
                }
                Ok(())
            })
            .unwrap_err()
            .to_string();
        let recovery = conflict_game.join(crate::runtime_install::INSTALL_LOCK);
        assert!(error.contains("injected replacement failure"));
        assert!(error.contains("runtime rollback incomplete"));
        assert_eq!(
            std::fs::read(conflict_game.join("version.dll")).unwrap(),
            b"external edit"
        );
        assert_eq!(
            std::fs::read(recovery.join("previous/version.dll")).unwrap(),
            b"previous"
        );
        assert!(!conflict_game.join(loader).exists());

        let plan = crate::runtime_install::RuntimeInstallPlan::prepare(verified, &game).unwrap();
        std::fs::write(game.join("version.dll"), b"modified").unwrap();
        assert!(plan.stage_in(&staged).is_err());
        assert!(!staged.exists());
        std::fs::write(game.join("version.dll"), b"previous").unwrap();
        std::fs::create_dir(game.join("Mods")).unwrap();
        std::fs::write(game.join("Mods/gregCore.dll"), b"new file after preview").unwrap();
        assert!(plan.stage_in(&staged).is_err());
        assert!(!staged.exists());
        std::fs::remove_dir_all(game.join("Mods")).unwrap();
        assert!(plan.stage_in(&game.join("inside")).is_err());
        assert!(!game.join("inside").exists());
        plan.stage_in(&staged).unwrap();
        assert_eq!(std::fs::read(staged.join(loader)).unwrap(), b"loader");
        assert_eq!(
            std::fs::read(staged.join("version.dll")).unwrap(),
            BOOTSTRAP
        );
        assert_eq!(
            std::fs::read(staged.join("UserData/gregModmanager/runtime-v1.json")).unwrap(),
            plan.descriptor()
        );
        assert!(plan.stage_in(&staged).is_err());
        assert_eq!(
            std::fs::read(game.join("version.dll")).unwrap(),
            b"previous"
        );
        assert_eq!(std::fs::read_dir(&game).unwrap().count(), 1);
        assert!(plan
            .commit_with(|path| {
                let lock = game.join(crate::runtime_install::INSTALL_LOCK);
                let journal: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(lock.join("journal-v1.json")).unwrap())
                        .unwrap();
                assert_eq!(journal["schemaVersion"], 1);
                let files = journal["files"].as_array().unwrap();
                assert_eq!(files.len(), plan.changes().len());
                let bootstrap = files
                    .iter()
                    .find(|file| file["path"] == "version.dll")
                    .unwrap();
                assert_eq!(
                    bootstrap["previousSha256"],
                    hex::encode(Sha256::digest(b"previous"))
                );
                assert_eq!(
                    bootstrap["stagedSha256"],
                    hex::encode(Sha256::digest(BOOTSTRAP))
                );
                let descriptor = files
                    .iter()
                    .find(|file| file["path"] == "UserData/gregModmanager/runtime-v1.json")
                    .unwrap();
                assert!(descriptor["previousSha256"].is_null());
                assert_eq!(
                    descriptor["stagedSha256"],
                    hex::encode(Sha256::digest(plan.descriptor()))
                );
                if path == "Mods/gregCore.dll" {
                    Err(invalid("injected replacement failure"))
                } else {
                    Ok(())
                }
            })
            .unwrap_err()
            .to_string()
            .contains("injected replacement failure"));
        assert_eq!(
            std::fs::read(game.join("version.dll")).unwrap(),
            b"previous"
        );
        assert_eq!(std::fs::read_dir(&game).unwrap().count(), 2);
        let backup = plan.commit().unwrap();
        assert_eq!(
            std::fs::read(backup.join("previous/version.dll")).unwrap(),
            b"previous"
        );
        assert_eq!(
            std::fs::read(game.join("version.dll")).unwrap(),
            BOOTSTRAP
        );
        assert_eq!(std::fs::read(game.join(loader)).unwrap(), b"loader");
        assert!(!game.join(crate::runtime_install::INSTALL_LOCK).exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn previews_creates_and_replacements_without_writes() {
        let bytes = bundle(None, false);
        let manifest = inspect_runtime_bundle(&bytes, &digest(&bytes), "0.7.3").unwrap();
        let verified = VerifiedRuntimeBundle { manifest, bytes };
        let root = std::env::temp_dir().join(format!(
            "greg-runtime-preview-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("version.dll"), BOOTSTRAP).unwrap();
        std::fs::create_dir(root.join("Mods")).unwrap();
        std::fs::write(root.join("Mods/gregCore.dll"), b"old").unwrap();
        let changes = verified.preview(&root).unwrap();
        assert_eq!(
            changes
                .iter()
                .find(|c| c.path == "version.dll")
                .unwrap()
                .action,
            RuntimeFileAction::Replace
        );
        assert_eq!(
            changes
                .iter()
                .find(|c| c.path == "Mods/gregCore.dll")
                .unwrap()
                .action,
            RuntimeFileAction::Replace
        );
        assert_eq!(
            changes
                .iter()
                .find(|c| c.path == "UserData/gregModmanager/runtime-v1.json")
                .unwrap()
                .action,
            RuntimeFileAction::Create
        );
        assert_eq!(
            std::fs::read(root.join("Mods/gregCore.dll")).unwrap(),
            b"old"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_unowned_paths_and_case_collisions() {
        for path in [
            "../version.dll",
            "Mods/unrelated.dll",
            "MelonLoader/CON.dll",
            "MelonLoader/net6/MELONLOADER.dll",
            "MelonLoader/net6/MelonLoader.dll/child.dll",
        ] {
            let bytes = bundle(Some((path, b"unexpected")), false);
            assert!(
                inspect_runtime_bundle(&bytes, &digest(&bytes), "0.7.3").is_err(),
                "accepted {path}"
            );
        }
    }
}
