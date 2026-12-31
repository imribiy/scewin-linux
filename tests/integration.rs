use scewin_linux::efivarfs::{BackupManager, EfiVarStore, SysEfivarfsStore};
use scewin_linux::hii::builder::{FormPackageBuilder, HiiPackageListBuilder, StringPackageBuilder};
use scewin_linux::types::{efi_attrs, EfiVariable, EfiVariableId, Guid};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempWorkspace {
    root: PathBuf,
    efivars_dir: PathBuf,
    hii_path: PathBuf,
    setup_var_id: EfiVariableId,
}

impl TempWorkspace {
    fn new(name: &str) -> Self {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "scewin-linux-it-{}-{}-{}",
            name,
            std::process::id(),
            seq
        ));
        let _ = fs::remove_dir_all(&root);
        let efivars_dir = root.join("efivars");
        fs::create_dir_all(&efivars_dir).expect("create mock efivars dir");

        let setup_guid = Guid::from_str("ec87d643-eba4-4bb5-a1e5-3f3e36b20da9").unwrap();
        let other_guid = Guid::from_str("8be4df61-93ca-11d2-aa0d-00e098032b8c").unwrap();
        let setup_var_id = EfiVariableId::new("Setup", setup_guid);

        // Initial Setup NVRAM bytes:
        // - offset 0x16 (1B): Enhanced C-states = 0x01 (Enabled)
        // - offset 0x24 (2B): Power Limit 1 = 0x0041 (65W)
        // - offset 0x30 (1B): Hidden Debug Mode = 0x00 (Disabled)
        let mut setup_data = vec![0u8; 0x80];
        setup_data[0x16] = 0x01;
        setup_data[0x24..0x26].copy_from_slice(&65u16.to_le_bytes());
        setup_data[0x30] = 0x00;

        let store = SysEfivarfsStore::new(&efivars_dir);
        let attrs =
            efi_attrs::NON_VOLATILE | efi_attrs::BOOTSERVICE_ACCESS | efi_attrs::RUNTIME_ACCESS;
        store
            .write_var(&EfiVariable {
                id: setup_var_id.clone(),
                attributes: attrs,
                data: setup_data,
            })
            .expect("seed Setup variable");
        store
            .write_var(&EfiVariable {
                id: EfiVariableId::new("BootOrder", other_guid),
                attributes: attrs,
                data: vec![0x01, 0x00, 0x02, 0x00],
            })
            .expect("seed BootOrder variable");

        // Build synthetic UEFI HII package list binary
        let mut strs = StringPackageBuilder::new("en-US");
        let fs_title = strs.add_string("Advanced");
        let fs_help = strs.add_string("Advanced CPU and Debug Settings");
        let form_title = strs.add_string("CPU Configuration");

        let q1_prompt = strs.add_string("Enhanced C-states");
        let q1_help = strs.add_string("Enable or disable C1E power state.");
        let opt_dis = strs.add_string("Disabled");
        let opt_en = strs.add_string("Enabled");

        let q2_prompt = strs.add_string("Power Limit 1");
        let q2_help = strs.add_string("Long duration package power limit in watts.");

        let q3_prompt = strs.add_string("Hidden Debug Mode");
        let q3_help = strs.add_string("Hidden firmware debug toggle.");

        let mut form = FormPackageBuilder::new();
        form.form_set(setup_guid, fs_title, fs_help)
            .varstore(setup_guid, 1, 0x80, "Setup")
            .form(0x1000, form_title)
            .one_of(q1_prompt, q1_help, 0x038F, 1, 0x0016, 1)
            .one_of_option(opt_dis, 0, 1, false)
            .one_of_option(opt_en, 1, 1, true)
            .end()
            .numeric(q2_prompt, q2_help, 0x0412, 1, 0x0024, 2, 15, 250, 1, true)
            .default_value(0, 65, 2)
            .end()
            // Wrap Hidden Debug Mode inside a SUPPRESS_IF scoped opcode (0x0A)
            .raw_opcode(0x0A, true, &[0x01])
            .checkbox(q3_prompt, q3_help, 0x0500, 1, 0x0030, false, false)
            .end()
            .end()
            .end();

        let mut pkg_list = HiiPackageListBuilder::new(setup_guid);
        pkg_list.add_string_package(&strs).add_form_package(&form);

        let hii_path = root.join("hiidump.bin");
        fs::write(&hii_path, pkg_list.build()).expect("write synthetic hiidump.bin");

        Self {
            root,
            efivars_dir,
            hii_path,
            setup_var_id,
        }
    }

    fn store(&self) -> SysEfivarfsStore {
        SysEfivarfsStore::new(&self.efivars_dir)
    }

    fn read_setup(&self) -> EfiVariable {
        self.store()
            .read_var(&self.setup_var_id)
            .expect("read Setup var")
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_scewin-linux"))
        .args(args)
        .output()
        .expect("spawn scewin-linux binary")
}

fn assert_ok(out: &Output) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "Expected exit 0, got {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        stdout,
        stderr
    );
    stdout
}

#[test]
fn end_to_end_cli_workflows() {
    let ws = TempWorkspace::new("e2e");
    let efivars = ws.efivars_dir.to_str().unwrap();
    let hii = ws.hii_path.to_str().unwrap();
    let original_setup = ws.read_setup();

    // (a) doctor & list-vars
    let doctor_out = assert_ok(&run_cli(&["doctor", "--efivars-dir", efivars]));
    assert!(doctor_out.contains("exists        : yes"));
    assert!(doctor_out.contains("readable      : yes"));
    assert!(doctor_out.contains("variables     : 2"));

    let list_out = assert_ok(&run_cli(&[
        "list-vars",
        "--efivars-dir",
        efivars,
        "--filter",
        "Setup",
    ]));
    assert!(list_out.contains("Setup-ec87d643-eba4-4bb5-a1e5-3f3e36b20da9"));
    assert!(!list_out.contains("BootOrder"));
    assert!(list_out.contains("Total: 1 variable(s)"));

    // (b) inspect-hii with --search
    let inspect_out = assert_ok(&run_cli(&["inspect-hii", hii, "--search", "C-states"]));
    assert!(inspect_out.contains("Enhanced C-states"));
    assert!(inspect_out.contains("showing 1"));
    assert!(!inspect_out.contains("Power Limit 1"));

    // (c) Classic SCEWIN export: /o /s nvram.txt /h <hii.bin> --efivars-dir <tmp>
    let nvram_path = ws.root.join("nvram.txt");
    let nvram_str = nvram_path.to_str().unwrap();
    let export_out = assert_ok(&run_cli(&[
        "/o",
        "/s",
        nvram_str,
        "/h",
        hii,
        "--efivars-dir",
        efivars,
    ]));
    assert!(export_out.contains("Exported 3 question(s)"));
    let exported_text = fs::read_to_string(&nvram_path).expect("read exported nvram.txt");
    assert!(exported_text.contains("Enhanced C-states"));
    assert!(exported_text.contains("Power Limit 1"));
    assert!(exported_text.contains("Hidden Debug Mode"));

    // (d) Edit exported nvram.txt -> diff -> dry-run /i -> --apply /i with backup
    let edited_text = exported_text
        .replace("<0041>", "<007D>") // Power Limit 1: 65 -> 125 (0x007D)
        .replace(
            "Options         = *[00]Disabled // Move \"*\" to the desired Option\n                  [01]Enabled",
            "Options         = [00]Disabled // Move \"*\" to the desired Option\n                  *[01]Enabled",
        );
    assert_ne!(edited_text, exported_text, "expected edits to nvram.txt");
    fs::write(&nvram_path, &edited_text).expect("write edited nvram.txt");

    let diff_out = assert_ok(&run_cli(&[
        "diff",
        "--script",
        nvram_str,
        "--hii",
        hii,
        "--efivars-dir",
        efivars,
    ]));
    assert!(diff_out.contains("Power Limit 1"));
    assert!(diff_out.contains("Hidden Debug Mode"));

    // Default /i is dry-run: bytes MUST remain untouched!
    let dry_import_out = assert_ok(&run_cli(&[
        "/i",
        "/s",
        nvram_str,
        "/h",
        hii,
        "--efivars-dir",
        efivars,
    ]));
    assert!(dry_import_out.contains("[DRY-RUN]"));
    assert_eq!(
        ws.read_setup().data,
        original_setup.data,
        "dry-run /i must not mutate efivarfs bytes"
    );

    // Apply with explicit backup dir
    let bak1 = ws.root.join("bak1");
    let bak1_str = bak1.to_str().unwrap();
    let apply_import_out = assert_ok(&run_cli(&[
        "/i",
        "/s",
        nvram_str,
        "/h",
        hii,
        "--efivars-dir",
        efivars,
        "--apply",
        "--backup-dir",
        bak1_str,
    ]));
    assert!(apply_import_out.contains("[APPLIED]"));
    assert!(apply_import_out.contains("Backup saved to:"));

    let after_import = ws.read_setup();
    assert_eq!(after_import.attributes, original_setup.attributes);
    assert_eq!(after_import.read_uint_le(0x24, 2).unwrap(), 0x007D);
    assert_eq!(after_import.read_uint_le(0x30, 1).unwrap(), 0x01);
    assert_eq!(after_import.read_uint_le(0x16, 1).unwrap(), 0x01);
    // Verify backup manifest exists and is valid
    let manifest = BackupManager::load_manifest(&bak1).expect("load bak1 manifest");
    assert_eq!(manifest.entries.len(), 1);
    assert_eq!(manifest.entries[0].var_id, ws.setup_var_id);

    // (e) Classic SCEWIN single-setting modify: /i /ms "Enhanced C-states" /qv 0x0 ...
    let bak2 = ws.root.join("bak2");
    let bak2_str = bak2.to_str().unwrap();
    let ms_out = assert_ok(&run_cli(&[
        "/i",
        "/ms",
        "Enhanced C-states",
        "/qv",
        "0x0",
        "/h",
        hii,
        "--efivars-dir",
        efivars,
        "--apply",
        "--backup-dir",
        bak2_str,
    ]));
    assert!(ms_out.contains("[APPLIED]"));
    assert!(ms_out.contains("Enhanced C-states"));
    assert_eq!(ws.read_setup().read_uint_le(0x16, 1).unwrap(), 0x00);
    assert!(BackupManager::load_manifest(&bak2).is_ok());

    // (f) Native `get` and `set` subcommands
    let get_out = assert_ok(&run_cli(&[
        "get",
        "--question",
        "Enhanced C-states",
        "--hii",
        hii,
        "--efivars-dir",
        efivars,
    ]));
    assert!(get_out.contains("Enhanced C-states"));
    assert!(get_out.contains("[00]Disabled"));

    // `set` dry-run first (default)
    let set_dry_out = assert_ok(&run_cli(&[
        "set",
        "--question",
        "Power Limit 1",
        "--value",
        "200",
        "--hii",
        hii,
        "--efivars-dir",
        efivars,
    ]));
    assert!(set_dry_out.contains("[DRY-RUN]"));
    assert_eq!(ws.read_setup().read_uint_le(0x24, 2).unwrap(), 0x007D);

    // `set` with --apply
    let bak3 = ws.root.join("bak3");
    let set_apply_out = assert_ok(&run_cli(&[
        "set",
        "--question",
        "Power Limit 1",
        "--value",
        "200",
        "--hii",
        hii,
        "--efivars-dir",
        efivars,
        "--apply",
        "--backup-dir",
        bak3.to_str().unwrap(),
    ]));
    assert!(set_apply_out.contains("[APPLIED]"));
    assert_eq!(ws.read_setup().read_uint_le(0x24, 2).unwrap(), 200);

    // (g) `restore --from <bak1> --efivars-dir <tmp> --apply` restores original bytes
    let restore_dry = assert_ok(&run_cli(&[
        "restore",
        "--from",
        bak1_str,
        "--efivars-dir",
        efivars,
    ]));
    assert!(restore_dry.contains("[DRY-RUN]"));
    assert_eq!(ws.read_setup().read_uint_le(0x24, 2).unwrap(), 200);

    let restore_apply = assert_ok(&run_cli(&[
        "restore",
        "--from",
        bak1_str,
        "--efivars-dir",
        efivars,
        "--apply",
    ]));
    assert!(restore_apply.contains("[RESTORED]"));
    let restored_setup = ws.read_setup();
    assert_eq!(restored_setup.data, original_setup.data);
    assert_eq!(restored_setup.attributes, original_setup.attributes);

    // (h) BYOB dry-run translation with dummy executable
    let dummy_bin = create_dummy_executable(&ws.root.join("dummy_scelnx"));
    let byob_out = assert_ok(&run_cli(&[
        "/o",
        "/s",
        "nvram.txt",
        "/h",
        "hiidump.bin",
        "--backend",
        "byob-scelnx",
        "--scelnx-bin",
        dummy_bin.to_str().unwrap(),
        "--dry-run",
    ]));
    assert!(byob_out.contains("[DRY-RUN] BYOB SCELNX command:"));
    assert!(byob_out.contains("dummy_scelnx"));
    assert!(byob_out.contains("/o /s nvram.txt /h hiidump.bin"));
}

fn create_dummy_executable(path: &Path) -> PathBuf {
    fs::write(path, "#!/bin/sh\nexit 0\n").expect("write dummy executable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod +x dummy executable");
    }
    path.to_path_buf()
}
