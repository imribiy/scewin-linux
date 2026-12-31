//! Minimal zero-dependency Linux Terminal UI (TUI) for `scewin-linux`.
//!
//! Displays only two options (**Export NVRAM** and **Import NVRAM**),
//! clickable by mouse or selectable via keyboard.

pub mod app;
pub mod render;
pub mod terminal;

pub use app::{ButtonId, ButtonRect, LayoutHitMap, PendingImport, StatusKind, TuiApp, TuiConfig};
pub use render::render_frame;
pub use terminal::{
    parse_input_event, parse_input_events, terminal_size, InputEvent, TerminalGuard,
};

use crate::error::Result;
use std::io::{self, Read, Write};

/// Launch the interactive TUI event loop.
pub fn run_tui(config: TuiConfig) -> Result<()> {
    let _guard = TerminalGuard::enter()?;
    let mut app = TuiApp::new(config);
    let mut stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut buf = [0u8; 256];

    loop {
        let (cols, rows) = terminal_size();
        let (frame, hit_map) = render_frame(&app, cols, rows);
        app.set_hit_map(hit_map);

        stdout.write_all(frame.as_bytes())?;
        stdout.flush()?;

        if app.should_quit {
            break;
        }

        match stdin.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => {
                for ev in parse_input_events(&buf[..n]) {
                    let was_confirming = app.pending_import.is_some();
                    app.handle_event(ev);
                    if app.should_quit {
                        break;
                    }
                    // If this event opened the confirmation screen, stop processing
                    // any remaining batched input so the confirmation screen is rendered
                    // and flushed before accepting confirmation input.
                    if !was_confirming && app.pending_import.is_some() {
                        break;
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::efivarfs::{EfiVarStore, SysEfivarfsStore};
    use crate::hii::builder::{FormPackageBuilder, HiiPackageListBuilder, StringPackageBuilder};
    use crate::types::{efi_attrs, EfiVariable, EfiVariableId, Guid};
    use std::fs;
    use std::path::PathBuf;
    use std::str::FromStr;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_workspace(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "scewin_linux_tui_test_{}_{}_{}",
            std::process::id(),
            id,
            label
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn build_synthetic_hii(guid: Guid) -> Vec<u8> {
        let mut strs = StringPackageBuilder::new("en-US");
        let fs_title = strs.add_string("Advanced");
        let form_title = strs.add_string("Power");
        let q1_prompt = strs.add_string("Enhanced C-states");
        let q1_help = strs.add_string("Enable or disable C1E");
        let opt_dis = strs.add_string("Disabled");
        let opt_en = strs.add_string("Enabled");

        let mut form = FormPackageBuilder::new();
        form.form_set(guid, fs_title, 0)
            .varstore(guid, 1, 0x40, "Setup")
            .form(0x1000, form_title)
            .one_of(q1_prompt, q1_help, 0x0001, 1, 0x0010, 1)
            .one_of_option(opt_dis, 0, 1, false)
            .one_of_option(opt_en, 1, 1, true)
            .end()
            .end()
            .end();

        let mut list = HiiPackageListBuilder::new(guid);
        list.add_string_package(&strs).add_form_package(&form);
        list.build()
    }

    fn click_button(app: &mut TuiApp, id: ButtonId) {
        let (_frame, hit_map) = render_frame(app, 80, 24);
        let rect = hit_map
            .buttons
            .iter()
            .find(|b| b.id == id)
            .copied()
            .unwrap_or_else(|| panic!("Button {:?} not found", id));
        app.set_hit_map(hit_map);
        app.handle_event(InputEvent::MouseClick {
            col: rect.x + 1,
            row: rect.y,
        });
    }

    #[test]
    fn parse_sgr_mouse_and_keyboard_sequences() {
        assert_eq!(
            parse_input_event(b"\x1b[<0;15;8M"),
            Some(InputEvent::MouseClick { col: 15, row: 8 })
        );
        assert_eq!(parse_input_event(b"\x1b[<0;15;8m"), None);
        assert_eq!(parse_input_event(b"\x1b[A"), Some(InputEvent::Up));
        assert_eq!(parse_input_event(b"\x1b[B"), Some(InputEvent::Down));
        assert_eq!(parse_input_event(b"\r"), Some(InputEvent::Enter));
        assert_eq!(parse_input_event(b"q"), Some(InputEvent::Char('q')));
        assert_eq!(parse_input_event(b"\x1b[<0;5"), None);
    }

    #[test]
    fn render_shows_only_export_and_import_buttons() {
        let dir = temp_workspace("render");
        let efivars_dir = dir.join("efivars");
        fs::create_dir_all(&efivars_dir).unwrap();

        let app = TuiApp::new(TuiConfig {
            efivars_dir,
            ..TuiConfig::default()
        });

        let (frame, hit_map) = render_frame(&app, 80, 24);
        assert!(frame.contains("Export NVRAM"));
        assert!(frame.contains("Import NVRAM"));
        assert_eq!(hit_map.buttons.len(), 2);
        assert_eq!(hit_map.buttons[0].id, ButtonId::Export);
        assert_eq!(hit_map.buttons[1].id, ButtonId::Import);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn end_to_end_mouse_export_and_import() {
        let dir = temp_workspace("e2e");
        let efivars_dir = dir.join("efivars");
        fs::create_dir_all(&efivars_dir).unwrap();

        let guid = Guid::from_str("ec87d643-eba4-4bb5-a1e5-3f3e36b20da9").unwrap();
        let var_id = EfiVariableId::new("Setup", guid);

        let mut initial_data = vec![0u8; 0x40];
        initial_data[0x10] = 0x01; // Enabled

        let store = SysEfivarfsStore::new(&efivars_dir);
        store
            .write_var(&EfiVariable {
                id: var_id.clone(),
                attributes: efi_attrs::NON_VOLATILE
                    | efi_attrs::BOOTSERVICE_ACCESS
                    | efi_attrs::RUNTIME_ACCESS,
                data: initial_data.clone(),
            })
            .unwrap();

        let hii_path = dir.join("hiidump.bin");
        fs::write(&hii_path, build_synthetic_hii(guid)).unwrap();
        let script_path = dir.join("nvram.txt");
        let backup_dir = dir.join("backup");

        let mut app = TuiApp::new(TuiConfig {
            efivars_dir,
            hii_path: hii_path.to_string_lossy().into_owned(),
            script_path: script_path.to_string_lossy().into_owned(),
            var_override: String::new(),
            backup_dir: backup_dir.to_string_lossy().into_owned(),
            lang: "en-US".to_string(),
            write_policy: crate::types::WritePolicy::Apply,
        });

        // 1. Click Export NVRAM
        click_button(&mut app, ButtonId::Export);
        assert!(script_path.is_file());
        let exported = fs::read_to_string(&script_path).unwrap();
        assert!(exported.contains("*[01]Enabled"));

        // 2. Edit nvram.txt to Disabled
        let edited = exported
            .replace("[00]Disabled", "*[00]Disabled")
            .replace("*[01]Enabled", " [01]Enabled");
        fs::write(&script_path, edited).unwrap();

        // 3. Click Import NVRAM -> shows confirmation (defaulting to CancelImport)
        click_button(&mut app, ButtonId::Import);
        assert!(app.pending_import.is_some());
        assert_eq!(app.selected, ButtonId::CancelImport);
        assert_eq!(store.read_var(&var_id).unwrap().data, initial_data);

        // 4. Click Confirm Import -> applies change & writes unique backup
        click_button(&mut app, ButtonId::ConfirmImport);
        assert!(app.pending_import.is_none());
        assert_eq!(store.read_var(&var_id).unwrap().data[0x10], 0x00);
        let saved_backup = app.last_backup_dir.as_ref().expect("backup dir recorded");
        assert!(saved_backup.join("manifest.txt").is_file());

        let _ = fs::remove_dir_all(&dir);
    }
}
