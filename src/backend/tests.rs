use crate::backend::{
    apply_import, export_to_script, get_setting, plan_import, set_setting,
    translate_to_scelnx_args, ByobConfig, ByobRequest,
};
use crate::efivarfs::{BackupManager, EfiVarStore, MemoryEfivarStore};
use crate::error::SceError;
use crate::hii::builder::{FormPackageBuilder, HiiPackageListBuilder, StringPackageBuilder};
use crate::hii::{parse_hii_package_list, HiiDatabase};
use crate::nvram_script::{
    parse_nvram_script, serialize_nvram_script, validate_script, QuestionValue,
};
use crate::types::{efi_attrs, EfiVariable, EfiVariableId, Guid};
use std::fs;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

fn setup_guid() -> Guid {
    Guid::from_str("ec87d643-eba4-4bb5-a1e5-3f3e36b20da9").unwrap()
}

fn cpu_guid() -> Guid {
    Guid::from_str("b08f97ff-e6e8-4193-a997-5e9e9b0adb32").unwrap()
}

fn missing_guid() -> Guid {
    Guid::from_str("11111111-2222-3333-4444-555555555555").unwrap()
}

fn unique_temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "scewin_linux_{}_{}_{}",
        prefix,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn build_sample_hii() -> HiiDatabase {
    let mut strs = StringPackageBuilder::new("en-US");
    let fs_title = strs.add_string("Advanced");
    let fs_help = strs.add_string("Advanced BIOS settings");
    let form_title = strs.add_string("CPU & Power");

    let q_cstates = strs.add_string("Enhanced C-states");
    let q_cstates_help = strs.add_string("Enable or disable C1E.");
    let opt_dis = strs.add_string("Disabled");
    let opt_en = strs.add_string("Enabled");

    let q_pl1 = strs.add_string("Power Limit 1");
    let q_pl1_help = strs.add_string("Package power limit in watts.");

    let q_fastboot = strs.add_string("Fast Boot");
    let q_fastboot_help = strs.add_string("Skip memory training on warm boot.");

    let q_tag = strs.add_string("Asset Tag");
    let q_tag_help = strs.add_string("System asset identifier.");

    let q_unknown_opt = strs.add_string("Vendor Mode");
    let q_oob = strs.add_string("Out Of Bounds Question");
    let q_missing_var = strs.add_string("Missing Var Question");

    let mut form = FormPackageBuilder::new();
    form.form_set(setup_guid(), fs_title, fs_help)
        .varstore(setup_guid(), 1, 0x40, "Setup")
        .varstore(cpu_guid(), 2, 0x20, "CpuSetup")
        .varstore(missing_guid(), 3, 0x20, "MissingVar")
        .form(0x1000, form_title)
        .one_of(q_cstates, q_cstates_help, 0x038F, 1, 0x0004, 1)
        .one_of_option(opt_dis, 0, 1, false)
        .one_of_option(opt_en, 1, 1, true)
        .end()
        .numeric(q_pl1, q_pl1_help, 0x0412, 2, 0x0008, 2, 15, 250, 5, true)
        .default_value(0, 65, 2)
        .end()
        .checkbox(q_fastboot, q_fastboot_help, 0x0415, 1, 0x000A, true, false)
        .string_question(q_tag, q_tag_help, 0x0420, 1, 0x0010, 0, 8, false)
        // OneOf whose current value in NVRAM (0x05) is not in the declared options
        .one_of(q_unknown_opt, 0, 0x0430, 1, 0x000C, 1)
        .one_of_option(opt_dis, 0, 1, true)
        .one_of_option(opt_en, 1, 1, false)
        .end()
        // Out-of-bounds offset in Setup (Setup len is 0x40)
        .checkbox(q_oob, 0, 0x0440, 1, 0x0080, false, false)
        // References MissingVar (not present in store)
        .checkbox(q_missing_var, 0, 0x0450, 3, 0x0000, false, false)
        .end()
        .end();

    let mut list = HiiPackageListBuilder::new(setup_guid());
    list.add_string_package(&strs).add_form_package(&form);
    parse_hii_package_list(&list.build(), "en-US").unwrap()
}

fn build_sample_store() -> (MemoryEfivarStore, EfiVariableId, EfiVariableId) {
    let setup_id = EfiVariableId::new("Setup", setup_guid());
    let cpu_id = EfiVariableId::new("CpuSetup", cpu_guid());
    let attrs = efi_attrs::NON_VOLATILE | efi_attrs::BOOTSERVICE_ACCESS | efi_attrs::RUNTIME_ACCESS;

    let mut setup_data = vec![0u8; 0x40];
    setup_data[0x04] = 0x01; // Enhanced C-states = Enabled
    setup_data[0x0A] = 0x01; // Fast Boot = Enabled
    setup_data[0x0C] = 0x05; // Vendor Mode = 0x05 (unknown option)
                             // Asset Tag at 0x10 (16 bytes UTF-16LE): "LAB1\0"
    let tag_utf16: Vec<u8> = "LAB1"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    setup_data[0x10..0x10 + tag_utf16.len()].copy_from_slice(&tag_utf16);

    let mut cpu_data = vec![0u8; 0x20];
    cpu_data[0x08..0x0A].copy_from_slice(&65u16.to_le_bytes()); // Power Limit 1 = 65W

    let store = MemoryEfivarStore::from_vars([
        EfiVariable {
            id: setup_id.clone(),
            attributes: attrs,
            data: setup_data,
        },
        EfiVariable {
            id: cpu_id.clone(),
            attributes: attrs,
            data: cpu_data,
        },
    ]);

    (store, setup_id, cpu_id)
}

#[test]
fn end_to_end_export_modify_plan_dry_run_apply_backup_and_restore() {
    let hii = build_sample_hii();
    let (store, setup_id, cpu_id) = build_sample_store();
    let original_setup = store.read_var(&setup_id).unwrap();
    let original_cpu = store.read_var(&cpu_id).unwrap();

    // 1. Export from mock store + HII
    let exported = export_to_script(&store, &hii, None).unwrap();
    validate_script(&exported).unwrap();

    // 5 valid in-bounds questions (OOB and MissingVar skipped gracefully)
    assert_eq!(exported.questions.len(), 5);

    // Unknown option value 0x05 was synthesized and marked selected so validation passes
    let vendor_q = exported
        .questions
        .iter()
        .find(|q| q.setup_question == "Vendor Mode")
        .unwrap();
    let sel = vendor_q.selected_option().unwrap();
    assert_eq!(sel.value, 0x05);
    assert!(sel.label.contains("Unknown"));

    // UTF-16LE string decoded properly
    let tag_q = exported
        .questions
        .iter()
        .find(|q| q.setup_question == "Asset Tag")
        .unwrap();
    assert_eq!(tag_q.value, QuestionValue::Text("LAB1".to_string()));

    // 2. Serialize to nvram.txt, edit settings, and re-parse
    let mut edited = parse_nvram_script(&serialize_nvram_script(&exported)).unwrap();
    edited
        .questions
        .iter_mut()
        .find(|q| q.setup_question == "Enhanced C-states")
        .unwrap()
        .set_value_from_str("Disabled")
        .unwrap();
    edited
        .questions
        .iter_mut()
        .find(|q| q.setup_question == "Power Limit 1")
        .unwrap()
        .set_value_from_str("125")
        .unwrap();
    edited
        .questions
        .iter_mut()
        .find(|q| q.setup_question == "Fast Boot")
        .unwrap()
        .set_value_from_str("0x00")
        .unwrap();

    // 3. Plan import: Asset Tag (UTF-16LE "LAB1") is unchanged and MUST produce zero diff,
    // so only our 3 edited settings should appear in the plan.
    let plan = plan_import(&store, &edited, None, Some(&hii)).unwrap();
    assert_eq!(plan.changes.len(), 3);
    assert_eq!(plan.patches_by_var.len(), 2);

    // 4. Dry-run must NOT mutate store and must NOT create backup
    let backup_dir = unique_temp_dir("e2e_backup");
    let dry_report = apply_import(&store, &plan, Some(&backup_dir), true).unwrap();
    assert!(dry_report.dry_run);
    assert_eq!(dry_report.applied_changes.len(), 3);
    assert!(dry_report.backup_dir.is_none());
    assert_eq!(store.read_var(&setup_id).unwrap(), original_setup);
    assert_eq!(store.read_var(&cpu_id).unwrap(), original_cpu);

    // 5. Real apply with backup
    let report = apply_import(&store, &plan, Some(&backup_dir), false).unwrap();
    assert!(!report.dry_run);
    assert_eq!(report.applied_changes.len(), 3);
    assert_eq!(report.backup_dir.as_deref(), Some(backup_dir.as_path()));
    assert_eq!(report.touched_vars.len(), 2);

    // Verify mutated bytes in store
    let mutated_setup = store.read_var(&setup_id).unwrap();
    let mutated_cpu = store.read_var(&cpu_id).unwrap();
    assert_eq!(mutated_setup.data[0x04], 0x00); // Enhanced C-states = Disabled
    assert_eq!(mutated_setup.data[0x0A], 0x00); // Fast Boot = Disabled
    assert_eq!(mutated_cpu.read_uint_le(0x08, 2).unwrap(), 125); // Power Limit 1 = 125W

    // 6. Restore backup and verify original bytes are completely restored
    let restored = BackupManager::restore_backup(&store, &backup_dir, false).unwrap();
    assert_eq!(restored.len(), 2);
    assert_eq!(store.read_var(&setup_id).unwrap(), original_setup);
    assert_eq!(store.read_var(&cpu_id).unwrap(), original_cpu);

    let _ = fs::remove_dir_all(&backup_dir);
}

#[test]
fn export_with_var_filter_missing_returns_variable_not_found() {
    let hii = build_sample_hii();
    let (store, _, _) = build_sample_store();
    let missing_id = EfiVariableId::new("MissingVar", missing_guid());

    let err = export_to_script(&store, &hii, Some(&missing_id)).unwrap_err();
    assert!(matches!(err, SceError::VariableNotFound(_)));
}

#[test]
fn plan_import_errors_when_varstore_unresolved() {
    let (store, _, _) = build_sample_store();
    let raw = "\
Setup Question = Mystery Option
Offset = 04
Width = 01
Options = *[00]Disabled
           [01]Enabled
";
    let script = parse_nvram_script(raw).unwrap();
    let err = plan_import(&store, &script, None, None).unwrap_err();
    assert!(matches!(err, SceError::CliError(_)));
    assert!(err.to_string().contains("--var"));
}

#[test]
fn get_and_set_setting_via_hii_and_script() {
    let hii = build_sample_hii();
    let (store, setup_id, cpu_id) = build_sample_store();

    // get_setting via HII
    let lookup = get_setting(&store, "Enhanced C-states", Some(&hii), None, None).unwrap();
    assert_eq!(lookup.varstore, setup_id);
    assert_eq!(lookup.offset, 0x04);
    assert_eq!(lookup.raw_bytes, vec![0x01]);
    assert_eq!(lookup.display_value, "[01]Enabled");

    // set_setting via HII (dry-run first)
    let dry = set_setting(
        &store,
        "Power Limit 1",
        "100",
        Some(&hii),
        None,
        None,
        None,
        true,
    )
    .unwrap();
    assert!(dry.dry_run);
    assert_eq!(dry.applied_changes.len(), 1);
    assert_eq!(
        store
            .read_var(&cpu_id)
            .unwrap()
            .read_uint_le(0x08, 2)
            .unwrap(),
        65
    );

    // Out-of-range numeric value rejected by HII bounds (max is 250)
    let range_err = set_setting(
        &store,
        "Power Limit 1",
        "999",
        Some(&hii),
        None,
        None,
        None,
        false,
    )
    .unwrap_err();
    assert!(matches!(range_err, SceError::InvalidValue(_)));

    // Real set_setting via HII with backup
    let backup_dir = unique_temp_dir("set_setting_backup");
    let applied = set_setting(
        &store,
        "Power Limit 1",
        "100",
        Some(&hii),
        None,
        None,
        Some(&backup_dir),
        false,
    )
    .unwrap();
    assert!(!applied.dry_run);
    assert_eq!(applied.applied_changes.len(), 1);
    assert_eq!(
        store
            .read_var(&cpu_id)
            .unwrap()
            .read_uint_le(0x08, 2)
            .unwrap(),
        100
    );

    // get_setting and set_setting via nvram.txt script (including Map String lookup)
    let script_text = format!(
        "// VarStore: {} ({})\n\n\
         Setup Question = Enhanced C-states\n\
         Map String     = C1E_ENABLE\n\
         Offset         = 04\n\
         Width          = 01\n\
         Options        = [00]Disabled\n\
                         *[01]Enabled\n",
        setup_id.name, setup_id.guid
    );
    let script = parse_nvram_script(&script_text).unwrap();

    let via_map = get_setting(&store, "C1E_ENABLE", None, Some(&script), None).unwrap();
    assert_eq!(via_map.display_value, "[01]Enabled");

    // Non-dry-run set_setting without a backup directory MUST be rejected
    let no_backup_err = set_setting(
        &store,
        "C1E_ENABLE",
        "Disabled",
        None,
        Some(&script),
        None,
        None,
        false,
    )
    .unwrap_err();
    assert!(matches!(no_backup_err, SceError::BackupError(_)));
    assert_eq!(store.read_var(&setup_id).unwrap().data[0x04], 0x01);

    let backup_dir2 = unique_temp_dir("set_setting_script_backup");
    let set_via_script = set_setting(
        &store,
        "C1E_ENABLE",
        "Disabled",
        None,
        Some(&script),
        None,
        Some(&backup_dir2),
        false,
    )
    .unwrap();
    assert_eq!(set_via_script.applied_changes.len(), 1);
    assert_eq!(store.read_var(&setup_id).unwrap().data[0x04], 0x00);

    let _ = fs::remove_dir_all(&backup_dir);
    let _ = fs::remove_dir_all(&backup_dir2);
}

#[test]
fn byob_flag_translation_validation_and_dry_run() {
    // 1. Flag translation
    let export_args = translate_to_scelnx_args(&ByobRequest::Export {
        script_path: PathBuf::from("nvram.txt"),
        hii_path: Some(PathBuf::from("hiidump.bin")),
        lang: Some("en-US".to_string()),
    });
    assert_eq!(
        export_args,
        vec![
            "/o",
            "/s",
            "nvram.txt",
            "/h",
            "hiidump.bin",
            "/lang",
            "en-US"
        ]
    );

    let import_args = translate_to_scelnx_args(&ByobRequest::Import {
        script_path: PathBuf::from("nvram.txt"),
        lang: Some("x-AMI".to_string()),
        non_interactive: true,
    });
    assert_eq!(
        import_args,
        vec!["/i", "/s", "nvram.txt", "/lang", "x-AMI", "/n"]
    );

    let mod_args = translate_to_scelnx_args(&ByobRequest::ModifySingle {
        question: "Enhanced C-states".to_string(),
        value: "0x0".to_string(),
        lang: None,
    });
    assert_eq!(
        mod_args,
        vec!["/i", "/ms", "Enhanced C-states", "/qv", "0x0"]
    );

    // 2. Missing binary validation error
    let missing_path = PathBuf::from("/nonexistent/path/to/SCELNX_64");
    let cfg = ByobConfig::resolve(Some(missing_path.clone())).unwrap();
    assert!(matches!(cfg.validate_binary(), Err(SceError::ByobError(_))));

    // Real execution with missing binary returns ByobError
    let req = ByobRequest::Export {
        script_path: PathBuf::from("nvram.txt"),
        hii_path: None,
        lang: None,
    };
    assert!(matches!(
        cfg.execute(&req, false),
        Err(SceError::ByobError(_))
    ));

    // 3. Dry-run succeeds without spawning or mutating anything
    let dry = cfg.execute(&req, true).unwrap();
    assert!(dry.dry_run);
    assert_eq!(dry.binary, missing_path);
    assert_eq!(dry.args, vec!["/o", "/s", "nvram.txt"]);
    assert_eq!(dry.exit_code, None);

    // 4. Non-executable file fails validation on Unix
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = unique_temp_dir("byob_nonexec");
        let fake_bin = dir.join("SCELNX_64");
        fs::write(&fake_bin, b"not executable").unwrap();
        fs::set_permissions(&fake_bin, fs::Permissions::from_mode(0o644)).unwrap();

        let non_exec_cfg = ByobConfig {
            scelnx_bin: fake_bin.clone(),
        };
        let err = non_exec_cfg.validate_binary().unwrap_err();
        assert!(matches!(err, SceError::ByobError(_)));
        assert!(err.to_string().contains("not executable"));

        let _ = fs::remove_dir_all(&dir);
    }
}
