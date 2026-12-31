//! Checksum-verified UEFI variable backup and rollback manager.

use crate::efivarfs::dirfd;
use crate::efivarfs::store::EfiVarStore;
use crate::error::{Result, SceError};
use crate::types::{EfiVariable, EfiVariableId};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MANIFEST_FILENAME: &str = "manifest.txt";
const MANIFEST_HEADER: &str = "# scewin-linux efivarfs backup manifest v1";
static BACKUP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Generate a unique backup directory path under `base_dir` with `prefix`.
pub fn unique_backup_dir(base_dir: &Path, prefix: &str) -> PathBuf {
    let seq = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| format!("{}-{:09}", d.as_secs(), d.subsec_nanos()))
        .unwrap_or_else(|_| "0".to_string());
    base_dir.join(format!(
        "{}-{}-{}-{}",
        prefix,
        stamp,
        std::process::id(),
        seq
    ))
}

/// Write a batch of `(original_snapshot, updated_var)` pairs to `store`.
/// If any write fails, attempts reverse-order rollback of all previously written
/// variables and returns [`SceError::PartialWrite`] with a full status report.
pub fn transactional_write_vars(
    store: &dyn EfiVarStore,
    updates: &[(EfiVariable, EfiVariable)],
) -> Result<()> {
    let mut written: Vec<&EfiVariable> = Vec::with_capacity(updates.len());

    for (orig, updated) in updates {
        if let Err(err) = store.write_var(updated) {
            let applied: Vec<String> = written.iter().map(|v| v.id.to_string()).collect();
            let mut rolled_back = Vec::new();
            let mut rollback_errors = Vec::new();

            for prev_orig in written.into_iter().rev() {
                match store.write_var(prev_orig) {
                    Ok(()) => rolled_back.push(prev_orig.id.to_string()),
                    Err(rb_err) => {
                        rollback_errors.push(format!("{}: {}", prev_orig.id, rb_err));
                    }
                }
            }

            return Err(SceError::PartialWrite {
                failed_var: updated.id.to_string(),
                cause: err.to_string(),
                applied,
                rolled_back,
                rollback_errors,
            });
        }
        written.push(orig);
    }

    Ok(())
}

/// Metadata for a single backed-up UEFI variable in a [`BackupManifest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupEntry {
    pub var_id: EfiVariableId,
    pub filename: String,
    pub attributes: u32,
    pub data_len: usize,
    /// Lowercase hex SHA-256 checksum of the raw `[4B attrs][payload]` `.efivar` file.
    pub sha256: String,
}

/// Manifest describing all variables stored in a backup directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupManifest {
    pub created_unix_secs: u64,
    pub entries: Vec<BackupEntry>,
}

/// Creates and restores checksum-verified backups of UEFI variables.
pub struct BackupManager;

impl BackupManager {
    /// Read each variable in `var_ids` from `store`, write `<Name>-<guid>.efivar`
    /// (exact `[4B LE attrs][payload]`) into `backup_dir`, and record a
    /// checksummed `manifest.txt`.
    ///
    /// Refuses to write into a non-empty `backup_dir` to avoid overwriting existing
    /// recovery points. Uses no-follow, exclusive file creation on Linux.
    pub fn create_backup(
        store: &dyn EfiVarStore,
        var_ids: &[EfiVariableId],
        backup_dir: &Path,
    ) -> Result<BackupManifest> {
        // Validate every variable ID up front before touching the filesystem.
        for id in var_ids {
            id.validate()?;
        }

        // Refuse to reuse a non-empty backup directory.
        if backup_dir.exists() {
            let meta = fs::symlink_metadata(backup_dir).map_err(|e| SceError::io(backup_dir, e))?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(SceError::BackupError(format!(
                    "Backup destination '{}' must be a regular directory (not a file or symlink)",
                    backup_dir.display()
                )));
            }
            let mut entries = fs::read_dir(backup_dir).map_err(|e| SceError::io(backup_dir, e))?;
            if entries.next().is_some() {
                return Err(SceError::BackupError(format!(
                    "Backup directory '{}' is not empty; refusing to overwrite existing recovery point",
                    backup_dir.display()
                )));
            }
        } else {
            fs::create_dir_all(backup_dir).map_err(|e| SceError::io(backup_dir, e))?;
        }

        let mut seen = BTreeSet::new();
        let mut entries = Vec::with_capacity(var_ids.len());

        for id in var_ids {
            if !seen.insert(id.clone()) {
                continue;
            }

            let var = store.read_var(id)?;
            var.id.validate()?;
            let raw = encode_efivar(&var);
            let sha256 = sha256_hex(&raw);
            let filename = format!("{}.efivar", var.id.filename());
            dirfd::validate_single_component(&filename)?;

            write_backup_file(backup_dir, &filename, &raw)?;

            entries.push(BackupEntry {
                var_id: var.id,
                filename,
                attributes: var.attributes,
                data_len: var.data.len(),
                sha256,
            });
        }

        let created_unix_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let manifest = BackupManifest {
            created_unix_secs,
            entries,
        };

        let serialized = serialize_manifest(&manifest);
        write_backup_file(backup_dir, MANIFEST_FILENAME, serialized.as_bytes())?;

        Ok(manifest)
    }

    /// Parse `manifest.txt` from `backup_dir` without reading variable payloads.
    pub fn load_manifest(backup_dir: &Path) -> Result<BackupManifest> {
        let bytes = read_backup_file(backup_dir, MANIFEST_FILENAME).map_err(|e| {
            SceError::BackupError(format!(
                "Failed to read backup manifest in '{}': {}",
                backup_dir.display(),
                e
            ))
        })?;
        let text = String::from_utf8(bytes).map_err(|_| {
            SceError::BackupError(format!(
                "Backup manifest in '{}' is not valid UTF-8",
                backup_dir.display()
            ))
        })?;
        parse_manifest(&text)
    }

    /// Verify all backed-up `.efivar` files in `backup_dir` against `manifest.txt`
    /// and restore them to `store` (unless `dry_run` is `true`).
    ///
    /// Verification runs completely before any variable is written to `store`,
    /// missing variables are never created, current target variables are snapshotted
    /// before mutation, and multi-variable writes roll back in reverse order on failure.
    pub fn restore_backup(
        store: &dyn EfiVarStore,
        backup_dir: &Path,
        dry_run: bool,
    ) -> Result<Vec<EfiVariableId>> {
        Self::restore_backup_with_snapshot(store, backup_dir, None, dry_run)
    }

    /// Same as [`BackupManager::restore_backup`], allowing an explicit directory for
    /// the pre-restore safety snapshot of current target variables.
    pub fn restore_backup_with_snapshot(
        store: &dyn EfiVarStore,
        backup_dir: &Path,
        pre_restore_snapshot_dir: Option<&Path>,
        dry_run: bool,
    ) -> Result<Vec<EfiVariableId>> {
        let manifest = Self::load_manifest(backup_dir)?;
        let mut updates: Vec<(EfiVariable, EfiVariable)> =
            Vec::with_capacity(manifest.entries.len());

        // Pass 1: Read and verify every variable file and verify every target exists in `store`.
        for entry in &manifest.entries {
            entry.var_id.validate()?;
            let expected_filename = format!("{}.efivar", entry.var_id.filename());
            if entry.filename != expected_filename {
                return Err(SceError::BackupError(format!(
                    "Manifest filename '{}' does not match variable ID '{}' (expected '{}')",
                    entry.filename, entry.var_id, expected_filename
                )));
            }

            let raw = read_backup_file(backup_dir, &entry.filename).map_err(|e| {
                SceError::BackupError(format!(
                    "Failed to read backup file '{}': {}",
                    entry.filename, e
                ))
            })?;

            let actual_sha256 = sha256_hex(&raw);
            if actual_sha256 != entry.sha256 {
                return Err(SceError::BackupError(format!(
                    "Checksum mismatch for '{}': expected {}, got {}",
                    entry.var_id, entry.sha256, actual_sha256
                )));
            }

            let expected_len = entry.data_len.checked_add(4).ok_or_else(|| {
                SceError::BackupError(format!(
                    "Length overflow in manifest for '{}'",
                    entry.var_id
                ))
            })?;

            if raw.len() != expected_len {
                return Err(SceError::BackupError(format!(
                    "Length mismatch for '{}': expected {} byte(s), got {} byte(s)",
                    entry.var_id,
                    expected_len,
                    raw.len()
                )));
            }

            let attrs = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
            if attrs != entry.attributes {
                return Err(SceError::BackupError(format!(
                    "Attribute header mismatch for '{}': expected 0x{:08X}, got 0x{:08X}",
                    entry.var_id, entry.attributes, attrs
                )));
            }

            // Do not create missing variables during restore.
            if !store.var_exists(&entry.var_id) {
                return Err(SceError::VariableNotFound(format!(
                    "Refusing to create missing UEFI variable '{}' during restore",
                    entry.var_id
                )));
            }

            let current_var = store.read_var(&entry.var_id)?;
            let target_var = EfiVariable {
                id: entry.var_id.clone(),
                attributes: attrs,
                data: raw[4..].to_vec(),
            };
            updates.push((current_var, target_var));
        }

        let restored_ids: Vec<EfiVariableId> = updates
            .iter()
            .map(|(_, target)| target.id.clone())
            .collect();

        if dry_run || updates.is_empty() {
            return Ok(restored_ids);
        }

        // Snapshot current variable states before overwriting anything.
        let snapshot_dir = match pre_restore_snapshot_dir {
            Some(dir) => dir.to_path_buf(),
            None => {
                let parent = backup_dir.parent().unwrap_or_else(|| Path::new("."));
                let base_name = backup_dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("backup");
                unique_backup_dir(parent, &format!("{}-pre-restore", base_name))
            }
        };
        Self::create_backup(store, &restored_ids, &snapshot_dir)?;

        // Pass 2: Write verified variables transactionally with reverse-order rollback on error.
        transactional_write_vars(store, &updates)?;

        Ok(restored_ids)
    }
}

fn read_backup_file(dir: &Path, filename: &str) -> Result<Vec<u8>> {
    dirfd::validate_single_component(filename)?;
    #[cfg(target_os = "linux")]
    {
        dirfd::sys::read_all_no_follow(dir, filename)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let path = dir.join(filename);
        fs::read(&path).map_err(|e| SceError::io(&path, e))
    }
}

fn write_backup_file(dir: &Path, filename: &str, data: &[u8]) -> Result<()> {
    dirfd::validate_single_component(filename)?;
    #[cfg(target_os = "linux")]
    {
        dirfd::sys::write_new_file_no_follow(dir, filename, data)
    }
    #[cfg(not(target_os = "linux"))]
    {
        use std::io::Write;
        let path = dir.join(filename);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| SceError::io(&path, e))?;
        file.write_all(data).map_err(|e| SceError::io(&path, e))
    }
}

fn encode_efivar(var: &EfiVariable) -> Vec<u8> {
    let mut raw = Vec::with_capacity(4 + var.data.len());
    raw.extend_from_slice(&var.attributes.to_le_bytes());
    raw.extend_from_slice(&var.data);
    raw
}

fn serialize_manifest(manifest: &BackupManifest) -> String {
    let mut out = String::new();
    out.push_str(MANIFEST_HEADER);
    out.push('\n');
    out.push_str(&format!(
        "created_unix_secs={}\n",
        manifest.created_unix_secs
    ));
    out.push_str(&format!("count={}\n", manifest.entries.len()));
    for entry in &manifest.entries {
        out.push_str(&format!(
            "entry={}|{}|0x{:08x}|{}|{}\n",
            entry.var_id, entry.filename, entry.attributes, entry.data_len, entry.sha256
        ));
    }
    out
}

fn parse_manifest(text: &str) -> Result<BackupManifest> {
    let mut created_unix_secs: Option<u64> = None;
    let mut declared_count: Option<usize> = None;
    let mut entries = Vec::new();
    let mut seen_vars = BTreeSet::new();
    let mut seen_files = BTreeSet::new();

    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line_no = idx + 1;

        if let Some(val) = line.strip_prefix("created_unix_secs=") {
            created_unix_secs = Some(val.parse::<u64>().map_err(|_| {
                SceError::BackupError(format!(
                    "Invalid created_unix_secs at manifest line {}",
                    line_no
                ))
            })?);
        } else if let Some(val) = line.strip_prefix("count=") {
            declared_count = Some(val.parse::<usize>().map_err(|_| {
                SceError::BackupError(format!("Invalid count at manifest line {}", line_no))
            })?);
        } else if let Some(val) = line.strip_prefix("entry=") {
            let parts: Vec<&str> = val.split('|').collect();
            if parts.len() != 5 {
                return Err(SceError::BackupError(format!(
                    "Malformed manifest entry at line {} (expected 5 fields)",
                    line_no
                )));
            }
            let var_id = EfiVariableId::from_str(parts[0]).map_err(|e| {
                SceError::BackupError(format!(
                    "Invalid variable ID at manifest line {}: {}",
                    line_no, e
                ))
            })?;
            var_id.validate().map_err(|e| {
                SceError::BackupError(format!(
                    "Unsafe variable ID at manifest line {}: {}",
                    line_no, e
                ))
            })?;
            let filename = parts[1].to_string();
            let expected_filename = format!("{}.efivar", var_id.filename());
            if dirfd::validate_single_component(&filename).is_err() || filename != expected_filename
            {
                return Err(SceError::BackupError(format!(
                    "Manifest filename '{}' does not match validated variable ID '{}' (expected '{}') at line {}",
                    filename, var_id, expected_filename, line_no
                )));
            }
            if !seen_vars.insert(var_id.clone()) {
                return Err(SceError::BackupError(format!(
                    "Duplicate variable ID '{}' in manifest at line {}",
                    var_id, line_no
                )));
            }
            if !seen_files.insert(filename.clone()) {
                return Err(SceError::BackupError(format!(
                    "Duplicate backup filename '{}' in manifest at line {}",
                    filename, line_no
                )));
            }
            let attr_hex = parts[2]
                .strip_prefix("0x")
                .or_else(|| parts[2].strip_prefix("0X"))
                .unwrap_or(parts[2]);
            let attributes = u32::from_str_radix(attr_hex, 16).map_err(|_| {
                SceError::BackupError(format!("Invalid attributes at manifest line {}", line_no))
            })?;
            let data_len = parts[3].parse::<usize>().map_err(|_| {
                SceError::BackupError(format!("Invalid data_len at manifest line {}", line_no))
            })?;
            let sha256 = parts[4].to_ascii_lowercase();
            if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(SceError::BackupError(format!(
                    "Invalid SHA-256 checksum at manifest line {}",
                    line_no
                )));
            }

            entries.push(BackupEntry {
                var_id,
                filename,
                attributes,
                data_len,
                sha256,
            });
        } else {
            return Err(SceError::BackupError(format!(
                "Unrecognized manifest directive at line {}: '{}'",
                line_no, line
            )));
        }
    }

    let created = created_unix_secs.ok_or_else(|| {
        SceError::BackupError("Manifest missing required 'created_unix_secs' field".to_string())
    })?;

    if let Some(expected) = declared_count {
        if expected != entries.len() {
            return Err(SceError::BackupError(format!(
                "Manifest entry count mismatch: declared {}, found {}",
                expected,
                entries.len()
            )));
        }
    }

    Ok(BackupManifest {
        created_unix_secs: created,
        entries,
    })
}

/// Clean-room FIPS 180-4 SHA-256 implementation returning a 64-char lowercase hex digest.
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0x00);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, &word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        hex.push_str(&format!("{:08x}", word));
    }
    hex
}
