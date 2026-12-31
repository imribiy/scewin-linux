//! Checksum-verified UEFI variable backup and rollback manager.

use crate::efivarfs::store::EfiVarStore;
use crate::error::{Result, SceError};
use crate::types::{EfiVariable, EfiVariableId};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

const MANIFEST_FILENAME: &str = "manifest.txt";
const MANIFEST_HEADER: &str = "# scewin-linux efivarfs backup manifest v1";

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
    pub fn create_backup(
        store: &dyn EfiVarStore,
        var_ids: &[EfiVariableId],
        backup_dir: &Path,
    ) -> Result<BackupManifest> {
        fs::create_dir_all(backup_dir).map_err(|e| SceError::io(backup_dir, e))?;

        let mut seen = BTreeSet::new();
        let mut entries = Vec::with_capacity(var_ids.len());

        for id in var_ids {
            if !seen.insert(id.clone()) {
                continue;
            }

            let var = store.read_var(id)?;
            let raw = encode_efivar(&var);
            let sha256 = sha256_hex(&raw);
            let filename = format!("{}.efivar", var.id.filename());
            let file_path = backup_dir.join(&filename);

            fs::write(&file_path, &raw).map_err(|e| SceError::io(&file_path, e))?;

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

        let manifest_path = backup_dir.join(MANIFEST_FILENAME);
        let serialized = serialize_manifest(&manifest);
        fs::write(&manifest_path, serialized).map_err(|e| SceError::io(&manifest_path, e))?;

        Ok(manifest)
    }

    /// Parse `manifest.txt` from `backup_dir` without reading variable payloads.
    pub fn load_manifest(backup_dir: &Path) -> Result<BackupManifest> {
        let manifest_path = backup_dir.join(MANIFEST_FILENAME);
        let text = fs::read_to_string(&manifest_path).map_err(|e| {
            SceError::BackupError(format!(
                "Failed to read backup manifest '{}': {}",
                manifest_path.display(),
                e
            ))
        })?;
        parse_manifest(&text)
    }

    /// Verify all backed-up `.efivar` files in `backup_dir` against `manifest.txt`
    /// and restore them to `store` (unless `dry_run` is `true`).
    ///
    /// Verification runs completely before any variable is written to `store`,
    /// ensuring tampered or truncated backups never partially overwrite NVRAM.
    pub fn restore_backup(
        store: &dyn EfiVarStore,
        backup_dir: &Path,
        dry_run: bool,
    ) -> Result<Vec<EfiVariableId>> {
        let manifest = Self::load_manifest(backup_dir)?;
        let mut verified_vars = Vec::with_capacity(manifest.entries.len());

        // Pass 1: Read and verify every variable file before touching `store`.
        for entry in &manifest.entries {
            let file_path = backup_dir.join(&entry.filename);
            let raw = fs::read(&file_path).map_err(|e| {
                SceError::BackupError(format!(
                    "Failed to read backup file '{}': {}",
                    file_path.display(),
                    e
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

            verified_vars.push(EfiVariable {
                id: entry.var_id.clone(),
                attributes: attrs,
                data: raw[4..].to_vec(),
            });
        }

        // Pass 2: Write verified variables unless dry-run.
        let mut restored_ids = Vec::with_capacity(verified_vars.len());
        for var in verified_vars {
            if !dry_run {
                store.write_var(&var)?;
            }
            restored_ids.push(var.id);
        }

        Ok(restored_ids)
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
            let filename = parts[1].to_string();
            if filename.is_empty()
                || filename.contains('/')
                || filename.contains('\\')
                || filename.contains("..")
            {
                return Err(SceError::BackupError(format!(
                    "Unsafe backup filename '{}' at manifest line {}",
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
