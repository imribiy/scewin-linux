use super::backup::sha256_hex;
use super::*;
use crate::error::SceError;
use crate::types::{efi_attrs, EfiVariable, EfiVariableId};
use std::fs;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory under `std::env::temp_dir()` for isolated tests.
/// NEVER touches `/sys/firmware/efi/efivars`.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("scewin_efivarfs_{}_{}_{}", prefix, pid, id));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn sample_id(name: &str) -> EfiVariableId {
    EfiVariableId::from_str(&format!("{}-ec87d643-eba4-4bb5-a1e5-3f3e36b20da9", name)).unwrap()
}

fn sample_var(name: &str, attrs: u32, data: Vec<u8>) -> EfiVariable {
    EfiVariable {
        id: sample_id(name),
        attributes: attrs,
        data,
    }
}

#[test]
fn sys_store_read_write_and_attribute_preservation() {
    let dir = TempDir::new("rw");
    let store = SysEfivarfsStore::new(&dir.path);

    let attrs = efi_attrs::NON_VOLATILE | efi_attrs::BOOTSERVICE_ACCESS | efi_attrs::RUNTIME_ACCESS;
    let var = sample_var("Setup", attrs, vec![0x10, 0x20, 0x30, 0x40, 0x55]);

    assert!(!store.var_exists(&var.id));
    store.write_var(&var).unwrap();
    assert!(store.var_exists(&var.id));

    // Verify exact raw on-disk layout: [4-byte LE attributes][payload]
    let raw = fs::read(store.var_path(&var.id)).unwrap();
    assert_eq!(raw.len(), 4 + 5);
    assert_eq!(&raw[0..4], &attrs.to_le_bytes());
    assert_eq!(&raw[4..], &[0x10, 0x20, 0x30, 0x40, 0x55]);

    // Read back through EfiVarStore
    let loaded = store.read_var(&var.id).unwrap();
    assert_eq!(loaded, var);

    // Overwrite with modified payload and verify attributes remain exact
    let mut updated = loaded.clone();
    updated.data[2] = 0xFF;
    store.write_var(&updated).unwrap();

    let reloaded = store.read_var(&var.id).unwrap();
    assert_eq!(reloaded.attributes, attrs);
    assert_eq!(reloaded.data, vec![0x10, 0x20, 0xFF, 0x40, 0x55]);
}

#[test]
fn sys_store_list_skips_non_var_files_and_sorts() {
    let dir = TempDir::new("list");
    let store = SysEfivarfsStore::new(&dir.path);

    let v_b = sample_var("SetupB", 0x07, vec![1, 2]);
    let v_a = sample_var("SetupA", 0x07, vec![3, 4]);
    store.write_var(&v_b).unwrap();
    store.write_var(&v_a).unwrap();

    // Non-matching files should be ignored
    fs::write(dir.path.join("README.txt"), b"ignore me").unwrap();
    fs::write(dir.path.join("short-file"), b"ignore").unwrap();

    let listed = store.list_vars().unwrap();
    assert_eq!(listed, vec![v_a.id, v_b.id]);
}

#[test]
fn sys_store_handles_missing_and_truncated_files() {
    let dir = TempDir::new("err");
    let store = SysEfivarfsStore::new(&dir.path);
    let missing_id = sample_id("DoesNotExist");

    match store.read_var(&missing_id) {
        Err(SceError::VariableNotFound(_)) => {}
        other => panic!("expected VariableNotFound, got {:?}", other),
    }

    // Write a corrupted 2-byte file (< 4 byte attribute header)
    let corrupt_id = sample_id("Corrupt");
    fs::write(store.var_path(&corrupt_id), [0x07, 0x00]).unwrap();
    assert!(store.read_var(&corrupt_id).is_err());
}

#[test]
fn sys_store_doctor_check_existing_and_missing() {
    let dir = TempDir::new("doctor");
    let store = SysEfivarfsStore::new(&dir.path);
    store
        .write_var(&sample_var("Setup", 0x07, vec![0; 8]))
        .unwrap();

    assert!(store.is_efi_booted());
    let status = store.doctor_check();
    assert!(status.exists);
    assert!(status.readable);
    assert!(status.writable);
    assert_eq!(status.var_count, 1);

    let missing_store = SysEfivarfsStore::new(dir.path.join("nonexistent_subdir"));
    assert!(!missing_store.is_efi_booted());
    let missing_status = missing_store.doctor_check();
    assert!(!missing_status.exists);
    assert!(!missing_status.readable);
    assert!(!missing_status.writable);
    assert_eq!(missing_status.var_count, 0);
}

#[test]
fn memory_store_crud() {
    let v1 = sample_var("Setup", 0x07, vec![1, 2, 3]);
    let v2 = sample_var("CpuSetup", 0x07, vec![4, 5]);
    let store = MemoryEfivarStore::from_vars([v1.clone()]);

    assert_eq!(store.len(), 1);
    assert!(!store.is_empty());
    assert!(store.var_exists(&v1.id));
    assert!(!store.var_exists(&v2.id));

    store.write_var(&v2).unwrap();
    assert_eq!(store.len(), 2);
    assert_eq!(store.read_var(&v2.id).unwrap(), v2);
    assert_eq!(
        store.list_vars().unwrap(),
        vec![v2.id.clone(), v1.id.clone()]
    );

    let removed = store.remove(&v1.id);
    assert_eq!(removed, Some(v1));
    assert_eq!(store.len(), 1);
}

#[test]
fn apply_patches_bounds_and_atomicity() {
    let mut var = sample_var("Setup", 0x07, vec![0xAA, 0xBB, 0xCC, 0xDD]);
    let id = var.id.clone();

    // Valid multi-patch
    let patches = vec![
        VarPatch {
            var_id: id.clone(),
            offset: 0,
            new_bytes: vec![0x11],
            label: "first".to_string(),
        },
        VarPatch {
            var_id: id.clone(),
            offset: 2,
            new_bytes: vec![0x33, 0x44],
            label: "tail".to_string(),
        },
    ];
    apply_patches_to_var(&mut var, &patches).unwrap();
    assert_eq!(var.data, vec![0x11, 0xBB, 0x33, 0x44]);

    // Out-of-bounds second patch must NOT apply the first patch (atomic validation)
    let bad_patches = vec![
        VarPatch {
            var_id: id.clone(),
            offset: 0,
            new_bytes: vec![0x99],
            label: "valid_first".to_string(),
        },
        VarPatch {
            var_id: id.clone(),
            offset: 3,
            new_bytes: vec![0x01, 0x02],
            label: "oob_second".to_string(),
        },
    ];
    match apply_patches_to_var(&mut var, &bad_patches) {
        Err(SceError::OutOfBounds {
            offset: 3,
            width: 2,
            len: 4,
            ..
        }) => {}
        other => panic!("expected OutOfBounds, got {:?}", other),
    }
    // Data must remain completely unchanged
    assert_eq!(var.data, vec![0x11, 0xBB, 0x33, 0x44]);

    // Overflowing offset + width
    let overflow_patch = vec![VarPatch {
        var_id: id.clone(),
        offset: usize::MAX,
        new_bytes: vec![0x01],
        label: "overflow".to_string(),
    }];
    assert!(matches!(
        apply_patches_to_var(&mut var, &overflow_patch),
        Err(SceError::OutOfBounds { .. })
    ));

    // Wrong variable ID
    let wrong_id_patch = vec![VarPatch {
        var_id: sample_id("OtherVar"),
        offset: 0,
        new_bytes: vec![0x01],
        label: "wrong_id".to_string(),
    }];
    assert!(matches!(
        apply_patches_to_var(&mut var, &wrong_id_patch),
        Err(SceError::InvalidValue(_))
    ));
}

#[test]
fn sha256_known_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn backup_and_restore_round_trip_and_dry_run() {
    let dir = TempDir::new("backup_ok");
    let store_dir = dir.path.join("efivars");
    let backup_dir = dir.path.join("backup");
    fs::create_dir_all(&store_dir).unwrap();

    let store = SysEfivarfsStore::new(&store_dir);
    let v1 = sample_var("Setup", 0x07, vec![0x01, 0x02, 0x03, 0x04]);
    let v2 = sample_var("CpuSetup", 0x03, vec![0xDE, 0xAD, 0xBE, 0xEF, 0x00]);
    store.write_var(&v1).unwrap();
    store.write_var(&v2).unwrap();

    // Pass duplicate ID to ensure deduplication works
    let manifest = BackupManager::create_backup(
        &store,
        &[v1.id.clone(), v2.id.clone(), v1.id.clone()],
        &backup_dir,
    )
    .unwrap();
    assert_eq!(manifest.entries.len(), 2);

    // Mutate both variables in the store
    let mut v1_mod = v1.clone();
    v1_mod.data = vec![0xFF, 0xFF, 0xFF, 0xFF];
    let mut v2_mod = v2.clone();
    v2_mod.data[0] = 0x00;
    store.write_var(&v1_mod).unwrap();
    store.write_var(&v2_mod).unwrap();

    // Dry-run restore must verify checksums without modifying the store
    let dry_ids = BackupManager::restore_backup(&store, &backup_dir, true).unwrap();
    assert_eq!(dry_ids, vec![v1.id.clone(), v2.id.clone()]);
    assert_eq!(store.read_var(&v1.id).unwrap().data, v1_mod.data);
    assert_eq!(store.read_var(&v2.id).unwrap().data, v2_mod.data);

    // Real restore must recover both variables byte-for-byte including attributes
    let restored = BackupManager::restore_backup(&store, &backup_dir, false).unwrap();
    assert_eq!(restored, vec![v1.id.clone(), v2.id.clone()]);
    assert_eq!(store.read_var(&v1.id).unwrap(), v1);
    assert_eq!(store.read_var(&v2.id).unwrap(), v2);
}

#[test]
fn backup_detects_tampering_and_aborts_before_writes() {
    let dir = TempDir::new("backup_tamper");
    let backup_dir = dir.path.join("backup");

    let v1 = sample_var("Setup", 0x07, vec![0x10, 0x20, 0x30]);
    let v2 = sample_var("CpuSetup", 0x07, vec![0x40, 0x50, 0x60]);
    let store = MemoryEfivarStore::from_vars([v1.clone(), v2.clone()]);

    let manifest =
        BackupManager::create_backup(&store, &[v1.id.clone(), v2.id.clone()], &backup_dir).unwrap();

    // Modify store so we can detect if restore partially wrote v1 before failing on v2
    let mut v1_dirty = v1.clone();
    v1_dirty.data = vec![0x99, 0x99, 0x99];
    store.write_var(&v1_dirty).unwrap();

    // Tamper with a single byte of the SECOND backup file
    let v2_file = backup_dir.join(&manifest.entries[1].filename);
    let mut raw = fs::read(&v2_file).unwrap();
    raw[5] ^= 0x01;
    fs::write(&v2_file, &raw).unwrap();

    let err = BackupManager::restore_backup(&store, &backup_dir, false).unwrap_err();
    assert!(
        matches!(err, SceError::BackupError(ref msg) if msg.contains("Checksum mismatch")),
        "expected checksum mismatch error, got {:?}",
        err
    );

    // Crucial safety check: v1 must NOT have been overwritten during the failed restore
    assert_eq!(store.read_var(&v1.id).unwrap().data, vec![0x99, 0x99, 0x99]);
}

#[test]
fn backup_rejects_path_traversal_in_manifest() {
    let dir = TempDir::new("backup_traversal");
    let backup_dir = dir.path.join("backup");
    fs::create_dir_all(&backup_dir).unwrap();

    let bad_manifest = format!(
        "# scewin-linux efivarfs backup manifest v1\ncreated_unix_secs=1\ncount=1\nentry={}|../escape.efivar|0x00000007|4|{}\n",
        sample_id("Setup"),
        sha256_hex(b"00000000")
    );
    fs::write(backup_dir.join("manifest.txt"), bad_manifest).unwrap();

    let store = MemoryEfivarStore::new();
    let err = BackupManager::restore_backup(&store, &backup_dir, false).unwrap_err();
    assert!(matches!(err, SceError::BackupError(_)));
}
