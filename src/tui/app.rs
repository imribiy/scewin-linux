//! Minimal TUI state machine with only two options: Export NVRAM and Import NVRAM.

use crate::backend::native::{apply_import, export_to_script, plan_import, ImportPlan};
use crate::efivarfs::{unique_backup_dir, EfivarfsStatus, SysEfivarfsStore, DEFAULT_EFIVARS_DIR};
use crate::error::{Result, SceError};
use crate::hii::{
    load_live_hiidb, parse_hii_package_list, scan_hii_packages, HiiDatabase, DEFAULT_DEV_MEM,
};
use crate::nvram_script::{parse_nvram_script, serialize_nvram_script};
use crate::tui::terminal::InputEvent;
use crate::types::{EfiVariableId, WritePolicy};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Initial configuration for launching the interactive TUI.
#[derive(Debug, Clone)]
pub struct TuiConfig {
    pub efivars_dir: PathBuf,
    pub hii_path: String,
    pub script_path: String,
    pub var_override: String,
    pub backup_dir: String,
    pub lang: String,
    pub write_policy: WritePolicy,
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self {
            efivars_dir: PathBuf::from(DEFAULT_EFIVARS_DIR),
            hii_path: String::new(),
            script_path: "nvram.txt".to_string(),
            var_override: String::new(),
            backup_dir: "./scewin-backups".to_string(),
            lang: "en-US".to_string(),
            write_policy: WritePolicy::Apply,
        }
    }
}

/// The only clickable/selectable buttons in the minimal TUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonId {
    Export,
    Import,
    ConfirmImport,
    CancelImport,
}

/// Screen-space hitbox (1-based terminal coordinates matching SGR mouse).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ButtonRect {
    pub id: ButtonId,
    pub x: u16,
    pub y: u16,
    pub width: u16,
}

/// Hitboxes produced by `render_frame` for mouse clicks.
#[derive(Debug, Clone, Default)]
pub struct LayoutHitMap {
    pub buttons: Vec<ButtonRect>,
}

impl LayoutHitMap {
    pub fn button_at(&self, col: u16, row: u16) -> Option<ButtonId> {
        self.buttons
            .iter()
            .find(|b| row == b.y && col >= b.x && col < b.x.saturating_add(b.width))
            .map(|b| b.id)
    }
}

/// Severity/style for status messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Info,
    Success,
    Warn,
    Error,
}

/// Pending import awaiting 1-click confirmation.
#[derive(Debug, Clone)]
pub struct PendingImport {
    pub plan: ImportPlan,
    pub backup_dir: PathBuf,
}

/// Minimal TUI application state.
pub struct TuiApp {
    pub config: TuiConfig,
    pub selected: ButtonId,
    pub status: EfivarfsStatus,
    pub status_kind: StatusKind,
    pub status_lines: Vec<String>,
    pub pending_import: Option<PendingImport>,
    pub last_backup_dir: Option<PathBuf>,
    pub should_quit: bool,
    pub last_hit_map: LayoutHitMap,
}

impl TuiApp {
    pub fn new(config: TuiConfig) -> Self {
        let store = SysEfivarfsStore::new(&config.efivars_dir);
        let status = store.doctor_check();
        let script_name = config.script_path.clone();
        let mode_note = match config.write_policy {
            WritePolicy::ReadOnly => " [READ-ONLY]",
            WritePolicy::DryRun => " [DRY-RUN]",
            WritePolicy::Apply => "",
        };

        Self {
            config,
            selected: ButtonId::Export,
            status,
            status_kind: StatusKind::Info,
            status_lines: vec![format!("Ready (script: {}){}", script_name, mode_note)],
            pending_import: None,
            last_backup_dir: None,
            should_quit: false,
            last_hit_map: LayoutHitMap::default(),
        }
    }

    pub fn set_hit_map(&mut self, hit_map: LayoutHitMap) {
        self.last_hit_map = hit_map;
    }

    pub fn handle_event(&mut self, event: InputEvent) {
        match event {
            InputEvent::Ctrl('c') | InputEvent::Ctrl('q') => {
                self.should_quit = true;
                return;
            }
            InputEvent::MouseClick { col, row } => {
                if let Some(btn) = self.last_hit_map.button_at(col, row) {
                    self.selected = btn;
                    self.activate_button(btn);
                }
                return;
            }
            _ => {}
        }

        // Confirmation mode
        if self.pending_import.is_some() {
            match event {
                InputEvent::Esc | InputEvent::Char('n') | InputEvent::Char('N') => {
                    self.cancel_import();
                }
                InputEvent::Char('y') | InputEvent::Char('Y') => {
                    self.confirm_import();
                }
                InputEvent::Up
                | InputEvent::Down
                | InputEvent::Left
                | InputEvent::Right
                | InputEvent::Tab
                | InputEvent::BackTab => {
                    self.selected = match self.selected {
                        ButtonId::ConfirmImport => ButtonId::CancelImport,
                        _ => ButtonId::ConfirmImport,
                    };
                }
                InputEvent::Enter | InputEvent::Char(' ') => match self.selected {
                    ButtonId::ConfirmImport => self.confirm_import(),
                    _ => self.cancel_import(),
                },
                _ => {}
            }
            return;
        }

        // Main 2-button mode
        match event {
            InputEvent::Esc | InputEvent::Char('q') | InputEvent::Char('Q') => {
                self.should_quit = true;
            }
            InputEvent::Up
            | InputEvent::Down
            | InputEvent::Left
            | InputEvent::Right
            | InputEvent::Tab
            | InputEvent::BackTab => {
                self.selected = match self.selected {
                    ButtonId::Export => ButtonId::Import,
                    _ => ButtonId::Export,
                };
            }
            InputEvent::Enter | InputEvent::Char(' ') => {
                self.activate_button(self.selected);
            }
            InputEvent::Char('1') | InputEvent::Char('e') | InputEvent::Char('E') => {
                self.selected = ButtonId::Export;
                self.action_export();
            }
            InputEvent::Char('2') | InputEvent::Char('i') | InputEvent::Char('I') => {
                self.selected = ButtonId::Import;
                self.action_import_request();
            }
            _ => {}
        }
    }

    pub fn activate_button(&mut self, id: ButtonId) {
        match id {
            ButtonId::Export => {
                self.pending_import = None;
                self.action_export();
            }
            ButtonId::Import => {
                self.pending_import = None;
                self.action_import_request();
            }
            ButtonId::ConfirmImport => self.confirm_import(),
            ButtonId::CancelImport => self.cancel_import(),
        }
    }

    fn set_status(&mut self, kind: StatusKind, lines: Vec<String>) {
        self.status_kind = kind;
        self.status_lines = lines;
    }

    fn parse_var_override(&self) -> Result<Option<EfiVariableId>> {
        let trimmed = self.config.var_override.trim();
        if trimmed.is_empty() {
            Ok(None)
        } else {
            Ok(Some(EfiVariableId::from_str(trimmed)?))
        }
    }

    fn resolve_hii_path(&self) -> Option<PathBuf> {
        let trimmed = self.config.hii_path.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
        let default_hii = PathBuf::from("hiidump.bin");
        if default_hii.is_file() {
            return Some(default_hii);
        }
        None
    }

    fn load_hii(&self, required: bool) -> Result<Option<HiiDatabase>> {
        if let Some(path) = self.resolve_hii_path() {
            let bytes = fs::read(&path).map_err(|e| SceError::io(&path, e))?;
            let db = match parse_hii_package_list(&bytes, &self.config.lang) {
                Ok(db) if !db.questions.is_empty() => db,
                _ => scan_hii_packages(&bytes, &self.config.lang)?,
            };
            if required && db.questions.is_empty() {
                return Err(SceError::HiiParse {
                    offset: 0,
                    message: format!("No UEFI HII questions found in '{}'", path.display()),
                });
            }
            return Ok(Some(db));
        }

        // Automatically discover live HiiDB from efivarfs + /dev/mem when no hiidump.bin is provided
        let store = SysEfivarfsStore::new(&self.config.efivars_dir);
        match load_live_hiidb(&store, Path::new(DEFAULT_DEV_MEM), &self.config.lang) {
            Ok(db) => Ok(Some(db)),
            Err(e) => {
                if required {
                    Err(e)
                } else {
                    Ok(None)
                }
            }
        }
    }

    fn action_export(&mut self) {
        match self.run_export() {
            Ok((script_path, count)) => {
                self.set_status(
                    StatusKind::Success,
                    vec![format!(
                        "Exported {} setting(s) to {}",
                        count,
                        script_path.display()
                    )],
                );
            }
            Err(e) => {
                self.set_status(StatusKind::Error, vec![format!("Export failed: {}", e)]);
            }
        }
    }

    fn run_export(&self) -> Result<(PathBuf, usize)> {
        let hii = self
            .load_hii(true)?
            .ok_or_else(|| SceError::CliError("Missing HII database".to_string()))?;
        let var_filter = self.parse_var_override()?;
        let script_path = PathBuf::from(self.config.script_path.trim());
        let store = SysEfivarfsStore::new(&self.config.efivars_dir);
        let script = export_to_script(&store, &hii, var_filter.as_ref())?;
        let serialized = serialize_nvram_script(&script);

        if let Some(parent) = script_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| SceError::io(parent, e))?;
            }
        }
        fs::write(&script_path, &serialized).map_err(|e| SceError::io(&script_path, e))?;
        Ok((script_path, script.questions.len()))
    }

    fn action_import_request(&mut self) {
        let script_path = PathBuf::from(self.config.script_path.trim());
        let text = match fs::read_to_string(&script_path) {
            Ok(t) => t,
            Err(e) => {
                self.set_status(
                    StatusKind::Error,
                    vec![format!("Cannot read '{}': {}", script_path.display(), e)],
                );
                return;
            }
        };

        let script = match parse_nvram_script(&text) {
            Ok(s) => s,
            Err(e) => {
                self.set_status(StatusKind::Error, vec![format!("Invalid script: {}", e)]);
                return;
            }
        };

        let var_override = match self.parse_var_override() {
            Ok(v) => v,
            Err(e) => {
                self.set_status(StatusKind::Error, vec![format!("Invalid var: {}", e)]);
                return;
            }
        };

        let hii = match self.load_hii(false) {
            Ok(h) => h,
            Err(e) => {
                self.set_status(StatusKind::Error, vec![format!("HII load error: {}", e)]);
                return;
            }
        };

        let store = SysEfivarfsStore::new(&self.config.efivars_dir);
        let plan = match plan_import(&store, &script, var_override.as_ref(), hii.as_ref()) {
            Ok(p) => p,
            Err(e) => {
                self.set_status(StatusKind::Error, vec![format!("Import failed: {}", e)]);
                return;
            }
        };

        if plan.changes.is_empty() {
            self.set_status(
                StatusKind::Success,
                vec!["No changes to apply: NVRAM already matches script.".to_string()],
            );
            return;
        }

        // Enforce read-only / dry-run policy: preview changes but never enter write confirmation.
        if !self.config.write_policy.allows_writes() {
            let tag = match self.config.write_policy {
                WritePolicy::ReadOnly => "[READ-ONLY]",
                WritePolicy::DryRun => "[DRY-RUN]",
                WritePolicy::Apply => "",
            };
            let mut lines = vec![format!(
                "{} {} pending change(s) across {} UEFI variable(s) (writes disabled):",
                tag,
                plan.changes.len(),
                plan.patches_by_var.len()
            )];
            for ch in &plan.changes {
                lines.push(format!(
                    "  * {}: {} -> {}",
                    ch.question, ch.old_display, ch.new_display
                ));
            }
            self.set_status(StatusKind::Info, lines);
            self.pending_import = None;
            return;
        }

        let backup_base = PathBuf::from(self.config.backup_dir.trim());
        let backup_dir = unique_backup_dir(&backup_base, "tui");
        let mut lines = vec![format!(
            "Apply {} change(s) to {} UEFI variable(s)? (backup -> {})",
            plan.changes.len(),
            plan.patches_by_var.len(),
            backup_dir.display()
        )];
        for ch in &plan.changes {
            lines.push(format!(
                "  * {}: {} -> {}",
                ch.question, ch.old_display, ch.new_display
            ));
        }

        self.set_status(StatusKind::Warn, lines);
        self.pending_import = Some(PendingImport { plan, backup_dir });
        // Default selection MUST be CancelImport for safety.
        self.selected = ButtonId::CancelImport;
    }

    fn confirm_import(&mut self) {
        let Some(pending) = self.pending_import.take() else {
            return;
        };
        self.selected = ButtonId::Import;

        // Defense-in-depth: never write if write policy forbids writes.
        if !self.config.write_policy.allows_writes() {
            self.set_status(
                StatusKind::Warn,
                vec!["Write blocked: TUI is running in read-only/dry-run mode.".to_string()],
            );
            return;
        }

        let store = SysEfivarfsStore::new(&self.config.efivars_dir);

        match apply_import(&store, &pending.plan, Some(&pending.backup_dir), false) {
            Ok(report) => {
                let mut lines = vec![format!(
                    "Imported {} change(s) across {} UEFI variable(s).",
                    report.applied_changes.len(),
                    report.touched_vars.len()
                )];
                if let Some(dir) = report.backup_dir {
                    lines.push(format!("Backup saved to: {}", dir.display()));
                    self.last_backup_dir = Some(dir);
                }
                self.status = store.doctor_check();
                self.set_status(StatusKind::Success, lines);
            }
            Err(e) => {
                self.set_status(StatusKind::Error, vec![format!("Import failed: {}", e)]);
            }
        }
    }

    fn cancel_import(&mut self) {
        self.pending_import = None;
        self.selected = ButtonId::Import;
        self.set_status(StatusKind::Info, vec!["Import cancelled.".to_string()]);
    }
}
