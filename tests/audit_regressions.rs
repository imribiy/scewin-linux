//! Comprehensive regression tests covering every security, safety, and correctness
//! finding from the external audit.

use scewin_linux::backend::{apply_import, export_to_script, plan_import};
use scewin_linux::efivarfs::{
    apply_patches_to_var, BackupManager, EfiVarStore, MemoryEfivarStore, SysEfivarfsStore, VarPatch,
};
use scewin_linux::error::{Result, SceError};
use scewin_linux::hii::builder::{FormPackageBuilder, HiiPackageListBuilder, StringPackageBuilder};
use scewin_linux::hii::strings::{parse_string_package, SIBT_STRING_SCSU};
use scewin_linux::hii::{find_hiidb_var, parse_hii_package_list, HIIDB_GUID_STR};
use scewin_linux::nvram_script::{
    parse_nvram_script, serialize_nvram_script, NvramScript, QuestionValue, ScriptOption,
    ScriptQuestion, StringEncoding,
};
use scewin_linux::tui::{render_frame, ButtonId, InputEvent, TuiApp, TuiConfig};
use scewin_linux::types::{efi_attrs, EfiVariable, EfiVariableId, Guid, WritePolicy};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "scewin_audit_reg_{}_{}_{}",
            label,
            std::process::id(),
            seq
        ));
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

fn setup_guid() -> Guid {
    Guid::from_str("ec87d643-eba4-4bb5-a1e5-3f3e36b20da9").unwrap()
}

fn cpu_guid() -> Guid {
    Guid::from_str("b08f97ff-e6e8-4193-a997-5e9e9b0adb32").unwrap()
}

fn build_hii_bytes(guid: Guid) -> Vec<u8> {
    let mut strs = StringPackageBuilder::new("en-US");
    let fs_title = strs.add_string("Advanced");
    let form_title = strs.add_string("Power");
    let q1_prompt = strs.add_string("Enhanced C-states");
    let q1_help = strs.add_string("Line 1\nLine 2\r\nWith // comment");
    let opt_dis = strs.add_string("Disabled // off");
    let opt_en = strs.add_string("Enabled");
    let q2_prompt = strs.add_string("Power Limit");
    let q3_prompt = strs.add_string("Asset Tag");

    let mut form = FormPackageBuilder::new();
    form.form_set(guid, fs_title, 0)
        .varstore(guid, 1, 0x40, "Setup")
        .form(0x1000, form_title)
        .one_of(q1_prompt, q1_help, 0x0001, 1, 0x0004, 1)
        .one_of_option(opt_dis, 0, 1, false)
        .one_of_option(opt_en, 1, 1, true)
        .end()
        .numeric(q2_prompt, 0, 0x0002, 1, 0x0008, 1, 10, 20, 2, false)
        .string_question(q3_prompt, 0, 0x0003, 1, 0x0010, 0, 8, false)
        .end()
        .end();

    let mut list = HiiPackageListBuilder::new(guid);
    list.add_string_package(&strs).add_form_package(&form);
    list.build()
}

#[test]
fn tui_dry_run_and_readonly_block_writes_and_cancel_is_default() {
    let dir = TempDir::new("tui_policy");
    let efivars = dir.path.join("efivars");
    fs::create_dir_all(&efivars).unwrap();

    let guid = setup_guid();
    let var_id = EfiVariableId::new("Setup", guid);
    let mut data = vec![0u8; 0x40];
    data[0x04] = 0x01;
    data[0x08] = 14;
    let store = SysEfivarfsStore::new(&efivars);
    store
        .write_var(&EfiVariable {
            id: var_id.clone(),
            attributes: efi_attrs::NON_VOLATILE
                | efi_attrs::BOOTSERVICE_ACCESS
                | efi_attrs::RUNTIME_ACCESS,
            data: data.clone(),
        })
        .unwrap();

    let hii_path = dir.path.join("hiidump.bin");
    fs::write(&hii_path, build_hii_bytes(guid)).unwrap();
    let script_path = dir.path.join("nvram.txt");

    // Export script and modify C-states to Disabled
    let hii = parse_hii_package_list(&build_hii_bytes(guid), "en-US").unwrap();
    let exported = export_to_script(&store, &hii, None).unwrap();
    let edited = serialize_nvram_script(&exported)
        .replace("[00]Disabled", "*[00]Disabled")
        .replace("*[01]Enabled", " [01]Enabled");
    fs::write(&script_path, edited).unwrap();

    // 1. DryRun and ReadOnly must NEVER mutate efivarfs or enter confirm state
    for policy in [WritePolicy::DryRun, WritePolicy::ReadOnly] {
        let mut app = TuiApp::new(TuiConfig {
            efivars_dir: efivars.clone(),
            hii_path: hii_path.to_string_lossy().into_owned(),
            script_path: script_path.to_string_lossy().into_owned(),
            var_override: String::new(),
            backup_dir: dir.path.join("bak").to_string_lossy().into_owned(),
            lang: "en-US".to_string(),
            write_policy: policy,
        });
        app.activate_button(ButtonId::Import);
        assert!(app.pending_import.is_none());
        app.activate_button(ButtonId::ConfirmImport);
        assert_eq!(store.read_var(&var_id).unwrap().data, data);
    }

    // 2. Apply policy defaults confirmation to CancelImport; pressing Enter cancels
    let mut app = TuiApp::new(TuiConfig {
        efivars_dir: efivars.clone(),
        hii_path: hii_path.to_string_lossy().into_owned(),
        script_path: script_path.to_string_lossy().into_owned(),
        var_override: String::new(),
        backup_dir: dir.path.join("bak").to_string_lossy().into_owned(),
        lang: "en-US".to_string(),
        write_policy: WritePolicy::Apply,
    });
    let (_frame, hit_map) = render_frame(&app, 80, 24);
    app.set_hit_map(hit_map);
    app.handle_event(InputEvent::Char('i'));
    assert!(app.pending_import.is_some());
    assert_eq!(app.selected, ButtonId::CancelImport);
    app.handle_event(InputEvent::Enter);
    assert!(app.pending_import.is_none());
    assert_eq!(store.read_var(&var_id).unwrap().data, data);
}

#[test]
fn path_traversal_and_symlink_writes_are_blocked() {
    let dir = TempDir::new("path_confinement");
    let efivars = dir.path.join("efivars");
    let backup = dir.path.join("backup");
    fs::create_dir_all(&efivars).unwrap();

    // 1. EfiVariableId rejects traversal, separators, absolute paths, and NUL
    let guid_str = "ec87d643-eba4-4bb5-a1e5-3f3e36b20da9";
    for bad in [
        format!("../outside-{}", guid_str),
        format!("/tmp/outside-{}", guid_str),
        format!("sub/dir-{}", guid_str),
        format!("sub\\dir-{}", guid_str),
        format!("..-{}", guid_str),
        format!(".-{}", guid_str),
        format!("bad\0name-{}", guid_str),
    ] {
        assert!(
            EfiVariableId::from_str(&bad).is_err(),
            "expected '{}' to be rejected",
            bad
        );
    }

    // 2. Symlink inside mock efivarfs is never followed on read or write
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let victim = dir.path.join("victim.bin");
        fs::write(&victim, b"ORIGINAL").unwrap();
        let var_id = EfiVariableId::new("SymlinkVar", setup_guid());
        let link_path = efivars.join(var_id.filename());
        symlink(&victim, &link_path).unwrap();

        let store = SysEfivarfsStore::new(&efivars);
        assert!(!store.var_exists(&var_id));
        assert!(store.read_var(&var_id).is_err());
        assert!(store
            .write_var(&EfiVariable {
                id: var_id,
                attributes: 7,
                data: vec![0xAA; 8],
            })
            .is_err());
        assert_eq!(fs::read(&victim).unwrap(), b"ORIGINAL");
    }

    // 3. Manifest with mismatched filename or missing target variable is rejected
    fs::create_dir_all(&backup).unwrap();
    let var_id = EfiVariableId::new("Setup", setup_guid());
    let dummy_raw = vec![7u8, 0, 0, 0, 0x11, 0x22];
    fs::write(backup.join("x.efivar"), &dummy_raw).unwrap();
    let bad_manifest = format!(
        "# scewin-linux efivarfs backup manifest v1\n\
         created_unix_secs=1\n\
         count=1\n\
         entry={}|x.efivar|0x00000007|2|0000000000000000000000000000000000000000000000000000000000000000\n",
        var_id
    );
    fs::write(backup.join("manifest.txt"), bad_manifest).unwrap();
    let store = SysEfivarfsStore::new(&efivars);
    assert!(matches!(
        BackupManager::restore_backup(&store, &backup, false),
        Err(SceError::BackupError(_))
    ));

    // 4. BackupManager refuses to reuse a non-empty backup directory
    let var = EfiVariable {
        id: var_id.clone(),
        attributes: 7,
        data: vec![1, 2, 3, 4],
    };
    store.write_var(&var).unwrap();
    let fresh_bak = dir.path.join("fresh_bak");
    BackupManager::create_backup(&store, std::slice::from_ref(&var_id), &fresh_bak).unwrap();
    assert!(matches!(
        BackupManager::create_backup(&store, std::slice::from_ref(&var_id), &fresh_bak),
        Err(SceError::BackupError(_))
    ));

    // 5. Restore refuses to create a missing variable
    let empty_store = MemoryEfivarStore::new();
    assert!(matches!(
        BackupManager::restore_backup(&empty_store, &fresh_bak, false),
        Err(SceError::VariableNotFound(_))
    ));
}

#[test]
fn byob_rejects_unsupported_options_apply_and_signal_exit() {
    let dir = TempDir::new("byob_audit");
    let dummy_bin = dir.path.join("dummy_scelnx");
    fs::write(&dummy_bin, "#!/bin/sh\nkill -TERM $$\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dummy_bin, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let bin = env!("CARGO_BIN_EXE_scewin-linux");
    let dummy_str = dummy_bin.to_str().unwrap();
    let script_path = dir.path.join("nvram.txt");
    fs::write(&script_path, "").unwrap();

    // 1. BYOB with --efivars-dir is rejected
    let out = Command::new(bin)
        .args([
            "/i",
            "/s",
            script_path.to_str().unwrap(),
            "--backend",
            "byob-scelnx",
            "--scelnx-bin",
            dummy_str,
            "--efivars-dir",
            dir.path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());

    // 2. BYOB with --apply is disabled and rejected
    let out = Command::new(bin)
        .args([
            "/i",
            "/s",
            script_path.to_str().unwrap(),
            "--backend",
            "byob-scelnx",
            "--scelnx-bin",
            dummy_str,
            "--apply",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());

    // 3. BYOB export killed by SIGTERM returns non-zero exit status (NOT 0)
    let out = Command::new(bin)
        .args([
            "/o",
            "/s",
            script_path.to_str().unwrap(),
            "--backend",
            "byob-scelnx",
            "--scelnx-bin",
            dummy_str,
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("signal"), "stderr was: {}", stderr);
}

#[test]
fn utf16le_multiline_and_raw_bytes_round_trip_cleanly() {
    let guid = setup_guid();
    let hii_bytes = build_hii_bytes(guid);
    let hii = parse_hii_package_list(&hii_bytes, "en-US").unwrap();

    let mut data = vec![0u8; 0x40];
    data[0x04] = 0x01;
    data[0x08] = 14;
    let utf16: Vec<u8> = "LAB1"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    data[0x10..0x10 + utf16.len()].copy_from_slice(&utf16);

    let var_id = EfiVariableId::new("Setup", guid);
    let store = MemoryEfivarStore::from_vars([EfiVariable {
        id: var_id,
        attributes: 7,
        data,
    }]);

    // Export -> serialize -> reparse -> plan_import MUST produce 0 changes!
    let exported = export_to_script(&store, &hii, None).unwrap();
    let serialized = serialize_nvram_script(&exported);
    let reparsed = parse_nvram_script(&serialized).unwrap();
    assert_eq!(exported, reparsed);
    let plan = plan_import(&store, &reparsed, None, Some(&hii)).unwrap();
    assert!(
        plan.changes.is_empty(),
        "unchanged round-trip must produce zero diff, got: {:?}",
        plan.changes
    );

    // RawBytes [0x00, 0x11] at width 2 round-trips as RawBytes, not Numeric
    let raw_script = NvramScript {
        header_comments: vec![],
        hii_crc32: None,
        default_varstore: None,
        questions: vec![ScriptQuestion {
            setup_question: "Raw2".to_string(),
            help_string: None,
            map_string: None,
            token: None,
            offset: 0,
            width: 2,
            varstore: None,
            bios_default: None,
            text_encoding: None,
            value: QuestionValue::RawBytes(vec![0x00, 0x11]),
        }],
    };
    let s = serialize_nvram_script(&raw_script);
    let r = parse_nvram_script(&s).unwrap();
    assert_eq!(
        r.questions[0].value,
        QuestionValue::RawBytes(vec![0x00, 0x11])
    );
    assert_eq!(r.questions[0].to_le_bytes().unwrap(), vec![0x00, 0x11]);
}

#[test]
fn targeting_conflicts_hii_schema_crc_overlap_and_stale_plan_are_rejected() {
    let guid = setup_guid();
    let hii_bytes = build_hii_bytes(guid);
    let hii = parse_hii_package_list(&hii_bytes, "en-US").unwrap();

    let setup_id = EfiVariableId::new("Setup", guid);
    let cpu_id = EfiVariableId::new("CpuSetup", cpu_guid());
    let mut setup_data = vec![0u8; 0x40];
    setup_data[0x04] = 0x01;
    setup_data[0x08] = 14;
    let store = MemoryEfivarStore::from_vars([
        EfiVariable {
            id: setup_id.clone(),
            attributes: 7,
            data: setup_data,
        },
        EfiVariable {
            id: cpu_id.clone(),
            attributes: 7,
            data: vec![0u8; 0x20],
        },
    ]);

    // 1. Conflicting --var is rejected (never silently redirects CpuSetup to Setup)
    let two_var_script = parse_nvram_script(&format!(
        "Setup Question = Q1\nVarStore = {}\nOffset = 04\nWidth = 01\nValue = <00>\n\n\
         Setup Question = Q2\nVarStore = {}\nOffset = 04\nWidth = 01\nValue = <01>\n",
        setup_id, cpu_id
    ))
    .unwrap();
    assert!(plan_import(&store, &two_var_script, Some(&setup_id), None).is_err());

    // 2. Numeric out-of-range (255 vs 10..=20) and misaligned step (11 vs step 2) rejected
    let oob_num = parse_nvram_script(&format!(
        "Setup Question = Power Limit\nVarStore = {}\nToken = 2\nOffset = 08\nWidth = 01\nValue = <FF>\n",
        setup_id
    ))
    .unwrap();
    assert!(plan_import(&store, &oob_num, None, Some(&hii)).is_err());

    let bad_step = parse_nvram_script(&format!(
        "Setup Question = Power Limit\nVarStore = {}\nToken = 2\nOffset = 08\nWidth = 01\nValue = <0B>\n",
        setup_id
    ))
    .unwrap();
    assert!(plan_import(&store, &bad_step, None, Some(&hii)).is_err());

    // 3. HIICrc32 mismatch rejected
    let bad_crc = parse_nvram_script(&format!(
        "HIICrc32 = DEADBEEF\n\n\
         Setup Question = Power Limit\nVarStore = {}\nToken = 2\nOffset = 08\nWidth = 01\nValue = <10>\n",
        setup_id
    ))
    .unwrap();
    assert!(plan_import(&store, &bad_crc, None, Some(&hii)).is_err());

    // 4. Overlapping patches rejected
    let mut var = store.read_var(&setup_id).unwrap();
    let overlap_err = apply_patches_to_var(
        &mut var,
        &[
            VarPatch {
                var_id: setup_id.clone(),
                offset: 0,
                new_bytes: vec![1, 2],
                label: "A".to_string(),
            },
            VarPatch {
                var_id: setup_id.clone(),
                offset: 1,
                new_bytes: vec![3, 4],
                label: "B".to_string(),
            },
        ],
    );
    assert!(overlap_err.is_err());

    // 5. Stale plan rejected if variable changes between plan_import and apply_import
    let valid_num = parse_nvram_script(&format!(
        "Setup Question = Power Limit\nVarStore = {}\nToken = 2\nOffset = 08\nWidth = 01\nValue = <10>\n",
        setup_id
    ))
    .unwrap();
    let plan = plan_import(&store, &valid_num, None, Some(&hii)).unwrap();
    let mut modified = store.read_var(&setup_id).unwrap();
    modified.data[0x00] = 0x99;
    store.write_var(&modified).unwrap();

    let dir = TempDir::new("stale_plan");
    assert!(apply_import(&store, &plan, Some(&dir.path.join("bak")), false).is_err());

    // 6. Tampered Offset with --hii supplied MUST NOT silently bypass HII schema validation
    let tampered_offset = parse_nvram_script(&format!(
        "Setup Question = Power Limit\nVarStore = {}\nToken = 2\nOffset = 0A\nWidth = 01\nValue = <FF>\n",
        setup_id
    ))
    .unwrap();
    let err = plan_import(&store, &tampered_offset, None, Some(&hii)).unwrap_err();
    assert!(
        matches!(err, SceError::ScriptValidation { ref message, .. } if message.contains("Layout mismatch")),
        "expected Layout mismatch ScriptValidation error, got {:?}",
        err
    );

    // 7. Unknown question with --hii supplied MUST be rejected
    let unknown_q = parse_nvram_script(&format!(
        "Setup Question = Bogus Unlisted Setting\nVarStore = {}\nOffset = 0A\nWidth = 01\nValue = <01>\n",
        setup_id
    ))
    .unwrap();
    assert!(matches!(
        plan_import(&store, &unknown_q, None, Some(&hii)),
        Err(SceError::ScriptValidation { .. })
    ));

    // 8. write_regular_file_no_follow refuses to overwrite a symlink target
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let victim = dir.path.join("victim.txt");
        fs::write(&victim, "KEEP").unwrap();
        let link = dir.path.join("nvram_link.txt");
        symlink(&victim, &link).unwrap();
        assert!(scewin_linux::efivarfs::write_regular_file_no_follow(&link, b"OVERWRITE").is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "KEEP");
    }
}

struct FailOnNthWriteStore {
    inner: MemoryEfivarStore,
    fail_on_write_num: usize,
    write_count: AtomicUsize,
}

impl EfiVarStore for FailOnNthWriteStore {
    fn list_vars(&self) -> Result<Vec<EfiVariableId>> {
        self.inner.list_vars()
    }
    fn var_exists(&self, id: &EfiVariableId) -> bool {
        self.inner.var_exists(id)
    }
    fn read_var(&self, id: &EfiVariableId) -> Result<EfiVariable> {
        self.inner.read_var(id)
    }
    fn write_var(&self, var: &EfiVariable) -> Result<()> {
        let n = self.write_count.fetch_add(1, Ordering::SeqCst) + 1;
        if n == self.fail_on_write_num {
            return Err(SceError::BackupError("Simulated write failure".to_string()));
        }
        self.inner.write_var(var)
    }
}

#[test]
fn multi_var_partial_failure_rolls_back_first_variable() {
    let dir = TempDir::new("rollback");
    let v1_id = EfiVariableId::new("VarA", setup_guid());
    let v2_id = EfiVariableId::new("VarB", cpu_guid());
    let v1_orig = EfiVariable {
        id: v1_id.clone(),
        attributes: 7,
        data: vec![0x11, 0x22, 0x33, 0x44],
    };
    let v2_orig = EfiVariable {
        id: v2_id.clone(),
        attributes: 7,
        data: vec![0x55, 0x66, 0x77, 0x88],
    };

    let store = FailOnNthWriteStore {
        inner: MemoryEfivarStore::from_vars([v1_orig.clone(), v2_orig.clone()]),
        fail_on_write_num: 2,
        write_count: AtomicUsize::new(0),
    };

    let script = parse_nvram_script(&format!(
        "Setup Question = Q1\nVarStore = {}\nOffset = 00\nWidth = 01\nValue = <AA>\n\n\
         Setup Question = Q2\nVarStore = {}\nOffset = 00\nWidth = 01\nValue = <BB>\n",
        v1_id, v2_id
    ))
    .unwrap();
    let plan = plan_import(&store, &script, None, None).unwrap();
    let err = apply_import(&store, &plan, Some(&dir.path.join("bak")), false).unwrap_err();
    match err {
        SceError::PartialWrite {
            applied,
            rolled_back,
            rollback_errors,
            ..
        } => {
            assert_eq!(applied.len(), 1);
            assert_eq!(rolled_back.len(), 1);
            assert!(rollback_errors.is_empty());
        }
        other => panic!("Expected PartialWrite error, got {:?}", other),
    }

    // Both variables must match their original pre-import state!
    assert_eq!(store.read_var(&v1_id).unwrap(), v1_orig);
    assert_eq!(store.read_var(&v2_id).unwrap(), v2_orig);
}

#[test]
fn parser_robustness_unicode_guid_width_overflow_scsu_unclosed_scope_and_hiidb() {
    // 1. Malformed Unicode GUID must return Err, never panic
    let bad_unicode_guid = "ec87d643-eba4-4bb5-éé-3f3e36b20da9";
    assert!(Guid::from_str(bad_unicode_guid).is_err());

    // 2. Huge width in serializer must not overflow or panic
    let huge_width_script = NvramScript {
        header_comments: vec![],
        hii_crc32: None,
        default_varstore: None,
        questions: vec![ScriptQuestion {
            setup_question: "Huge".to_string(),
            help_string: None,
            map_string: None,
            token: None,
            offset: 0,
            width: usize::MAX,
            varstore: None,
            bios_default: None,
            text_encoding: Some(StringEncoding::Utf8),
            value: QuestionValue::Options(vec![ScriptOption {
                value: 1,
                label: "On".to_string(),
                selected: true,
            }]),
        }],
    };
    let _ = serialize_nvram_script(&huge_width_script);

    // 3. SCSU string block decodes "AB" instead of dropping it
    let mut sp = StringPackageBuilder::new("en-US");
    sp.raw_block(&[SIBT_STRING_SCSU, b'A', b'B', 0x00]);
    let table = parse_string_package(&sp.build(), 0).unwrap();
    assert_eq!(table.strings.get(&1).map(String::as_str), Some("AB"));

    // 4. Unclosed IFR scope (missing EFI_IFR_END) returns Err
    let mut strs = StringPackageBuilder::new("en-US");
    let t = strs.add_string("Unclosed");
    let mut form = FormPackageBuilder::new();
    form.form_set(setup_guid(), t, 0); // intentionally omit .end()
    let mut list = HiiPackageListBuilder::new(setup_guid());
    list.add_string_package(&strs).add_form_package(&form);
    assert!(parse_hii_package_list(&list.build(), "en-US").is_err());

    // 5. find_hiidb_var rejects wrong GUID even if name is "HiiDB"
    let wrong_guid = Guid::from_str("11111111-2222-3333-4444-555555555555").unwrap();
    assert_ne!(wrong_guid.to_canonical_string(), HIIDB_GUID_STR);
    let store = MemoryEfivarStore::from_vars([EfiVariable {
        id: EfiVariableId::new("HiiDB", wrong_guid),
        attributes: 7,
        data: vec![0x10, 0, 0, 0, 0x00, 0x10, 0, 0],
    }]);
    assert!(find_hiidb_var(&store).is_err());

    // 6. Non-UTF-8 CLI arg exits with code 1 instead of panicking
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let bad_arg = OsStr::from_bytes(&[0xFF, 0xFE]);
        let out = Command::new(env!("CARGO_BIN_EXE_scewin-linux"))
            .arg(bad_arg)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
    }
}
