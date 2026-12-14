//! Read a loader-only release catalog using the existing Rust ZIP stack.
//! Managed runtime deployment still requires its own verified bundle and handshake.

use std::collections::HashSet;
use std::io::{Cursor, Read, Seek, Write};
use std::fs::File;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::error::{LoaderError, Result};

const MAX_PROFILE_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_CATALOG_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 65536;
const RIDS: [&str; 5] = ["win-x86", "win-x64", "linux-x64", "osx-x64", "osx-arm64"];

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    profiles: Vec<EmbeddedProfile>,
}

#[derive(Debug, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct EmbeddedProfile {
    pub major: u8,
    pub rid: String,
    path: String,
    sha256: String,
    bytes: u64,
}

pub struct EmbeddedProfiles<R: Read + Seek = Cursor<Vec<u8>>> {
    manifest: Manifest,
    archive: zip::ZipArchive<R>,
}

fn invalid(message: impl Into<String>) -> LoaderError {
    LoaderError::InvalidArtefact(message.into())
}

fn catalog_digest(value: &str) -> Result<&str> {
    let digest = value.strip_prefix("sha256:").unwrap_or(value);
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(invalid("Expected a 64-digit hexadecimal catalog SHA-256"));
    }
    Ok(digest)
}

impl EmbeddedProfiles {
    /// The expected digest must originate from trusted release metadata.
    pub fn open(bytes: Vec<u8>, expected_sha256: &str) -> Result<Self> {
        let expected = catalog_digest(expected_sha256)?;
        if bytes.len() as u64 > MAX_CATALOG_BYTES
            || !hex::encode(Sha256::digest(&bytes)).eq_ignore_ascii_case(expected)
        {
            return Err(invalid("Embedded loader catalog size or SHA-256 mismatch"));
        }
        Self::from_verified_reader(Cursor::new(bytes))
    }
}

impl EmbeddedProfiles<File> {
    /// Snapshot a local release while hashing so later file changes cannot affect extraction.
    pub fn open_file(source: File, expected_sha256: &str) -> Result<Self> {
        let expected = catalog_digest(expected_sha256)?;
        let mut source = source.take(MAX_CATALOG_BYTES + 1);
        let mut snapshot = tempfile::tempfile().map_err(crate::error::io_err)?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 128 * 1024];
        let mut size = 0u64;
        loop {
            let count = source.read(&mut buffer).map_err(crate::error::io_err)?;
            if count == 0 {
                break;
            }
            size += count as u64;
            if size > MAX_CATALOG_BYTES {
                return Err(invalid("Embedded loader catalog exceeds its size limit"));
            }
            hash.update(&buffer[..count]);
            snapshot.write_all(&buffer[..count]).map_err(crate::error::io_err)?;
        }
        if !hex::encode(hash.finalize()).eq_ignore_ascii_case(expected) {
            return Err(invalid("Embedded loader catalog SHA-256 mismatch"));
        }
        snapshot.rewind().map_err(crate::error::io_err)?;
        Self::from_verified_reader(snapshot)
    }
}

impl<R: Read + Seek> EmbeddedProfiles<R> {
    /// Run the ADB helper from this verified catalog with the selected Python interpreter.
    pub fn run_adb_helper(
        &mut self,
        python: &std::path::Path,
        args: &[std::ffi::OsString],
    ) -> Result<std::process::ExitStatus> {
        let directory = tempfile::tempdir().map_err(crate::error::io_err)?;
        let path = directory.path().join("adb_install.py");
        let mut entry = self.archive.by_name("adb_install.py")
            .map_err(|error| invalid(error.to_string()))?;
        let limit = 1024 * 1024;
        let mut script = File::create(&path).map_err(crate::error::io_err)?;
        let copied = std::io::copy(&mut entry.by_ref().take(limit + 1), &mut script)
            .map_err(crate::error::io_err)?;
        if copied == 0 || copied > limit || copied != entry.size() {
            return Err(invalid("Invalid embedded ADB helper size"));
        }
        drop(script);
        std::process::Command::new(python).arg("-I").arg(path).args(args)
            .status().map_err(crate::error::io_err)
    }

    fn from_verified_reader(reader: R) -> Result<Self> {
        let mut archive = zip::ZipArchive::new(reader).map_err(|error| invalid(error.to_string()))?;
        let manifest = {
            let mut entry = archive
                .by_name("melonloader-catalog.json")
                .map_err(|error| invalid(error.to_string()))?;
            if entry.size() > MAX_MANIFEST_BYTES {
                return Err(invalid("Embedded profile manifest is too large"));
            }
            let mut data = Vec::new();
            entry
                .by_ref()
                .take(MAX_MANIFEST_BYTES + 1)
                .read_to_end(&mut data)
                .map_err(crate::error::io_err)?;
            if data.len() as u64 > MAX_MANIFEST_BYTES {
                return Err(invalid("Embedded profile manifest is too large"));
            }
            serde_json::from_slice::<Manifest>(&data).map_err(crate::error::json_err)?
        };
        let mut profiles = HashSet::new();
        if manifest.schema_version != 1 || manifest.profiles.is_empty() {
            return Err(invalid("Unsupported embedded profile manifest"));
        }
        for profile in &manifest.profiles {
            let expected_path = format!(
                "packages/MelonLoader-net{}-{}.zip",
                profile.major, profile.rid
            );
            if !(6..=11).contains(&profile.major)
                || !RIDS.contains(&profile.rid.as_str())
                || !profiles.insert((profile.major, profile.rid.as_str()))
                || profile.path != expected_path
                || !(1..=MAX_PROFILE_BYTES).contains(&profile.bytes)
                || profile.sha256.len() != 64
                || !profile.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                return Err(invalid("Invalid embedded profile entry"));
            }
            let entry = archive.by_name(&profile.path).map_err(|error| invalid(error.to_string()))?;
            if entry.is_dir() || entry.size() != profile.bytes {
                return Err(invalid("Embedded profile size mismatch"));
            }
        }
        Ok(Self { manifest, archive })
    }

    pub fn profiles(&self) -> &[EmbeddedProfile] {
        &self.manifest.profiles
    }

    /// Return the immutable ZIP bytes for the manager's own install transaction.
    pub fn verified_package(&mut self, major: u8, rid: &str) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.copy_package(major, rid, &mut bytes)?;
        Ok(bytes)
    }

    /// Publish a complete verified profile without replacing an existing destination.
    pub fn extract_package(&mut self, major: u8, rid: &str, output: &std::path::Path) -> Result<()> {
        let directory = output.parent().filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        let mut staged = tempfile::NamedTempFile::new_in(directory).map_err(crate::error::io_err)?;
        self.copy_package(major, rid, staged.as_file_mut())?;
        staged.as_file().sync_all().map_err(crate::error::io_err)?;
        staged.persist_noclobber(output).map_err(|error| crate::error::io_err(error.error))?;
        Ok(())
    }

    fn copy_package(&mut self, major: u8, rid: &str, output: &mut impl Write) -> Result<()> {
        let profile = self
            .manifest
            .profiles
            .iter()
            .find(|profile| profile.major == major && profile.rid == rid)
            .ok_or_else(|| invalid(format!("Missing loader profile .NET {major} / {rid}")))?;
        let entry = self
            .archive
            .by_name(&profile.path)
            .map_err(|error| invalid(error.to_string()))?;
        if entry.size() != profile.bytes {
            return Err(invalid("Embedded profile size mismatch"));
        }
        let mut source = entry.take(profile.bytes + 1);
        let mut buffer = vec![0; 128 * 1024];
        let mut hash = Sha256::new();
        let mut written = 0u64;
        loop {
            let count = source.read(&mut buffer).map_err(crate::error::io_err)?;
            if count == 0 {
                break;
            }
            written += count as u64;
            if written > profile.bytes {
                return Err(invalid("Embedded profile size mismatch"));
            }
            hash.update(&buffer[..count]);
            output.write_all(&buffer[..count]).map_err(crate::error::io_err)?;
        }
        if written != profile.bytes
            || !hex::encode(hash.finalize()).eq_ignore_ascii_case(&profile.sha256)
        {
            return Err(invalid("Embedded profile SHA-256 mismatch"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn selects_profile_and_verifies_both_digests() {
        let payload = b"loader package";
        let path = "packages/MelonLoader-net10-win-x64.zip";
        let manifest = serde_json::json!({
            "schemaVersion": 1,
            "profiles": [{
                "major": 10, "rid": "win-x64", "path": path,
                "sha256": hex::encode(Sha256::digest(payload)), "bytes": payload.len()
            }]
        });
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("melonloader-catalog.json", options).unwrap();
        zip.write_all(manifest.to_string().as_bytes()).unwrap();
        zip.start_file(path, options).unwrap();
        zip.write_all(payload).unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        assert!(EmbeddedProfiles::open(bytes.clone(), &"0".repeat(64)).is_err());
        let digest = hex::encode(Sha256::digest(&bytes));
        let mut catalog = EmbeddedProfiles::open(bytes, &digest).unwrap();
        assert_eq!(catalog.verified_package(10, "win-x64").unwrap(), payload);
        assert!(catalog.verified_package(11, "win-x64").is_err());
    }
}
