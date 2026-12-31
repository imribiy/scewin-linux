//! Minimal, centered 2-option TUI renderer ("Export NVRAM" and "Import NVRAM").

use crate::tui::app::{ButtonId, ButtonRect, LayoutHitMap, StatusKind, TuiApp};
use std::fmt::Write as _;

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const FG_WHITE: &str = "\x1b[97m";
const FG_CYAN: &str = "\x1b[96m";
const FG_GREEN: &str = "\x1b[92m";
const FG_YELLOW: &str = "\x1b[93m";
const FG_RED: &str = "\x1b[91m";
const FG_GRAY: &str = "\x1b[90m";
const BTN_EXPORT_FOCUSED: &str = "\x1b[48;5;30m\x1b[97m\x1b[1m";
const BTN_IMPORT_FOCUSED: &str = "\x1b[48;5;28m\x1b[97m\x1b[1m";
const BTN_CANCEL_FOCUSED: &str = "\x1b[48;5;124m\x1b[97m\x1b[1m";

/// Render the minimal 2-option screen and return `(ansi_frame, hit_map)`.
pub fn render_frame(app: &TuiApp, width: u16, height: u16) -> (String, LayoutHitMap) {
    let w = width.max(44) as usize;
    let h = height.max(14) as usize;
    let mut out = String::with_capacity(w * h + 512);
    let mut hit_map = LayoutHitMap::default();

    // Clear screen & home cursor.
    out.push_str("\x1b[2J\x1b[H\x1b[0m");

    let box_w = w.min(68);
    let left_col = (w.saturating_sub(box_w)) / 2 + 1; // 1-based terminal column
    let inner_w = box_w.saturating_sub(2);

    let max_status_rows = h.saturating_sub(11).clamp(1, 20);
    let wrapped_status = wrap_lines(
        &app.status_lines,
        inner_w.saturating_sub(4),
        max_status_rows,
    );
    let status_rows = wrapped_status.len().clamp(1, max_status_rows);
    // Box height: top border (1) + title (1) + badge (1) + blank (1)
    // + 2 buttons (2) + blank (1) + status lines + bottom border (1)
    let box_h = 8 + status_rows;
    let top_row = (h.saturating_sub(box_h + 2)) / 2 + 1;

    // Top border
    goto(&mut out, top_row, left_col);
    out.push_str(FG_CYAN);
    out.push('╭');
    for _ in 0..inner_w {
        out.push('─');
    }
    out.push('╮');
    out.push_str(RESET);

    // Title
    draw_centered_line(
        &mut out,
        top_row + 1,
        left_col,
        inner_w,
        "SCEWIN Linux",
        &format!("{}{}", BOLD, FG_WHITE),
    );

    // Status badge
    let (badge_style, badge) = if !app.config.write_policy.allows_writes() {
        let mode = match app.config.write_policy {
            crate::types::WritePolicy::ReadOnly => "READ-ONLY",
            crate::types::WritePolicy::DryRun => "DRY-RUN",
            crate::types::WritePolicy::Apply => "RW",
        };
        (
            FG_YELLOW,
            format!("{} • {} UEFI vars", mode, app.status.var_count),
        )
    } else if app.status.writable {
        (FG_GREEN, format!("RW • {} UEFI vars", app.status.var_count))
    } else if app.status.readable {
        (
            FG_YELLOW,
            format!("READ-ONLY • {} UEFI vars", app.status.var_count),
        )
    } else {
        (FG_RED, "efivarfs unavailable".to_string())
    };
    draw_centered_line(
        &mut out,
        top_row + 2,
        left_col,
        inner_w,
        &badge,
        badge_style,
    );

    // Blank spacer
    draw_empty_line(&mut out, top_row + 3, left_col, inner_w);

    // Buttons (either main 2 options OR inline confirm/cancel)
    if app.pending_import.is_some() {
        draw_button_line(
            &mut out,
            top_row + 4,
            left_col,
            inner_w,
            ButtonId::ConfirmImport,
            "[  Confirm Import  ]",
            app.selected == ButtonId::ConfirmImport,
            BTN_IMPORT_FOCUSED,
            FG_GREEN,
            &mut hit_map,
        );
        draw_button_line(
            &mut out,
            top_row + 5,
            left_col,
            inner_w,
            ButtonId::CancelImport,
            "[      Cancel      ]",
            app.selected == ButtonId::CancelImport,
            BTN_CANCEL_FOCUSED,
            FG_RED,
            &mut hit_map,
        );
    } else {
        draw_button_line(
            &mut out,
            top_row + 4,
            left_col,
            inner_w,
            ButtonId::Export,
            "[   Export NVRAM   ]",
            app.selected == ButtonId::Export,
            BTN_EXPORT_FOCUSED,
            FG_CYAN,
            &mut hit_map,
        );
        draw_button_line(
            &mut out,
            top_row + 5,
            left_col,
            inner_w,
            ButtonId::Import,
            "[   Import NVRAM   ]",
            app.selected == ButtonId::Import,
            BTN_IMPORT_FOCUSED,
            FG_GREEN,
            &mut hit_map,
        );
    }

    // Blank spacer
    draw_empty_line(&mut out, top_row + 6, left_col, inner_w);

    // Status message lines
    let status_color = match app.status_kind {
        StatusKind::Info => FG_GRAY,
        StatusKind::Success => FG_GREEN,
        StatusKind::Warn => FG_YELLOW,
        StatusKind::Error => FG_RED,
    };
    for i in 0..status_rows {
        let row = top_row + 7 + i;
        let line = wrapped_status.get(i).map(String::as_str).unwrap_or("");
        draw_left_line(&mut out, row, left_col, inner_w, line, status_color);
    }

    // Bottom border
    let bottom_row = top_row + 7 + status_rows;
    goto(&mut out, bottom_row, left_col);
    out.push_str(FG_CYAN);
    out.push('╰');
    for _ in 0..inner_w {
        out.push('─');
    }
    out.push('╯');
    out.push_str(RESET);

    // Minimal footer hint below the box
    let hint_row = (bottom_row + 1).min(h);
    let hint = if app.pending_import.is_some() {
        "Click or Enter to confirm  •  Esc to cancel"
    } else {
        "Click or ↑/↓ + Enter  •  q / Esc to quit"
    };
    let clipped = truncate_chars(hint, w);
    let hint_col = (w.saturating_sub(clipped.chars().count())) / 2 + 1;
    goto(&mut out, hint_row, hint_col);
    out.push_str(DIM);
    out.push_str(&clipped);
    out.push_str(RESET);

    (out, hit_map)
}

fn goto(out: &mut String, row: usize, col: usize) {
    let _ = write!(out, "\x1b[{};{}H", row, col);
}

fn draw_empty_line(out: &mut String, row: usize, left_col: usize, inner_w: usize) {
    goto(out, row, left_col);
    out.push_str(FG_CYAN);
    out.push('│');
    out.push_str(RESET);
    for _ in 0..inner_w {
        out.push(' ');
    }
    out.push_str(FG_CYAN);
    out.push('│');
    out.push_str(RESET);
}

fn draw_centered_line(
    out: &mut String,
    row: usize,
    left_col: usize,
    inner_w: usize,
    text: &str,
    style: &str,
) {
    let clipped = truncate_chars(text, inner_w.saturating_sub(2));
    let len = clipped.chars().count();
    let pad_left = inner_w.saturating_sub(len) / 2;
    let pad_right = inner_w.saturating_sub(len + pad_left);

    goto(out, row, left_col);
    out.push_str(FG_CYAN);
    out.push('│');
    out.push_str(RESET);
    for _ in 0..pad_left {
        out.push(' ');
    }
    out.push_str(style);
    out.push_str(&clipped);
    out.push_str(RESET);
    for _ in 0..pad_right {
        out.push(' ');
    }
    out.push_str(FG_CYAN);
    out.push('│');
    out.push_str(RESET);
}

fn draw_left_line(
    out: &mut String,
    row: usize,
    left_col: usize,
    inner_w: usize,
    text: &str,
    style: &str,
) {
    let max_text = inner_w.saturating_sub(4);
    let clipped = truncate_chars(text, max_text);
    let pad = inner_w.saturating_sub(2 + clipped.chars().count());

    goto(out, row, left_col);
    out.push_str(FG_CYAN);
    out.push('│');
    out.push_str(RESET);
    out.push_str("  ");
    out.push_str(style);
    out.push_str(&clipped);
    out.push_str(RESET);
    for _ in 0..pad {
        out.push(' ');
    }
    out.push_str(FG_CYAN);
    out.push('│');
    out.push_str(RESET);
}

#[allow(clippy::too_many_arguments)]
fn draw_button_line(
    out: &mut String,
    row: usize,
    left_col: usize,
    inner_w: usize,
    id: ButtonId,
    label: &str,
    focused: bool,
    focused_style: &str,
    normal_color: &str,
    hit_map: &mut LayoutHitMap,
) {
    let btn_w = label.chars().count();
    let pad_left = inner_w.saturating_sub(btn_w) / 2;
    let pad_right = inner_w.saturating_sub(btn_w + pad_left);

    goto(out, row, left_col);
    out.push_str(FG_CYAN);
    out.push('│');
    out.push_str(RESET);

    if focused && pad_left >= 2 {
        for _ in 0..(pad_left - 2) {
            out.push(' ');
        }
        out.push_str(FG_WHITE);
        out.push_str(BOLD);
        out.push_str("▸ ");
        out.push_str(RESET);
    } else {
        for _ in 0..pad_left {
            out.push(' ');
        }
    }

    if focused {
        out.push_str(focused_style);
    } else {
        out.push_str(normal_color);
        out.push_str(BOLD);
    }
    out.push_str(label);
    out.push_str(RESET);

    for _ in 0..pad_right {
        out.push(' ');
    }
    out.push_str(FG_CYAN);
    out.push('│');
    out.push_str(RESET);

    hit_map.buttons.push(ButtonRect {
        id,
        x: (left_col + 1 + pad_left) as u16,
        y: row as u16,
        width: btn_w as u16,
    });
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else if max_chars == 1 {
        "…".to_string()
    } else {
        let mut out: String = s.chars().take(max_chars - 1).collect();
        out.push('…');
        out
    }
}

fn wrap_lines(lines: &[String], max_width: usize, max_lines: usize) -> Vec<String> {
    if max_width == 0 || max_lines == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for line in lines {
        if out.len() >= max_lines {
            break;
        }
        if line.chars().count() <= max_width {
            out.push(line.clone());
            continue;
        }
        let mut current = String::new();
        for word in line.split_whitespace() {
            let cur_len = current.chars().count();
            let word_len = word.chars().count();
            if cur_len == 0 {
                current.push_str(&truncate_chars(word, max_width));
            } else if cur_len + 1 + word_len <= max_width {
                current.push(' ');
                current.push_str(word);
            } else {
                out.push(current);
                if out.len() >= max_lines {
                    return out;
                }
                current = truncate_chars(word, max_width);
            }
        }
        if !current.is_empty() && out.len() < max_lines {
            out.push(current);
        }
    }
    out
}
