//! Live Linux UEFI HII Database auto-discovery via the `HiiDB` EFI variable and `/dev/mem`.
//!
//! Many AMI Aptio / UEFI motherboards publish `HiiDB-1b838190-4625-4ead-abc9-cd5e6af18fe0`
//! (or `HiiDb-...`) in `efivarfs`, containing the size and physical memory address of the
//! active UEFI HII Database. When running with root privileges (`CAP_SYS_RAWIO`), this module
//! reads that region from `/dev/mem` (read-only) and parses the live HII packages directly.

use crate::efivarfs::EfiVarStore;
use crate::error::{Result, SceError};
use crate::hii::{parse_hii_package_list, scan_hii_packages, HiiDatabase};
use crate::types::{EfiVariableId, Guid};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::str::FromStr;

pub const DEFAULT_DEV_MEM: &str = "/dev/mem";
pub const HIIDB_GUID_STR: &str = "1b838190-4625-4ead-abc9-cd5e6af18fe0";
const MAX_HIIDB_SIZE: usize = 64 * 1024 * 1024; // 64 MiB safety cap

/// Decoded `(size, phys_addr)` pointer stored inside the `HiiDB` EFI variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HiiDbPointer {
    pub size: usize,
    pub phys_addr: u64,
}

/// Decode the binary payload of `HiiDB-1b838190-4625-4ead-abc9-cd5e6af18fe0`.
///
/// Supports standard 8-byte `(u32 size, u32 phys_addr)`, 12-byte `(u32 size, u64 phys_addr)`,
/// and 16-byte `(u64 size, u64 phys_addr)` little-endian layouts.
pub fn parse_hiidb_pointer(payload: &[u8]) -> Result<HiiDbPointer> {
    let (size, phys_addr) = match payload.len() {
        8 => {
            let size =
                u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
            let addr = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]) as u64;
            (size, addr)
        }
        12 => {
            let size =
                u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
            let addr = u64::from_le_bytes([
                payload[4],
                payload[5],
                payload[6],
                payload[7],
                payload[8],
                payload[9],
                payload[10],
                payload[11],
            ]);
            (size, addr)
        }
        16 => {
            let size = u64::from_le_bytes([
                payload[0], payload[1], payload[2], payload[3], payload[4], payload[5], payload[6],
                payload[7],
            ]) as usize;
            let addr = u64::from_le_bytes([
                payload[8],
                payload[9],
                payload[10],
                payload[11],
                payload[12],
                payload[13],
                payload[14],
                payload[15],
            ]);
            (size, addr)
        }
        other => {
            return Err(SceError::HiiParse {
                offset: 0,
                message: format!(
                    "Unexpected HiiDB variable payload size {} bytes (expected 8, 12, or 16)",
                    other
                ),
            });
        }
    };

    if size == 0 || size > MAX_HIIDB_SIZE || phys_addr == 0 {
        return Err(SceError::HiiParse {
            offset: 0,
            message: format!(
                "Invalid HiiDB pointer (size=0x{:X}, phys_addr=0x{:X})",
                size, phys_addr
            ),
        });
    }

    Ok(HiiDbPointer { size, phys_addr })
}

/// Locate the `HiiDB` variable in `store` (matching `HiiDB` or `HiiDb` with the standard GUID).
pub fn find_hiidb_var(store: &dyn EfiVarStore) -> Result<EfiVariableId> {
    let guid = Guid::from_str(HIIDB_GUID_STR)?;
    for name in ["HiiDB", "HiiDb", "hiidb"] {
        let candidate = EfiVariableId::new(name, guid);
        if store.var_exists(&candidate) {
            return Ok(candidate);
        }
    }
    // Fallback: scan listed variables requiring BOTH the standard HiiDB GUID and name.
    if let Ok(vars) = store.list_vars() {
        if let Some(found) = vars
            .into_iter()
            .find(|v| v.guid == guid && v.name.eq_ignore_ascii_case("hiidb"))
        {
            return Ok(found);
        }
    }
    Err(SceError::VariableNotFound(format!(
        "HiiDB-{} (not exposed by this firmware; supply --hii <hiidump.bin>)",
        HIIDB_GUID_STR
    )))
}

/// Read raw live HII Database bytes using `HiiDB` from `store` and `mem_path` (usually `/dev/mem`).
pub fn read_live_hiidb_bytes(store: &dyn EfiVarStore, mem_path: &Path) -> Result<Vec<u8>> {
    let var_id = find_hiidb_var(store)?;
    let var = store.read_var(&var_id)?;
    let ptr = parse_hiidb_pointer(&var.data)?;

    let mut file = File::open(mem_path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            SceError::PermissionDenied {
                path: mem_path.to_path_buf(),
                hint: "Reading live HiiDB requires root /dev/mem access. On systems with Kernel Lockdown / Secure Boot, use an offline HII dump via --hii <hiidump.bin> or place hiidump.bin in this folder.".to_string(),
            }
        } else {
            SceError::io(mem_path, e)
        }
    })?;

    file.seek(SeekFrom::Start(ptr.phys_addr))
        .map_err(|e| SceError::io(mem_path, e))?;

    let mut buf = vec![0u8; ptr.size];
    file.read_exact(&mut buf).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            SceError::PermissionDenied {
                path: mem_path.to_path_buf(),
                hint: format!(
                    "Kernel blocked /dev/mem read at 0x{:X} ({} bytes). Supply an offline HII dump with --hii <hiidump.bin> or place hiidump.bin in this folder.",
                    ptr.phys_addr, ptr.size
                ),
            }
        } else {
            SceError::io(mem_path, e)
        }
    })?;

    Ok(buf)
}

/// Auto-discover and parse the live UEFI HII Database from `store` + `mem_path`.
pub fn load_live_hiidb(
    store: &dyn EfiVarStore,
    mem_path: &Path,
    preferred_lang: &str,
) -> Result<HiiDatabase> {
    let bytes = read_live_hiidb_bytes(store, mem_path)?;
    match parse_hii_package_list(&bytes, preferred_lang) {
        Ok(db) if !db.questions.is_empty() => Ok(db),
        _ => {
            let scanned = scan_hii_packages(&bytes, preferred_lang)?;
            if scanned.questions.is_empty() {
                Err(SceError::HiiParse {
                    offset: 0,
                    message: "Live HiiDB was read, but no UEFI HII questions were found."
                        .to_string(),
                })
            } else {
                Ok(scanned)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::efivarfs::MemoryEfivarStore;
    use crate::hii::builder::{FormPackageBuilder, HiiPackageListBuilder, StringPackageBuilder};
    use crate::types::{efi_attrs, EfiVariable};
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn parse_hiidb_pointer_8_12_16_bytes() {
        // Real-world 8-byte layout: size=0x0010E3C4, addr=0x79753000
        let p8 = parse_hiidb_pointer(&[0xc4, 0xe3, 0x10, 0x00, 0x00, 0x30, 0x75, 0x79]).unwrap();
        assert_eq!(p8.size, 0x0010_E3C4);
        assert_eq!(p8.phys_addr, 0x7975_3000);

        // 12-byte layout
        let mut raw12 = Vec::new();
        raw12.extend_from_slice(&0x1000u32.to_le_bytes());
        raw12.extend_from_slice(&0x0000_0001_2000_0000u64.to_le_bytes());
        let p12 = parse_hiidb_pointer(&raw12).unwrap();
        assert_eq!(p12.size, 0x1000);
        assert_eq!(p12.phys_addr, 0x0000_0001_2000_0000);

        // Reject invalid
        assert!(parse_hiidb_pointer(&[0; 4]).is_err());
        assert!(parse_hiidb_pointer(&[0; 8]).is_err());
    }

    #[test]
    fn load_live_hiidb_from_mock_mem_file() {
        let guid = Guid::from_str("ec87d643-eba4-4bb5-a1e5-3f3e36b20da9").unwrap();
        let mut strs = StringPackageBuilder::new("en-US");
        let fs_title = strs.add_string("Main");
        let form_title = strs.add_string("Power");
        let q_prompt = strs.add_string("Enhanced C-states");
        let opt0 = strs.add_string("Disabled");
        let opt1 = strs.add_string("Enabled");

        let mut form = FormPackageBuilder::new();
        form.form_set(guid, fs_title, 0)
            .varstore(guid, 1, 0x20, "Setup")
            .form(1, form_title)
            .one_of(q_prompt, 0, 1, 1, 0x10, 1)
            .one_of_option(opt0, 0, 1, false)
            .one_of_option(opt1, 1, 1, true)
            .end()
            .end()
            .end();

        let mut list = HiiPackageListBuilder::new(guid);
        list.add_string_package(&strs).add_form_package(&form);
        let hii_bytes = list.build();

        // Write mock /dev/mem with padding before offset 0x200
        let offset = 0x200u32;
        let mut mem_img = vec![0u8; offset as usize];
        mem_img.extend_from_slice(&hii_bytes);

        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mem_path =
            std::env::temp_dir().join(format!("scewin_mock_mem_{}_{}.bin", std::process::id(), id));
        fs::write(&mem_path, &mem_img).unwrap();

        let mut ptr_bytes = Vec::new();
        ptr_bytes.extend_from_slice(&(hii_bytes.len() as u32).to_le_bytes());
        ptr_bytes.extend_from_slice(&offset.to_le_bytes());

        let store = MemoryEfivarStore::new();
        store.insert(EfiVariable {
            id: EfiVariableId::new("HiiDB", Guid::from_str(HIIDB_GUID_STR).unwrap()),
            attributes: efi_attrs::BOOTSERVICE_ACCESS | efi_attrs::RUNTIME_ACCESS,
            data: ptr_bytes,
        });

        let db = load_live_hiidb(&store, &mem_path, "en-US").unwrap();
        assert_eq!(db.questions.len(), 1);
        assert_eq!(db.questions[0].prompt, "Enhanced C-states");

        let _ = fs::remove_file(&mem_path);
    }
}
