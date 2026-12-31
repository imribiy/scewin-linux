//! Serializer for AMI SCEWIN `nvram.txt` scripts.

use crate::nvram_script::{NvramScript, QuestionValue, ScriptQuestion};
use std::fmt::Write;

/// Serializes an [`NvramScript`] into clean, SCEWIN-compatible `nvram.txt` text
/// that round-trips cleanly through [`crate::nvram_script::parse_nvram_script`].
pub fn serialize_nvram_script(script: &NvramScript) -> String {
    let mut out = String::new();
    let mut has_header = false;

    for comment in &script.header_comments {
        let _ = writeln!(out, "// {}", comment);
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

fn serialize_question(out: &mut String, q: &ScriptQuestion) {
    let _ = writeln!(out, "Setup Question  = {}", q.setup_question);

    if let Some(help) = &q.help_string {
        if !help.is_empty() {
            let _ = writeln!(out, "Help String     = {}", help);
        }
    }

    if let Some(map) = &q.map_string {
        if !map.is_empty() {
            let _ = writeln!(out, "Map String      = {}", map);
        }
    }

    if let Some(vs) = &q.varstore {
        let _ = writeln!(out, "VarStore        = {}", vs);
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
            let _ = writeln!(out, "BIOS Default    = {}", def);
        }
    }

    let hex_digits = (q.width * 2).max(2);

    match &q.value {
        QuestionValue::Options(opts) => {
            if opts.is_empty() {
                let _ = writeln!(out, "Options         =");
            } else {
                for (i, opt) in opts.iter().enumerate() {
                    let entry =
                        format!("[{:0width$X}]{}", opt.value, opt.label, width = hex_digits);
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
            let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
            let _ = writeln!(out, "Value           = \"{}\"", escaped);
        }
        QuestionValue::RawBytes(bytes) => {
            out.push_str("Value           = <");
            for b in bytes {
                let _ = write!(out, "{:02X}", b);
            }
            out.push_str(">\n");
        }
    }
}
