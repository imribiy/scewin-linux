//! CLI & SCEWIN slash-flag translation layer.

pub mod commands;
pub mod parser;

use crate::error::Result;
pub use parser::{parse_args, BackendKind, Command, GlobalOptions, ParsedCli};

/// Parse and execute CLI arguments (excluding `argv[0]`), returning formatted stdout text.
pub fn run<I, S>(args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let parsed = parse_args(args)?;
    commands::execute(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn parse_classic_scewin_export_and_case_insensitivity() {
        let parsed = parse_args([
            "/O",
            "/S",
            "/tmp/nvram.txt",
            "/H",
            "/tmp/hiidump.bin",
            "/LANG",
            "x-AMI",
            "--efivars-dir",
            "/tmp/efivars",
        ])
        .unwrap();

        assert_eq!(parsed.global.preferred_lang(), "x-AMI");
        assert_eq!(
            parsed.global.efivars_dir,
            Some(PathBuf::from("/tmp/efivars"))
        );
        assert_eq!(
            parsed.command,
            Command::Export {
                hii_file: Some(PathBuf::from("/tmp/hiidump.bin")),
                out_file: Some(PathBuf::from("/tmp/nvram.txt")),
                var: None,
            }
        );
    }

    #[test]
    fn parse_classic_scewin_import_defaults_to_dry_run() {
        let dry = parse_args(["/i", "/s", "nvram.txt"]).unwrap();
        assert!(dry.global.mutating_dry_run());
        assert_eq!(
            dry.command,
            Command::Import {
                script_file: PathBuf::from("nvram.txt"),
                hii_file: None,
                var: None,
            }
        );

        let applied = parse_args(["/i", "/s", "nvram.txt", "--apply"]).unwrap();
        assert!(!applied.global.mutating_dry_run());

        // --dry-run always overrides --apply
        let forced_dry = parse_args(["/i", "/s", "nvram.txt", "--apply", "--dry-run"]).unwrap();
        assert!(forced_dry.global.mutating_dry_run());
    }

    #[test]
    fn parse_classic_scewin_modify_single() {
        let parsed = parse_args([
            "/i",
            "/ms",
            "Enhanced C-states",
            "/qv",
            "0x0",
            "/h",
            "hiidump.bin",
            "--apply",
            "--backup-dir",
            "/tmp/bak",
        ])
        .unwrap();

        assert!(!parsed.global.mutating_dry_run());
        assert_eq!(parsed.global.backup_dir, Some(PathBuf::from("/tmp/bak")));
        assert_eq!(
            parsed.command,
            Command::Set {
                question: "Enhanced C-states".to_string(),
                value: "0x0".to_string(),
                hii_file: Some(PathBuf::from("hiidump.bin")),
                script_file: None,
                var: None,
            }
        );
    }

    #[test]
    fn parse_modern_subcommands_with_global_flags_anywhere() {
        let parsed = parse_args([
            "--efivars-dir",
            "/mock/efi",
            "inspect-hii",
            "/mock/hii.bin",
            "--search",
            "C-states",
            "--lang=en-US",
        ])
        .unwrap();

        assert_eq!(parsed.global.efivars_dir, Some(PathBuf::from("/mock/efi")));
        assert_eq!(parsed.global.preferred_lang(), "en-US");
        assert_eq!(
            parsed.command,
            Command::InspectHii {
                hii_file: PathBuf::from("/mock/hii.bin"),
                search: Some("C-states".to_string()),
            }
        );

        let backup = parse_args([
            "backup",
            "--out",
            "/tmp/b",
            "--var",
            "Setup-ec87d643-eba4-4bb5-a1e5-3f3e36b20da9",
            "--var",
            "CpuSetup-b08f97ff-e6e8-4193-a997-5e9e9b0adb32",
        ])
        .unwrap();
        assert_eq!(
            backup.command,
            Command::Backup {
                out_dir: PathBuf::from("/tmp/b"),
                vars: vec![
                    "Setup-ec87d643-eba4-4bb5-a1e5-3f3e36b20da9".to_string(),
                    "CpuSetup-b08f97ff-e6e8-4193-a997-5e9e9b0adb32".to_string(),
                ],
            }
        );
    }

    #[test]
    fn parse_rejects_conflicting_or_missing_arguments() {
        assert!(parse_args(["/o", "/i", "/s", "nvram.txt"]).is_err());
        assert!(parse_args(["/i"]).is_err());
        assert!(parse_args(["/i", "/ms", "Q"]).is_err());
        assert!(parse_args(["--unknown-flag"]).is_err());
        assert!(parse_args(["unknown-cmd"]).is_err());
        assert!(parse_args(["--backend", "bogus", "doctor"]).is_err());
    }

    #[test]
    fn help_and_version_run_cleanly() {
        let h = run(["--help"]).unwrap();
        assert!(h.contains("CLASSIC SCEWIN MODE"));
        assert!(h.contains("MODERN LINUX SUBCOMMANDS"));

        let v = run(["--version"]).unwrap();
        assert!(v.contains("scewin-linux"));
    }
}
