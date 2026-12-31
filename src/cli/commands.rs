//! Execution handlers for native Linux subcommands and translated SCEWIN commands.

use crate::backend::{
    apply_import, export_to_script, get_setting, plan_import, set_setting, ByobConfig, ByobRequest,
    ImportReport,
};
use crate::cli::parser::{BackendKind, Command, GlobalOptions, ParsedCli};
use crate::efivarfs::{
    write_regular_file_no_follow, BackupManager, EfiVarStore, SysEfivarfsStore, DEFAULT_EFIVARS_DIR,
};
use crate::error::{Result, SceError};
use crate::hii::{
    find_hiidb_var, load_live_hiidb, parse_hii_package_list, scan_hii_packages, HiiDatabase,
    HiiQuestionKind, DEFAULT_DEV_MEM,
};
use crate::nvram_script::{parse_nvram_script, serialize_nvram_script, NvramScript, SettingChange};
use crate::tui::{run_tui, TuiConfig};
use crate::types::{efi_attrs, EfiVariableId};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

/// Execute a parsed CLI invocation and return formatted stdout text.
pub fn execute(cli: ParsedCli) -> Result<String> {
    let ParsedCli { global, command } = cli;

    match command {
        Command::Help => Ok(help_text()),
        Command::Version => Ok(version_text()),
        Command::Doctor => cmd_doctor(&global),
        Command::ListVars { filter } => cmd_list_vars(&global, filter.as_deref()),
        Command::InspectHii { hii_file, search } => {
            cmd_inspect_hii(&global, &hii_file, search.as_deref())
        }
        Command::Export {
            hii_file,
            out_file,
            var,
        } => cmd_export(
            &global,
            hii_file.as_deref(),
            out_file.as_deref(),
            var.as_deref(),
        ),
        Command::Diff {
            script_file,
            hii_file,
            var,
        } => cmd_diff(&global, &script_file, hii_file.as_deref(), var.as_deref()),
        Command::Import {
            script_file,
            hii_file,
            var,
        } => cmd_import(&global, &script_file, hii_file.as_deref(), var.as_deref()),
        Command::Get {
            question,
            hii_file,
            script_file,
            var,
        } => cmd_get(
            &global,
            &question,
            hii_file.as_deref(),
            script_file.as_deref(),
            var.as_deref(),
        ),
        Command::Set {
            question,
            value,
            hii_file,
            script_file,
            var,
        } => cmd_set(
            &global,
            &question,
            &value,
            hii_file.as_deref(),
            script_file.as_deref(),
            var.as_deref(),
        ),
        Command::Backup { out_dir, vars } => cmd_backup(&global, &out_dir, &vars),
        Command::Restore { from_dir } => cmd_restore(&global, &from_dir),
        Command::Tui {
            hii_file,
            script_file,
            var,
        } => cmd_tui(&global, hii_file, script_file, var),
    }
}

pub fn version_text() -> String {
    format!("scewin-linux {}\n", env!("CARGO_PKG_VERSION"))
}

pub fn help_text() -> String {
    let mut out = String::new();
    let _ = writeln!(out, "scewin-linux {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(
        out,
        "Clean-room native Linux UEFI/BIOS NVRAM setup tool & SCEWIN CLI translation layer\n"
    );
    let _ = writeln!(out, "CLASSIC SCEWIN MODE:");
    let _ = writeln!(
        out,
        "  scewin-linux /o /s <nvram.txt> /h <hiidump.bin> [/lang en-US]"
    );
    let _ = writeln!(
        out,
        "  scewin-linux /i /s <nvram.txt> [/h <hiidump.bin>] [--dry-run | --apply]"
    );
    let _ = writeln!(
        out,
        "  scewin-linux /i /ms <question> /qv <value> /h <hiidump.bin> [--dry-run | --apply]\n"
    );
    let _ = writeln!(out, "MODERN LINUX SUBCOMMANDS:");
    let _ = writeln!(
        out,
        "  doctor                                    Check UEFI efivarfs & SCELNX availability"
    );
    let _ = writeln!(
        out,
        "  list-vars [--filter <substr>]             List UEFI NVRAM variables"
    );
    let _ = writeln!(
        out,
        "  inspect-hii <hii-file> [--search <q>]     Inspect HII varstores and setup questions"
    );
    let _ = writeln!(
        out,
        "  export --hii <file> [--out <nvram.txt>]   Export current NVRAM values to nvram.txt"
    );
    let _ = writeln!(
        out,
        "  diff --script <nvram.txt> [--hii <file>]  Show changes between nvram.txt and NVRAM"
    );
    let _ = writeln!(
        out,
        "  import --script <nvram.txt> [--apply]     Validate, backup, and apply nvram.txt"
    );
    let _ = writeln!(
        out,
        "  get --question <name> --hii <file>        Read a single BIOS setup setting"
    );
    let _ = writeln!(
        out,
        "  set --question <name> --value <v> --hii <file> [--apply]"
    );
    let _ = writeln!(
        out,
        "                                            Modify a single BIOS setup setting"
    );
    let _ = writeln!(
        out,
        "  backup --out <dir> [--var <Name-GUID>...] Create checksum-verified NVRAM backup"
    );
    let _ = writeln!(
        out,
        "  restore --from <dir> [--apply]            Verify and restore an NVRAM backup"
    );
    let _ = writeln!(
        out,
        "  tui [--hii <file>] [--script <nvram.txt>] Launch interactive TUI (Export/Import buttons)"
    );
    let _ = writeln!(
        out,
        "  help | version                            Show help or version\n"
    );
    let _ = writeln!(out, "GLOBAL OPTIONS:");
    let _ = writeln!(
        out,
        "  --efivars-dir <path>         Override /sys/firmware/efi/efivars"
    );
    let _ = writeln!(
        out,
        "  --backend <native|byob-scelnx> Execution backend (default: native)"
    );
    let _ = writeln!(
        out,
        "  --scelnx-bin <path>          Path to user-supplied SCELNX_64 (or SCELNX_BIN env)"
    );
    let _ = writeln!(
        out,
        "  --readonly                   Strictly disable all NVRAM writes (overrides --apply)"
    );
    let _ = writeln!(
        out,
        "  --dry-run                    Preview changes without writing NVRAM (default for writes)"
    );
    let _ = writeln!(
        out,
        "  --apply                      Apply changes to NVRAM (creates pre-write backup)"
    );
    let _ = writeln!(
        out,
        "  --backup-dir <path>          Backup destination directory for --apply"
    );
    let _ = writeln!(
        out,
        "  --var <Name-GUID>            Target UEFI variable override/filter"
    );
    let _ = writeln!(
        out,
        "  --lang <tag>                 Preferred HII language tag (default: en-US)"
    );
    let _ = writeln!(out, "  -h, --help                   Show this help");
    let _ = writeln!(out, "  -V, --version                Show version");
    out
}

fn open_store(global: &GlobalOptions) -> SysEfivarfsStore {
    match &global.efivars_dir {
        Some(dir) => SysEfivarfsStore::new(dir),
        None => SysEfivarfsStore::system_default(),
    }
}

fn load_hii(path: &Path, preferred_lang: &str) -> Result<HiiDatabase> {
    let bytes = fs::read(path).map_err(|e| SceError::io(path, e))?;
    match parse_hii_package_list(&bytes, preferred_lang) {
        Ok(db) => Ok(db),
        Err(direct_err) => {
            let scanned = scan_hii_packages(&bytes, preferred_lang)?;
            if !scanned.varstores.is_empty()
                || !scanned.formsets.is_empty()
                || !scanned.questions.is_empty()
                || !scanned.languages.is_empty()
            {
                Ok(scanned)
            } else {
                Err(direct_err)
            }
        }
    }
}

fn load_script(path: &Path) -> Result<NvramScript> {
    let text = fs::read_to_string(path).map_err(|e| SceError::io(path, e))?;
    parse_nvram_script(&text)
}

fn parse_var_opt(raw: Option<&str>) -> Result<Option<EfiVariableId>> {
    raw.map(EfiVariableId::from_str).transpose()
}

fn resolve_backup_dir(global: &GlobalOptions) -> PathBuf {
    if let Some(dir) = &global.backup_dir {
        return dir.clone();
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| format!("{}-{:09}", d.as_secs(), d.subsec_nanos()))
        .unwrap_or_else(|_| "0".to_string());
    PathBuf::from("scewin-backups").join(stamp)
}

fn validate_byob_options(
    global: &GlobalOptions,
    var: Option<&str>,
    unsupported_hii: bool,
    unsupported_script: bool,
    is_mutation: bool,
    dry_run: bool,
) -> Result<()> {
    if global.efivars_dir.is_some() {
        return Err(SceError::ByobError(
            "Option --efivars-dir is not supported with --backend byob-scelnx \
             (SCELNX cannot be isolated from live system firmware)."
                .to_string(),
        ));
    }
    if var.is_some() {
        return Err(SceError::ByobError(
            "Option --var is not supported with --backend byob-scelnx.".to_string(),
        ));
    }
    if global.backup_dir.is_some() {
        return Err(SceError::ByobError(
            "Option --backup-dir is not supported with --backend byob-scelnx.".to_string(),
        ));
    }
    if unsupported_hii {
        return Err(SceError::ByobError(
            "Option --hii is not supported for this command with --backend byob-scelnx."
                .to_string(),
        ));
    }
    if unsupported_script {
        return Err(SceError::ByobError(
            "Option --script is not supported for this command with --backend byob-scelnx."
                .to_string(),
        ));
    }
    if is_mutation && !dry_run {
        return Err(SceError::ByobError(
            "BYOB SCELNX --apply is disabled until verified full-NVRAM snapshot and rollback \
             support is implemented. Use --dry-run to preview the translated command, or use \
             the native backend."
                .to_string(),
        ));
    }
    Ok(())
}

fn run_byob(global: &GlobalOptions, req: &ByobRequest, dry_run: bool) -> Result<String> {
    let config = ByobConfig::resolve(global.scelnx_bin.clone())?;
    config.validate_binary()?;
    let res = config.execute(req, dry_run)?;

    let mut out = String::new();
    let cmd_line = format_command_line(&res.binary, &res.args);

    if res.dry_run {
        let _ = writeln!(out, "[DRY-RUN] BYOB SCELNX command:");
        let _ = writeln!(out, "  {}", cmd_line);
        return Ok(out);
    }

    if !res.stdout.is_empty() {
        out.push_str(&res.stdout);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    if !res.stderr.is_empty() {
        let _ = writeln!(out, "[stderr]\n{}", res.stderr.trim_end());
    }

    if !res.success {
        let status_desc = match (res.exit_code, res.signal) {
            (Some(code), _) => format!("exited with status {}", code),
            (None, Some(sig)) => format!("terminated by signal {}", sig),
            (None, None) => "terminated abnormally".to_string(),
        };
        return Err(SceError::ByobError(format!(
            "SCELNX {} for `{}`{}",
            status_desc,
            cmd_line,
            if res.stderr.trim().is_empty() {
                String::new()
            } else {
                format!(": {}", res.stderr.trim())
            }
        )));
    }

    Ok(out)
}

fn format_command_line(bin: &Path, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(shell_quote(&bin.to_string_lossy()));
    for a in args {
        parts.push(shell_quote(a));
    }
    parts.join(" ")
}

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:=@+".contains(&b))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn cmd_doctor(global: &GlobalOptions) -> Result<String> {
    let store = open_store(global);
    let status = store.doctor_check();

    let mut out = String::new();
    let _ = writeln!(out, "scewin-linux doctor");
    let _ = writeln!(out, "  efivarfs path : {}", status.path.display());
    let _ = writeln!(
        out,
        "  exists        : {}",
        if status.exists { "yes" } else { "no" }
    );
    let _ = writeln!(
        out,
        "  readable      : {}",
        if status.readable { "yes" } else { "no" }
    );
    let _ = writeln!(
        out,
        "  writable      : {}",
        if status.writable { "yes" } else { "no" }
    );
    let _ = writeln!(
        out,
        "  euid          : {}",
        status
            .euid
            .map(|u| u.to_string())
            .unwrap_or_else(|| "unknown".to_string())
    );
    let _ = writeln!(out, "  variables     : {}", status.var_count);

    match find_hiidb_var(&store) {
        Ok(id) => {
            let _ = writeln!(out, "  HiiDB var     : found ({})", id);
        }
        Err(_) => {
            let _ = writeln!(
                out,
                "  HiiDB var     : not found (use --hii <hiidump.bin> for offline export)"
            );
        }
    }

    let dev_mem_status = match fs::File::open(DEFAULT_DEV_MEM) {
        Ok(_) => "accessible".to_string(),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            "blocked (requires root or restricted by Kernel Lockdown / Secure Boot; use --hii <hiidump.bin>)"
                .to_string()
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "not present".to_string(),
        Err(e) => format!("unavailable ({})", e),
    };
    let _ = writeln!(out, "  /dev/mem      : {}", dev_mem_status);

    if let Ok(lockdown) = fs::read_to_string("/sys/kernel/security/lockdown") {
        let trimmed = lockdown.trim();
        if !trimmed.is_empty() {
            let _ = writeln!(out, "  lockdown      : {}", trimmed);
        }
    }

    match ByobConfig::resolve(global.scelnx_bin.clone()) {
        Ok(cfg) => match cfg.validate_binary() {
            Ok(()) => {
                let _ = writeln!(
                    out,
                    "  BYOB SCELNX   : available ({})",
                    cfg.scelnx_bin.display()
                );
            }
            Err(e) => {
                let _ = writeln!(out, "  BYOB SCELNX   : invalid ({})", e);
            }
        },
        Err(_) => {
            let _ = writeln!(out, "  BYOB SCELNX   : not configured (optional)");
        }
    }

    Ok(out)
}

fn cmd_list_vars(global: &GlobalOptions, filter: Option<&str>) -> Result<String> {
    let store = open_store(global);
    let all_vars = store.list_vars()?;
    let needle = filter.map(|f| f.to_ascii_lowercase());

    let mut out = String::new();
    let mut matched = 0usize;

    for id in all_vars {
        let full = id.to_string();
        if let Some(ref f) = needle {
            if !full.to_ascii_lowercase().contains(f) {
                continue;
            }
        }
        matched += 1;
        match store.read_var(&id) {
            Ok(var) => {
                let _ = writeln!(
                    out,
                    "{:<56} {:>6} bytes  [{}]",
                    full,
                    var.data.len(),
                    efi_attrs::format_flags(var.attributes)
                );
            }
            Err(_) => {
                let _ = writeln!(out, "{:<56} (unreadable)", full);
            }
        }
    }

    let _ = writeln!(out, "Total: {} variable(s)", matched);
    Ok(out)
}

fn cmd_inspect_hii(
    global: &GlobalOptions,
    hii_file: &Path,
    search: Option<&str>,
) -> Result<String> {
    let db = load_hii(hii_file, global.preferred_lang())?;
    let mut out = String::new();

    let _ = writeln!(out, "HII File  : {}", hii_file.display());
    let _ = writeln!(
        out,
        "Languages : {}",
        if db.languages.is_empty() {
            "(none)".to_string()
        } else {
            db.languages.join(", ")
        }
    );
    let _ = writeln!(out, "FormSets  : {}", db.formsets.len());
    for fs in &db.formsets {
        let _ = writeln!(out, "  - {} ({})", fs.title, fs.guid);
    }

    let _ = writeln!(out, "VarStores : {}", db.varstores.len());
    for vs in &db.varstores {
        let kind = if vs.is_efi { "EFI" } else { "Buffer" };
        let _ = writeln!(
            out,
            "  - [0x{:04X}] {} ({} bytes, {})",
            vs.id,
            vs.efi_variable_id(),
            vs.size,
            kind
        );
    }

    let questions = match search {
        Some(q) => db.find_questions(q),
        None => db.questions.iter().collect(),
    };

    let _ = writeln!(
        out,
        "Questions : {} (showing {})",
        db.questions.len(),
        questions.len()
    );
    for q in questions {
        let vs_str = q
            .varstore
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("varstore_id=0x{:04X}", q.varstore_id));
        let _ = writeln!(
            out,
            "  * {}  [token=0x{:04X}, var={}, offset=0x{:X}, width={}]",
            q.prompt, q.question_id, vs_str, q.offset, q.width
        );
        if !q.formset_title.is_empty() || !q.form_title.is_empty() {
            let _ = writeln!(out, "      Form : {} / {}", q.formset_title, q.form_title);
        }
        match &q.kind {
            HiiQuestionKind::OneOf { options } => {
                let opts: Vec<String> = options
                    .iter()
                    .map(|o| {
                        if o.is_default {
                            format!("*[0x{:X}]{}", o.value, o.text)
                        } else {
                            format!("[0x{:X}]{}", o.value, o.text)
                        }
                    })
                    .collect();
                let _ = writeln!(out, "      OneOf: {}", opts.join(", "));
            }
            HiiQuestionKind::Numeric { min, max, step } => {
                let _ = writeln!(out, "      Numeric: min={} max={} step={}", min, max, step);
            }
            HiiQuestionKind::CheckBox => {
                let _ = writeln!(out, "      CheckBox: [0x0]Disabled, [0x1]Enabled");
            }
            HiiQuestionKind::String { min_len, max_len } => {
                let _ = writeln!(out, "      String: len={}..={}", min_len, max_len);
            }
        }
        if !q.help.trim().is_empty() {
            let _ = writeln!(out, "      Help : {}", q.help.trim());
        }
    }

    Ok(out)
}

fn cmd_export(
    global: &GlobalOptions,
    hii_file: Option<&Path>,
    out_file: Option<&Path>,
    var: Option<&str>,
) -> Result<String> {
    if global.backend == BackendKind::ByobScelnx {
        validate_byob_options(global, var, false, false, false, global.dry_run_flag)?;
        let script_path = out_file.ok_or_else(|| {
            SceError::CliError(
                "BYOB export requires an output script path (/s <file> or --out <file>)."
                    .to_string(),
            )
        })?;
        let req = ByobRequest::Export {
            script_path: script_path.to_path_buf(),
            hii_path: hii_file.map(Path::to_path_buf),
            lang: global.lang.clone(),
        };
        return run_byob(global, &req, global.dry_run_flag);
    }

    let store = open_store(global);
    let hii_db = match hii_file {
        Some(hii_path) => load_hii(hii_path, global.preferred_lang())?,
        None => load_live_hiidb(&store, Path::new(DEFAULT_DEV_MEM), global.preferred_lang())?,
    };
    let var_filter = parse_var_opt(var)?;

    let script = export_to_script(&store, &hii_db, var_filter.as_ref())?;
    let serialized = serialize_nvram_script(&script);

    if let Some(path) = out_file {
        write_regular_file_no_follow(path, serialized.as_bytes())?;
        Ok(format!(
            "Exported {} question(s) to {}\n",
            script.questions.len(),
            path.display()
        ))
    } else {
        Ok(serialized)
    }
}

fn cmd_diff(
    global: &GlobalOptions,
    script_file: &Path,
    hii_file: Option<&Path>,
    var: Option<&str>,
) -> Result<String> {
    let store = open_store(global);
    let script = load_script(script_file)?;
    let hii_db = hii_file
        .map(|p| load_hii(p, global.preferred_lang()))
        .transpose()?;
    let var_override = parse_var_opt(var)?;

    let plan = plan_import(&store, &script, var_override.as_ref(), hii_db.as_ref())?;

    if plan.changes.is_empty() {
        return Ok("No differences found.\n".to_string());
    }

    let mut out = String::new();
    let _ = writeln!(out, "Found {} difference(s):", plan.changes.len());
    format_changes(&mut out, &plan.changes);
    Ok(out)
}

fn cmd_import(
    global: &GlobalOptions,
    script_file: &Path,
    hii_file: Option<&Path>,
    var: Option<&str>,
) -> Result<String> {
    let dry_run = global.mutating_dry_run();

    if global.backend == BackendKind::ByobScelnx {
        validate_byob_options(global, var, hii_file.is_some(), false, true, dry_run)?;
        let req = ByobRequest::Import {
            script_path: script_file.to_path_buf(),
            lang: global.lang.clone(),
            non_interactive: global.non_interactive,
        };
        return run_byob(global, &req, dry_run);
    }

    let store = open_store(global);
    let script = load_script(script_file)?;
    let hii_db = hii_file
        .map(|p| load_hii(p, global.preferred_lang()))
        .transpose()?;
    let var_override = parse_var_opt(var)?;

    let plan = plan_import(&store, &script, var_override.as_ref(), hii_db.as_ref())?;
    let backup_dir = if !dry_run && !plan.changes.is_empty() {
        Some(resolve_backup_dir(global))
    } else {
        None
    };

    let report = apply_import(&store, &plan, backup_dir.as_deref(), dry_run)?;
    Ok(format_import_report(&report))
}

fn cmd_get(
    global: &GlobalOptions,
    question: &str,
    hii_file: Option<&Path>,
    script_file: Option<&Path>,
    var: Option<&str>,
) -> Result<String> {
    let store = open_store(global);
    let hii_db = hii_file
        .map(|p| load_hii(p, global.preferred_lang()))
        .transpose()?;
    let script = script_file.map(load_script).transpose()?;
    let var_override = parse_var_opt(var)?;

    let lookup = get_setting(
        &store,
        question,
        hii_db.as_ref(),
        script.as_ref(),
        var_override.as_ref(),
    )?;

    let mut out = String::new();
    let _ = writeln!(out, "Question : {}", lookup.question);
    let _ = writeln!(out, "VarStore : {}", lookup.varstore);
    let _ = writeln!(
        out,
        "Offset   : 0x{:X} (width {} byte(s))",
        lookup.offset, lookup.width
    );
    let _ = writeln!(out, "Value    : {}", lookup.display_value);
    let _ = writeln!(out, "RawBytes : {}", format_hex_bytes(&lookup.raw_bytes));
    Ok(out)
}

fn cmd_set(
    global: &GlobalOptions,
    question: &str,
    value: &str,
    hii_file: Option<&Path>,
    script_file: Option<&Path>,
    var: Option<&str>,
) -> Result<String> {
    let dry_run = global.mutating_dry_run();

    if global.backend == BackendKind::ByobScelnx {
        validate_byob_options(
            global,
            var,
            hii_file.is_some(),
            script_file.is_some(),
            true,
            dry_run,
        )?;
        let req = ByobRequest::ModifySingle {
            question: question.to_string(),
            value: value.to_string(),
            lang: global.lang.clone(),
        };
        return run_byob(global, &req, dry_run);
    }

    let store = open_store(global);
    let hii_db = hii_file
        .map(|p| load_hii(p, global.preferred_lang()))
        .transpose()?;
    let script = script_file.map(load_script).transpose()?;
    let var_override = parse_var_opt(var)?;
    let backup_dir = if !dry_run {
        Some(resolve_backup_dir(global))
    } else {
        None
    };

    let report = set_setting(
        &store,
        question,
        value,
        hii_db.as_ref(),
        script.as_ref(),
        var_override.as_ref(),
        backup_dir.as_deref(),
        dry_run,
    )?;
    Ok(format_import_report(&report))
}

fn cmd_backup(global: &GlobalOptions, out_dir: &Path, vars: &[String]) -> Result<String> {
    let store = open_store(global);
    let var_ids: Vec<EfiVariableId> = if vars.is_empty() {
        store.list_vars()?
    } else {
        vars.iter()
            .map(|s| EfiVariableId::from_str(s))
            .collect::<Result<Vec<_>>>()?
    };

    let manifest = BackupManager::create_backup(&store, &var_ids, out_dir)?;
    Ok(format!(
        "Backed up {} variable(s) to {}\n",
        manifest.entries.len(),
        out_dir.display()
    ))
}

fn cmd_restore(global: &GlobalOptions, from_dir: &Path) -> Result<String> {
    let dry_run = global.mutating_dry_run();
    let store = open_store(global);
    let restored = BackupManager::restore_backup(&store, from_dir, dry_run)?;

    let mut out = String::new();
    if dry_run {
        let _ = writeln!(
            out,
            "[DRY-RUN] Verified {} variable(s) in {} (no NVRAM writes performed):",
            restored.len(),
            from_dir.display()
        );
    } else {
        let _ = writeln!(
            out,
            "[RESTORED] Restored {} variable(s) from {}:",
            restored.len(),
            from_dir.display()
        );
    }
    for id in &restored {
        let _ = writeln!(out, "  - {}", id);
    }
    if dry_run && !restored.is_empty() {
        let _ = writeln!(out, "Re-run with --apply to write restored variables.");
    }
    Ok(out)
}

fn cmd_tui(
    global: &GlobalOptions,
    hii_file: Option<PathBuf>,
    script_file: Option<PathBuf>,
    var: Option<String>,
) -> Result<String> {
    let config = TuiConfig {
        efivars_dir: global
            .efivars_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from(DEFAULT_EFIVARS_DIR)),
        hii_path: hii_file
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
        script_path: script_file
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "nvram.txt".to_string()),
        var_override: var.unwrap_or_default(),
        backup_dir: global
            .backup_dir
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "./scewin-backups".to_string()),
        lang: global.preferred_lang().to_string(),
        write_policy: global.tui_write_policy(),
    };
    run_tui(config)?;
    Ok(String::new())
}

fn format_import_report(report: &ImportReport) -> String {
    let mut out = String::new();
    if report.applied_changes.is_empty() {
        let _ = writeln!(out, "No changes required (NVRAM already matches target).");
        return out;
    }

    if report.dry_run {
        let _ = writeln!(
            out,
            "[DRY-RUN] {} pending change(s) across {} variable(s) (no NVRAM writes performed):",
            report.applied_changes.len(),
            report.touched_vars.len()
        );
    } else {
        let _ = writeln!(
            out,
            "[APPLIED] {} change(s) across {} variable(s):",
            report.applied_changes.len(),
            report.touched_vars.len()
        );
    }

    format_changes(&mut out, &report.applied_changes);

    if let Some(dir) = &report.backup_dir {
        let _ = writeln!(out, "Backup saved to: {}", dir.display());
    }
    if report.dry_run {
        let _ = writeln!(out, "Re-run with --apply to write changes to NVRAM.");
    }

    out
}

fn format_changes(out: &mut String, changes: &[SettingChange]) {
    for ch in changes {
        let vs = ch
            .varstore
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "<unknown>".to_string());
        let _ = writeln!(
            out,
            "  * {} [{} @ 0x{:X}, {}B]: {} -> {} ({} -> {})",
            ch.question,
            vs,
            ch.offset,
            ch.width,
            ch.old_display,
            ch.new_display,
            format_hex_bytes(&ch.old_bytes),
            format_hex_bytes(&ch.new_bytes),
        );
    }
}

fn format_hex_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{:02X}", b))
        .collect::<Vec<_>>()
        .join(" ")
}
