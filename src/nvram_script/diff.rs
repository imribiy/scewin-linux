//! Diffing utilities for comparing `NvramScript`s against each other or live `EfiVariable` data.

use crate::error::Result;
use crate::nvram_script::{NvramScript, QuestionValue, ScriptQuestion, SettingChange};
use crate::types::{EfiVariable, EfiVariableId};

/// Computes all setting changes between an `old` and `new` [`NvramScript`].
///
/// Questions are matched by `(effective_varstore, offset, width)` (preferring matching
/// `token` and `setup_question` when multiple candidates exist). Only questions whose
/// encoded little-endian bytes differ are returned.
pub fn diff_scripts(old: &NvramScript, new: &NvramScript) -> Result<Vec<SettingChange>> {
    let mut changes = Vec::new();

    for new_q in &new.questions {
        let new_vs = effective_varstore(new_q, new);
        let Some(old_q) = find_matching_question(old, new_q, new_vs) else {
            continue;
        };

        let old_bytes = old_q.to_le_bytes()?;
        let new_bytes = new_q.to_le_bytes()?;
        if old_bytes != new_bytes {
            let varstore = new_vs
                .cloned()
                .or_else(|| effective_varstore(old_q, old).cloned());
            changes.push(SettingChange {
                question: new_q.setup_question.clone(),
                token: new_q.token.or(old_q.token),
                varstore,
                offset: new_q.offset,
                width: new_q.width,
                old_bytes,
                new_bytes,
                old_display: old_q.display_value(),
                new_display: new_q.display_value(),
            });
        }
    }

    Ok(changes)
}

/// Computes all setting changes needed to apply `script` onto an existing [`EfiVariable`].
///
/// Questions explicitly targeting a different `EfiVariableId` (via question `varstore` or
/// `script.default_varstore`) are skipped. Every matching question is bounds-checked against
/// `var.data`.
pub fn diff_script_against_var(
    script: &NvramScript,
    var: &EfiVariable,
) -> Result<Vec<SettingChange>> {
    let mut changes = Vec::new();

    for q in &script.questions {
        if let Some(target_vs) = effective_varstore(q, script) {
            if target_vs != &var.id {
                continue;
            }
        }

        let old_bytes = var.read_bytes(q.offset, q.width)?.to_vec();
        let new_bytes = q.to_le_bytes()?;

        if old_bytes != new_bytes {
            let old_display = format_bytes_for_question(q, &old_bytes);
            changes.push(SettingChange {
                question: q.setup_question.clone(),
                token: q.token,
                varstore: Some(var.id.clone()),
                offset: q.offset,
                width: q.width,
                old_bytes,
                new_bytes,
                old_display,
                new_display: q.display_value(),
            });
        }
    }

    Ok(changes)
}

fn effective_varstore<'a>(
    q: &'a ScriptQuestion,
    script: &'a NvramScript,
) -> Option<&'a EfiVariableId> {
    q.varstore.as_ref().or(script.default_varstore.as_ref())
}

fn find_matching_question<'a>(
    old: &'a NvramScript,
    new_q: &ScriptQuestion,
    new_vs: Option<&EfiVariableId>,
) -> Option<&'a ScriptQuestion> {
    // 1. Exact match on varstore, offset, width, token, and name.
    if let Some(found) = old.questions.iter().find(|oq| {
        effective_varstore(oq, old) == new_vs
            && oq.offset == new_q.offset
            && oq.width == new_q.width
            && oq.token == new_q.token
            && oq.setup_question == new_q.setup_question
    }) {
        return Some(found);
    }

    // 2. Match on varstore, offset, width, and name.
    if let Some(found) = old.questions.iter().find(|oq| {
        effective_varstore(oq, old) == new_vs
            && oq.offset == new_q.offset
            && oq.width == new_q.width
            && oq.setup_question == new_q.setup_question
    }) {
        return Some(found);
    }

    // 3. Fallback: match on varstore, offset, and width.
    old.questions.iter().find(|oq| {
        effective_varstore(oq, old) == new_vs
            && oq.offset == new_q.offset
            && oq.width == new_q.width
    })
}

fn format_bytes_for_question(q: &ScriptQuestion, bytes: &[u8]) -> String {
    let hex_digits = q.width.saturating_mul(2).clamp(2, 16);
    match &q.value {
        QuestionValue::Options(opts) => {
            if let Some(val) = decode_uint_le(bytes) {
                if let Some(opt) = opts.iter().find(|o| o.value == val) {
                    return format!("[{:0width$X}]{}", opt.value, opt.label, width = hex_digits);
                }
                return format!("[{:0width$X}]<unknown>", val, width = hex_digits);
            }
            format_hex_blob(bytes)
        }
        QuestionValue::Numeric(_) => {
            if let Some(val) = decode_uint_le(bytes) {
                format!("<{:0width$X}>", val, width = hex_digits)
            } else {
                format_hex_blob(bytes)
            }
        }
        QuestionValue::Text(_) => {
            if q.text_encoding == Some(crate::nvram_script::StringEncoding::Utf16Le)
                && bytes.len() >= 2
                && bytes.len().is_multiple_of(2)
            {
                let mut units = Vec::with_capacity(bytes.len() / 2);
                for pair in bytes.as_chunks::<2>().0 {
                    let code = u16::from_le_bytes(*pair);
                    if code == 0 {
                        break;
                    }
                    units.push(code);
                }
                return format!("\"{}\"", String::from_utf16_lossy(&units));
            }
            let trimmed = match bytes.iter().position(|&b| b == 0) {
                Some(end) => &bytes[..end],
                None => bytes,
            };
            format!("\"{}\"", String::from_utf8_lossy(trimmed))
        }
        QuestionValue::RawBytes(_) => format_hex_blob(bytes),
    }
}

fn decode_uint_le(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() || bytes.len() > 8 {
        return None;
    }
    let mut buf = [0u8; 8];
    buf[..bytes.len()].copy_from_slice(bytes);
    Some(u64::from_le_bytes(buf))
}

fn format_hex_blob(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2 + 2);
    s.push('<');
    for b in bytes {
        s.push_str(&format!("{:02X}", b));
    }
    s.push('>');
    s
}
