//! Dual-surface CLI parser supporting classic SCEWIN slash flags (`/o`, `/i`, `/s`, `/h`,
//! `/ms`, `/qv`, `/lang`, `/n`, `/b`) and modern Linux subcommands.

use crate::error::{Result, SceError};
use crate::types::WritePolicy;
use std::path::PathBuf;

/// Execution backend selected via `--backend`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackendKind {
    #[default]
    Native,
    ByobScelnx,
}

impl BackendKind {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "native" => Ok(Self::Native),
            "byob-scelnx" | "byob" | "scelnx" => Ok(Self::ByobScelnx),
            other => Err(SceError::CliError(format!(
                "Unknown backend '{}'. Expected 'native' or 'byob-scelnx'.",
                other
            ))),
        }
    }
}

/// Global options accepted before or after subcommands / slash flags.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GlobalOptions {
    pub efivars_dir: Option<PathBuf>,
    pub backend: BackendKind,
    pub scelnx_bin: Option<PathBuf>,
    pub readonly_flag: bool,
    pub dry_run_flag: bool,
    pub apply_flag: bool,
    pub backup_dir: Option<PathBuf>,
    pub lang: Option<String>,
    pub non_interactive: bool,
}

impl GlobalOptions {
    /// Effective [`WritePolicy`] for mutating CLI operations (`import`, `set`, `restore`, `/i`).
    ///
    /// `--readonly` and `--dry-run` always dominate over `--apply`.
    pub fn write_policy(&self) -> WritePolicy {
        if self.readonly_flag {
            WritePolicy::ReadOnly
        } else if self.dry_run_flag {
            WritePolicy::DryRun
        } else if self.apply_flag {
            WritePolicy::Apply
        } else {
            WritePolicy::DryRun
        }
    }

    /// Effective [`WritePolicy`] for the interactive TUI.
    ///
    /// `--readonly` and `--dry-run` always disable writes in the TUI. When neither is
    /// specified, the TUI allows interactive confirmed writes (or `--apply`).
    pub fn tui_write_policy(&self) -> WritePolicy {
        if self.readonly_flag {
            WritePolicy::ReadOnly
        } else if self.dry_run_flag {
            WritePolicy::DryRun
        } else {
            WritePolicy::Apply
        }
    }

    /// Effective dry-run setting for mutating operations (`import`, `set`, `restore`, `/i`).
    ///
    /// Mutating operations default to `dry_run = true` unless `--apply` is explicitly passed,
    /// and `--readonly` / `--dry-run` always force `dry_run = true`.
    pub fn mutating_dry_run(&self) -> bool {
        !self.write_policy().allows_writes()
    }

    /// Preferred HII language tag (defaults to `"en-US"`).
    pub fn preferred_lang(&self) -> &str {
        self.lang.as_deref().unwrap_or("en-US")
    }
}

/// Parsed CLI command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Doctor,
    ListVars {
        filter: Option<String>,
    },
    InspectHii {
        hii_file: PathBuf,
        search: Option<String>,
    },
    Export {
        hii_file: Option<PathBuf>,
        out_file: Option<PathBuf>,
        var: Option<String>,
    },
    Diff {
        script_file: PathBuf,
        hii_file: Option<PathBuf>,
        var: Option<String>,
    },
    Import {
        script_file: PathBuf,
        hii_file: Option<PathBuf>,
        var: Option<String>,
    },
    Get {
        question: String,
        hii_file: Option<PathBuf>,
        script_file: Option<PathBuf>,
        var: Option<String>,
    },
    Set {
        question: String,
        value: String,
        hii_file: Option<PathBuf>,
        script_file: Option<PathBuf>,
        var: Option<String>,
    },
    Backup {
        out_dir: PathBuf,
        vars: Vec<String>,
    },
    Restore {
        from_dir: PathBuf,
    },
    Tui {
        hii_file: Option<PathBuf>,
        script_file: Option<PathBuf>,
        var: Option<String>,
    },
    Help,
    Version,
}

/// Complete result of parsing CLI arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCli {
    pub global: GlobalOptions,
    pub command: Command,
}

/// Parse command-line arguments (excluding `argv[0]`) into a [`ParsedCli`].
pub fn parse_args<I, S>(args: I) -> Result<ParsedCli>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let tokens: Vec<String> = args.into_iter().map(Into::into).collect();
    if tokens.is_empty() {
        return Ok(ParsedCli {
            global: GlobalOptions::default(),
            command: Command::Help,
        });
    }

    let mut global = GlobalOptions::default();

    // Shared option accumulators (populated by either modern `--flags` or SCEWIN `/flags`).
    let mut subcommand: Option<String> = None;
    let mut positionals: Vec<String> = Vec::new();
    let mut slash_export = false;
    let mut slash_import = false;
    let mut slash_backup_check = false;

    let mut hii_file: Option<PathBuf> = None;
    let mut script_file: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut from_dir: Option<PathBuf> = None;
    let mut filter: Option<String> = None;
    let mut search: Option<String> = None;
    let mut question: Option<String> = None;
    let mut value: Option<String> = None;
    let mut vars: Vec<String> = Vec::new();
    let mut saw_help = false;
    let mut saw_version = false;

    let mut i = 0usize;
    while i < tokens.len() {
        let tok = tokens[i].as_str();

        // 1. Help / Version short & long flags
        if tok == "-h" || tok == "--help" {
            saw_help = true;
            i += 1;
            continue;
        }
        if tok == "-V" || tok == "--version" {
            saw_version = true;
            i += 1;
            continue;
        }

        // 2. Classic SCEWIN slash flags (case-insensitive exact match so Unix paths like
        //    `/tmp/file` are NOT misclassified as slash flags).
        if let Some(slash_key) = match_slash_flag(tok) {
            match slash_key {
                SlashFlag::Export => slash_export = true,
                SlashFlag::Import => slash_import = true,
                SlashFlag::NonInteractive => global.non_interactive = true,
                SlashFlag::BackupCheck => slash_backup_check = true,
                SlashFlag::Script => {
                    let v = next_value(&tokens, &mut i, tok)?;
                    script_file = Some(PathBuf::from(v));
                }
                SlashFlag::Hii => {
                    let v = next_value(&tokens, &mut i, tok)?;
                    hii_file = Some(PathBuf::from(v));
                }
                SlashFlag::MapString => {
                    let v = next_value(&tokens, &mut i, tok)?;
                    question = Some(v);
                }
                SlashFlag::QuestionValue => {
                    let v = next_value(&tokens, &mut i, tok)?;
                    value = Some(v);
                }
                SlashFlag::Lang => {
                    let v = next_value(&tokens, &mut i, tok)?;
                    global.lang = Some(v);
                }
            }
            i += 1;
            continue;
        }

        // 3. Modern `--flag` / `--flag=value` options
        if tok.starts_with("--") {
            let (flag, inline_val) = match tok.split_once('=') {
                Some((k, v)) => (k, Some(v.to_string())),
                None => (tok, None),
            };

            match flag {
                "--readonly" => {
                    ensure_no_inline_val(flag, &inline_val)?;
                    global.readonly_flag = true;
                }
                "--dry-run" => {
                    ensure_no_inline_val(flag, &inline_val)?;
                    global.dry_run_flag = true;
                }
                "--apply" => {
                    ensure_no_inline_val(flag, &inline_val)?;
                    global.apply_flag = true;
                }
                "--efivars-dir" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    global.efivars_dir = Some(PathBuf::from(v));
                }
                "--backend" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    global.backend = BackendKind::parse(&v)?;
                }
                "--scelnx-bin" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    global.scelnx_bin = Some(PathBuf::from(v));
                }
                "--backup-dir" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    global.backup_dir = Some(PathBuf::from(v));
                }
                "--var" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    vars.push(v);
                }
                "--lang" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    global.lang = Some(v);
                }
                "--hii" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    hii_file = Some(PathBuf::from(v));
                }
                "--script" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    script_file = Some(PathBuf::from(v));
                }
                "--out" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    out_path = Some(PathBuf::from(v));
                }
                "--from" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    from_dir = Some(PathBuf::from(v));
                }
                "--filter" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    filter = Some(v);
                }
                "--search" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    search = Some(v);
                }
                "--question" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    question = Some(v);
                }
                "--value" => {
                    let v = take_flag_value(&tokens, &mut i, flag, inline_val)?;
                    value = Some(v);
                }
                other => {
                    return Err(SceError::CliError(format!(
                        "Unknown option '{}'. Run with --help for usage.",
                        other
                    )));
                }
            }
            i += 1;
            continue;
        }

        // 4. Subcommand or positional argument
        if subcommand.is_none() && !slash_export && !slash_import && is_subcommand(tok) {
            subcommand = Some(tok.to_ascii_lowercase());
        } else {
            positionals.push(tok.to_string());
        }
        i += 1;
    }

    if saw_help {
        return Ok(ParsedCli {
            global,
            command: Command::Help,
        });
    }
    if saw_version {
        return Ok(ParsedCli {
            global,
            command: Command::Version,
        });
    }

    if slash_backup_check && !global.apply_flag {
        global.dry_run_flag = true;
    }

    // Classic SCEWIN slash-flag mode
    if slash_export || slash_import {
        if slash_export && slash_import {
            return Err(SceError::CliError(
                "Cannot combine /o (export) and /i (import) in the same command.".to_string(),
            ));
        }
        if let Some(sub) = subcommand {
            return Err(SceError::CliError(format!(
                "Cannot combine subcommand '{}' with SCEWIN slash flags (/o or /i).",
                sub
            )));
        }

        let single_var = single_var_opt(&vars)?;

        let command = if slash_export {
            if let Some(q) = question {
                Command::Get {
                    question: q,
                    hii_file,
                    script_file,
                    var: single_var,
                }
            } else {
                let target_out = out_path.or(script_file);
                Command::Export {
                    hii_file,
                    out_file: target_out,
                    var: single_var,
                }
            }
        } else if let Some(q) = question {
            let val = value.ok_or_else(|| {
                SceError::CliError(
                    "SCEWIN single-setting modify (/i /ms <question>) requires /qv <value>."
                        .to_string(),
                )
            })?;
            Command::Set {
                question: q,
                value: val,
                hii_file,
                script_file,
                var: single_var,
            }
        } else {
            let script = script_file.ok_or_else(|| {
                SceError::CliError(
                    "SCEWIN import (/i) requires /s <script-file> or /ms <question> /qv <value>."
                        .to_string(),
                )
            })?;
            Command::Import {
                script_file: script,
                hii_file,
                var: single_var,
            }
        };

        return Ok(ParsedCli { global, command });
    }

    // Modern Linux subcommand mode
    let Some(sub) = subcommand else {
        if let Some(first) = positionals.first() {
            return Err(SceError::CliError(format!(
                "Unknown command '{}'. Run with --help for usage.",
                first
            )));
        }
        return Ok(ParsedCli {
            global,
            command: Command::Help,
        });
    };

    let command = match sub.as_str() {
        "help" => Command::Help,
        "version" => Command::Version,
        "doctor" => Command::Doctor,
        "list-vars" => Command::ListVars { filter },
        "inspect-hii" => {
            let hii = hii_file
                .or_else(|| positionals.first().map(PathBuf::from))
                .ok_or_else(|| {
                    SceError::CliError(
                        "inspect-hii requires <hii-file> (or --hii <file>).".to_string(),
                    )
                })?;
            Command::InspectHii {
                hii_file: hii,
                search,
            }
        }
        "export" => Command::Export {
            hii_file,
            out_file: out_path.or(script_file),
            var: single_var_opt(&vars)?,
        },
        "diff" => {
            let script = script_file
                .or_else(|| positionals.first().map(PathBuf::from))
                .ok_or_else(|| {
                    SceError::CliError("diff requires --script <nvram.txt>.".to_string())
                })?;
            Command::Diff {
                script_file: script,
                hii_file,
                var: single_var_opt(&vars)?,
            }
        }
        "import" => {
            let script = script_file
                .or_else(|| positionals.first().map(PathBuf::from))
                .ok_or_else(|| {
                    SceError::CliError("import requires --script <nvram.txt>.".to_string())
                })?;
            Command::Import {
                script_file: script,
                hii_file,
                var: single_var_opt(&vars)?,
            }
        }
        "get" => {
            let q = question
                .or_else(|| positionals.first().cloned())
                .ok_or_else(|| SceError::CliError("get requires --question <name>.".to_string()))?;
            Command::Get {
                question: q,
                hii_file,
                script_file,
                var: single_var_opt(&vars)?,
            }
        }
        "set" => {
            let q = question
                .ok_or_else(|| SceError::CliError("set requires --question <name>.".to_string()))?;
            let val = value
                .ok_or_else(|| SceError::CliError("set requires --value <val>.".to_string()))?;
            Command::Set {
                question: q,
                value: val,
                hii_file,
                script_file,
                var: single_var_opt(&vars)?,
            }
        }
        "backup" => {
            let dir = out_path
                .or_else(|| global.backup_dir.clone())
                .or_else(|| positionals.first().map(PathBuf::from))
                .ok_or_else(|| SceError::CliError("backup requires --out <dir>.".to_string()))?;
            Command::Backup { out_dir: dir, vars }
        }
        "restore" => {
            let dir = from_dir
                .or_else(|| global.backup_dir.clone())
                .or_else(|| positionals.first().map(PathBuf::from))
                .ok_or_else(|| SceError::CliError("restore requires --from <dir>.".to_string()))?;
            Command::Restore { from_dir: dir }
        }
        "tui" => Command::Tui {
            hii_file,
            script_file: script_file.or(out_path),
            var: single_var_opt(&vars)?,
        },
        other => {
            return Err(SceError::CliError(format!(
                "Unknown command '{}'. Run with --help for usage.",
                other
            )));
        }
    };

    Ok(ParsedCli { global, command })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlashFlag {
    Export,
    Import,
    Script,
    Hii,
    MapString,
    QuestionValue,
    Lang,
    NonInteractive,
    BackupCheck,
}

fn match_slash_flag(tok: &str) -> Option<SlashFlag> {
    if !tok.starts_with('/') {
        return None;
    }
    match tok[1..].to_ascii_lowercase().as_str() {
        "o" => Some(SlashFlag::Export),
        "i" => Some(SlashFlag::Import),
        "s" => Some(SlashFlag::Script),
        "h" => Some(SlashFlag::Hii),
        "ms" => Some(SlashFlag::MapString),
        "qv" => Some(SlashFlag::QuestionValue),
        "lang" => Some(SlashFlag::Lang),
        "n" => Some(SlashFlag::NonInteractive),
        "b" => Some(SlashFlag::BackupCheck),
        _ => None,
    }
}

fn is_subcommand(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "doctor"
            | "list-vars"
            | "inspect-hii"
            | "export"
            | "diff"
            | "import"
            | "get"
            | "set"
            | "backup"
            | "restore"
            | "tui"
            | "help"
            | "version"
    )
}

fn next_value(tokens: &[String], idx: &mut usize, flag: &str) -> Result<String> {
    if *idx + 1 >= tokens.len() {
        return Err(SceError::CliError(format!(
            "Option '{}' requires a value.",
            flag
        )));
    }
    *idx += 1;
    Ok(tokens[*idx].clone())
}

fn take_flag_value(
    tokens: &[String],
    idx: &mut usize,
    flag: &str,
    inline_val: Option<String>,
) -> Result<String> {
    if let Some(v) = inline_val {
        return Ok(v);
    }
    next_value(tokens, idx, flag)
}

fn ensure_no_inline_val(flag: &str, inline_val: &Option<String>) -> Result<()> {
    if inline_val.is_some() {
        return Err(SceError::CliError(format!(
            "Option '{}' does not take a value.",
            flag
        )));
    }
    Ok(())
}

fn single_var_opt(vars: &[String]) -> Result<Option<String>> {
    if vars.len() > 1 {
        return Err(SceError::CliError(
            "Multiple --var flags are only supported by the 'backup' subcommand.".to_string(),
        ));
    }
    Ok(vars.first().cloned())
}
