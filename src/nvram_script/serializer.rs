//! Serializer for AMI SCEWIN `nvram.txt` scripts.

use crate::nvram_script::{NvramScript, QuestionValue, ScriptQuestion, StringEncoding};
use std::fmt::Write;

/// Serializes an [`NvramScript`] into clean, SCEWIN-compatible `nvram.txt` text
/// that round-trips cleanly through [`crate::nvram_script::parse_nvram_script`].
pub fn serialize_nvram_script(script: &NvramScript) -> String {
    let mut out = String::new();
    let mut has_header = false;

    for comment in &script.header_comments {
        for line in comment.replace("\r\n", "\n").split('\n') {
            let _ = writeln!(out, "// {}", line.trim_end_matches('\r'));
        }
        has_header = true;
    }

    if let Some(crc) = script.hii_crc32 {
        let _ = writeln!(out, "HIICrc32        = {:08X}", crc);
        has_header = true;
    }

    if let Some(vs) = &script.default_varstore {
        let _ = writeln!(
            out,
            "// VarStore: {} ({})",
            vs.name,
            vs.guid.to_canonical_string().to_uppercase()
        );
        has_header = true;
    }

    if has_header && !script.questions.is_empty() {
        out.push('\n');
    }

    for (idx, q) in script.questions.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        serialize_question(&mut out, q);
    }

    out
}

fn escape_line_text(s: &str, escape_comment: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => out.push_str("\\\\"),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            '/' if escape_comment && i + 1 < chars.len() && chars[i + 1] == '/' => {
                out.push_str("\\/");
                i += 1;
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}

fn escape_quoted_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\r' => out.push_str("\\r"),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out
}

fn serialize_question(out: &mut String, q: &ScriptQuestion) {
    let _ = writeln!(
        out,
        "Setup Question  = {}",
        escape_line_text(&q.setup_question, false)
    );

    if let Some(help) = &q.help_string {
        if !help.is_empty() {
            let _ = writeln!(out, "Help String     = {}", escape_line_text(help, false));
        }
    }

    if let Some(map) = &q.map_string {
        if !map.is_empty() {
            let _ = writeln!(out, "Map String      = {}", escape_line_text(map, true));
        }
    }

    if let Some(vs) = &q.varstore {
        let _ = writeln!(out, "VarStore        = {}", vs);
    }

    if let Some(StringEncoding::Utf16Le) = q.text_encoding {
        let _ = writeln!(out, "Encoding        = UTF-16LE");
    }

    if let Some(token) = q.token {
        let _ = writeln!(
            out,
            "Token           = {:X} // Do NOT change this line",
            token
        );
    }

    let _ = writeln!(out, "Offset          = {:02X}", q.offset);
    let _ = writeln!(out, "Width           = {:02X}", q.width);

    if let Some(def) = &q.bios_default {
        if !def.is_empty() {
            let _ = writeln!(out, "BIOS Default    = {}", escape_line_text(def, true));
        }
    }

    let hex_digits = q.width.saturating_mul(2).clamp(2, 16);

    match &q.value {
        QuestionValue::Options(opts) => {
            if opts.is_empty() {
                let _ = writeln!(out, "Options         =");
            } else {
                for (i, opt) in opts.iter().enumerate() {
                    let label = escape_line_text(&opt.label, true);
                    let entry = format!("[{:0width$X}]{}", opt.value, label, width = hex_digits);
                    if i == 0 {
                        let prefix = if opt.selected { "*" } else { "" };
                        let _ = writeln!(
                            out,
                            "Options         = {}{} // Move \"*\" to the desired Option",
                            prefix, entry
                        );
                    } else if opt.selected {
                        let _ = writeln!(out, "                 *{}", entry);
                    } else {
                        let _ = writeln!(out, "                  {}", entry);
                    }
                }
            }
        }
        QuestionValue::Numeric(val) => {
            let _ = writeln!(
                out,
                "Value           = <{:0width$X}>",
                val,
                width = hex_digits
            );
        }
        QuestionValue::Text(s) => {
            let escaped = escape_quoted_text(s);
            let _ = writeln!(out, "Value           = \"{}\"", escaped);
        }
        QuestionValue::RawBytes(bytes) => {
            if q.width <= 8 {
                out.push_str("Value           = raw<");
            } else {
                out.push_str("Value           = <");
            }
            for b in bytes {
                let _ = write!(out, "{:02X}", b);
            }
            out.push_str(">\n");
        }
    }
}
