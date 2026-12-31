//! Parser for AMI SCEWIN `nvram.txt` scripts.

use crate::error::{Result, SceError};
use crate::nvram_script::{
    decode_hex_bytes, parse_hex_u64, NvramScript, QuestionValue, ScriptOption, ScriptQuestion,
    StringEncoding,
};
use crate::types::{EfiVariableId, Guid};
use std::str::FromStr;

#[derive(Default)]
struct QuestionBuilder {
    start_line: usize,
    setup_question: String,
    help_string: Option<String>,
    map_string: Option<String>,
    token: Option<u32>,
    offset: Option<usize>,
    width: Option<usize>,
    varstore: Option<EfiVariableId>,
    bios_default: Option<String>,
    text_encoding: Option<StringEncoding>,
    options: Option<Vec<ScriptOption>>,
    raw_value: Option<(usize, String)>,
}

impl QuestionBuilder {
    fn new(start_line: usize, setup_question: String) -> Self {
        Self {
            start_line,
            setup_question,
            ..Self::default()
        }
    }

    fn build(self) -> Result<ScriptQuestion> {
        let offset = self.offset.ok_or_else(|| SceError::ScriptParse {
            line: self.start_line,
            message: format!(
                "Question '{}' is missing required 'Offset' field",
                self.setup_question
            ),
        })?;
        let width = self.width.ok_or_else(|| SceError::ScriptParse {
            line: self.start_line,
            message: format!(
                "Question '{}' is missing required 'Width' field",
                self.setup_question
            ),
        })?;

        let value = match (self.options, self.raw_value) {
            (Some(opts), None) => QuestionValue::Options(opts),
            (None, Some((val_line, raw))) => parse_value_field(&raw, width, val_line)?,
            (Some(_), Some((val_line, _))) => {
                return Err(SceError::ScriptParse {
                    line: val_line,
                    message: format!(
                        "Question '{}' cannot specify both 'Options' and 'Value'",
                        self.setup_question
                    ),
                });
            }
            (None, None) => {
                return Err(SceError::ScriptParse {
                    line: self.start_line,
                    message: format!(
                        "Question '{}' is missing 'Options' or 'Value'",
                        self.setup_question
                    ),
                });
            }
        };

        Ok(ScriptQuestion {
            setup_question: self.setup_question,
            help_string: self.help_string,
            map_string: self.map_string,
            token: self.token,
            offset,
            width,
            varstore: self.varstore,
            bios_default: self.bios_default,
            text_encoding: self.text_encoding,
            value,
        })
    }
}

/// Parses an AMI SCEWIN `nvram.txt` script into a structured [`NvramScript`].
///
/// Handles both LF and CRLF line endings, inline `//` comments, multi-line `Options`
/// blocks, numeric `<HEX>` / `0xHEX` / bare hex values, quoted/raw text values,
/// and optional `VarStore` metadata.
pub fn parse_nvram_script(input: &str) -> Result<NvramScript> {
    let mut script = NvramScript::default();
    let mut current: Option<QuestionBuilder> = None;
    let mut in_options = false;
    let mut seen_question = false;

    for (idx, raw_line) in input.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();

        // Blank line terminates the current question block.
        if trimmed.is_empty() {
            if let Some(builder) = current.take() {
                script.questions.push(builder.build()?);
            }
            in_options = false;
            continue;
        }

        // Full-line comment.
        if let Some(comment_body) = trimmed.strip_prefix("//") {
            let comment = comment_body.trim();
            if !seen_question && current.is_none() {
                if let Some(vs) = try_parse_varstore_comment(comment) {
                    script.default_varstore = Some(vs);
                } else {
                    script.header_comments.push(comment.to_string());
                }
            }
            continue;
        }

        // Continuation line for multi-line `Options` list.
        if in_options && (trimmed.starts_with('[') || trimmed.starts_with('*')) {
            if let Some(builder) = current.as_mut() {
                let opt = parse_option_line(trimmed, line_no)?;
                builder.options.get_or_insert_with(Vec::new).push(opt);
                continue;
            }
        }

        // Otherwise, expect `Key = Value`.
        let (key_raw, val_raw) = trimmed
            .split_once('=')
            .ok_or_else(|| SceError::ScriptParse {
                line: line_no,
                message: format!("Expected 'Key = Value' pair, got '{}'", trimmed),
            })?;
        let key = key_raw.trim();
        let val = val_raw.trim();

        if key.eq_ignore_ascii_case("Setup Question") {
            if let Some(builder) = current.take() {
                script.questions.push(builder.build()?);
            }
            in_options = false;
            seen_question = true;
            current = Some(QuestionBuilder::new(line_no, unescape_line_text(val)));
            continue;
        }

        // Top-level metadata before the first question block.
        if current.is_none() {
            if key.eq_ignore_ascii_case("VarStore") {
                let cleaned = strip_inline_comment(val);
                let vs = parse_varstore_spec(cleaned).ok_or_else(|| SceError::ScriptParse {
                    line: line_no,
                    message: format!("Invalid VarStore specification: '{}'", cleaned),
                })?;
                script.default_varstore = Some(vs);
                continue;
            }
            if key.eq_ignore_ascii_case("HIICrc32") {
                let cleaned = strip_inline_comment(val);
                let crc = parse_hex_u64(cleaned)
                    .ok()
                    .and_then(|v| u32::try_from(v).ok())
                    .ok_or_else(|| SceError::ScriptParse {
                        line: line_no,
                        message: format!("Invalid hex HIICrc32 value: '{}'", cleaned),
                    })?;
                script.hii_crc32 = Some(crc);
                continue;
            }
            return Err(SceError::ScriptParse {
                line: line_no,
                message: format!("Unexpected field '{}' before 'Setup Question'", key),
            });
        }

        let Some(builder) = current.as_mut() else {
            return Err(SceError::ScriptParse {
                line: line_no,
                message: "Internal parser state error: no active question".to_string(),
            });
        };

        in_options = false;

        if key.eq_ignore_ascii_case("Help String") {
            if !val.is_empty() {
                builder.help_string = Some(unescape_line_text(val));
            }
        } else if key.eq_ignore_ascii_case("Map String") {
            let cleaned = strip_inline_comment(val);
            if !cleaned.is_empty() {
                builder.map_string = Some(unescape_line_text(cleaned));
            }
        } else if key.eq_ignore_ascii_case("Encoding") {
            let cleaned = strip_inline_comment(val);
            let enc = match cleaned.to_ascii_uppercase().as_str() {
                "UTF-16LE" | "UTF16LE" | "UCS-2" | "UCS2" => StringEncoding::Utf16Le,
                "UTF-8" | "UTF8" | "ASCII" => StringEncoding::Utf8,
                _ => {
                    return Err(SceError::ScriptParse {
                        line: line_no,
                        message: format!("Unsupported Encoding value: '{}'", cleaned),
                    });
                }
            };
            builder.text_encoding = Some(enc);
        } else if key.eq_ignore_ascii_case("Token") {
            let cleaned = strip_inline_comment(val);
            let parsed = parse_hex_u64(cleaned)
                .ok()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(|| SceError::ScriptParse {
                    line: line_no,
                    message: format!("Invalid hex Token value: '{}'", cleaned),
                })?;
            builder.token = Some(parsed);
        } else if key.eq_ignore_ascii_case("Offset") {
            let cleaned = strip_inline_comment(val);
            let parsed = parse_hex_u64(cleaned)
                .ok()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| SceError::ScriptParse {
                    line: line_no,
                    message: format!("Invalid hex Offset value: '{}'", cleaned),
                })?;
            builder.offset = Some(parsed);
        } else if key.eq_ignore_ascii_case("Width") {
            let cleaned = strip_inline_comment(val);
            let parsed = parse_hex_u64(cleaned)
                .ok()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or_else(|| SceError::ScriptParse {
                    line: line_no,
                    message: format!("Invalid hex Width value: '{}'", cleaned),
                })?;
            builder.width = Some(parsed);
        } else if key.eq_ignore_ascii_case("BIOS Default") {
            let cleaned = strip_inline_comment_respecting_quotes(val);
            if !cleaned.is_empty() {
                builder.bios_default = Some(unescape_line_text(cleaned));
            }
        } else if key.eq_ignore_ascii_case("VarStore") {
            let cleaned = strip_inline_comment(val);
            let vs = parse_varstore_spec(cleaned).ok_or_else(|| SceError::ScriptParse {
                line: line_no,
                message: format!("Invalid VarStore specification: '{}'", cleaned),
            })?;
            builder.varstore = Some(vs);
        } else if key.eq_ignore_ascii_case("Options") {
            in_options = true;
            let cleaned = strip_inline_comment(val);
            let opts = builder.options.get_or_insert_with(Vec::new);
            if !cleaned.is_empty() {
                opts.push(parse_option_line(cleaned, line_no)?);
            }
        } else if key.eq_ignore_ascii_case("Value") {
            let cleaned = strip_inline_comment_respecting_quotes(val);
            builder.raw_value = Some((line_no, cleaned.to_string()));
        } else {
            return Err(SceError::ScriptParse {
                line: line_no,
                message: format!("Unknown field key '{}'", key),
            });
        }
    }

    if let Some(builder) = current.take() {
        script.questions.push(builder.build()?);
    }

    Ok(script)
}

fn strip_inline_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'/' && bytes[i + 1] == b'/' {
            return s[..i].trim();
        }
        i += 1;
    }
    s.trim()
}

fn unescape_line_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('/') => out.push_str("//"),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn strip_inline_comment_respecting_quotes(s: &str) -> &str {
    let trimmed = s.trim();
    if trimmed.starts_with('"') {
        let bytes = trimmed.as_bytes();
        let mut i = 1;
        while i < bytes.len() {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                let after_quote = &trimmed[i + 1..];
                if let Some(pos) = after_quote.find("//") {
                    return trimmed[..i + 1 + pos].trim();
                }
                return trimmed;
            }
            i += 1;
        }
        trimmed
    } else {
        strip_inline_comment(trimmed)
    }
}

fn try_parse_varstore_comment(comment: &str) -> Option<EfiVariableId> {
    let rest = comment
        .strip_prefix("VarStore:")
        .or_else(|| comment.strip_prefix("varstore:"))?
        .trim();
    parse_varstore_spec(rest)
}

/// Parses either `Name-GUID` or `Name (GUID)`.
fn parse_varstore_spec(s: &str) -> Option<EfiVariableId> {
    let trimmed = s.trim();
    if let Ok(id) = EfiVariableId::from_str(trimmed) {
        return Some(id);
    }
    if let Some(open) = trimmed.find('(') {
        if let Some(close) = trimmed[open + 1..].find(')') {
            let name = trimmed[..open].trim();
            let guid_str = trimmed[open + 1..open + 1 + close].trim();
            if !name.is_empty() {
                if let Ok(guid) = Guid::from_str(guid_str) {
                    if let Ok(id) = EfiVariableId::try_new(name, guid) {
                        return Some(id);
                    }
                }
            }
        }
    }
    None
}

fn parse_option_line(line: &str, line_no: usize) -> Result<ScriptOption> {
    let cleaned = strip_inline_comment(line);
    let (selected, rest) = if let Some(after_star) = cleaned.strip_prefix('*') {
        (true, after_star.trim_start())
    } else {
        (false, cleaned)
    };

    let after_open = rest
        .strip_prefix('[')
        .ok_or_else(|| SceError::ScriptParse {
            line: line_no,
            message: format!("Expected '[HEX]Label' in Options line, got '{}'", cleaned),
        })?;

    let close_idx = after_open.find(']').ok_or_else(|| SceError::ScriptParse {
        line: line_no,
        message: format!("Missing closing ']' in Options line '{}'", cleaned),
    })?;

    let hex_part = after_open[..close_idx].trim();
    let value = parse_hex_u64(hex_part).map_err(|_| SceError::ScriptParse {
        line: line_no,
        message: format!("Invalid hex option value '[{}]' in Options line", hex_part),
    })?;

    let label = unescape_line_text(after_open[close_idx + 1..].trim());
    Ok(ScriptOption {
        value,
        label,
        selected,
    })
}

fn parse_value_field(raw: &str, width: usize, line_no: usize) -> Result<QuestionValue> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(QuestionValue::Text(String::new()));
    }

    // Explicit raw byte sequence: `raw<0011>` (preserves byte order at any width, including <= 8)
    if let Some(inner) = trimmed
        .strip_prefix("raw<")
        .or_else(|| trimmed.strip_prefix("RAW<"))
        .and_then(|s| s.strip_suffix('>'))
    {
        let hex = inner.trim();
        let bytes = decode_hex_bytes(hex).map_err(|_| SceError::ScriptParse {
            line: line_no,
            message: format!("Invalid raw hex byte sequence 'raw<{}>'", hex),
        })?;
        return Ok(QuestionValue::RawBytes(bytes));
    }

    // Angle-bracketed hex: `<0041>` or raw byte blob `<010203...>`
    if let Some(inner) = trimmed.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
        let hex = inner.trim();
        if width <= 8 {
            let val = parse_hex_u64(hex).map_err(|_| SceError::ScriptParse {
                line: line_no,
                message: format!("Invalid hex Value '<{}>'", hex),
            })?;
            return Ok(QuestionValue::Numeric(val));
        }
        let bytes = decode_hex_bytes(hex).map_err(|_| SceError::ScriptParse {
            line: line_no,
            message: format!("Invalid raw hex byte sequence '<{}>'", hex),
        })?;
        return Ok(QuestionValue::RawBytes(bytes));
    }

    // Quoted string: `"text"`
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let unescaped = unescape_line_text(inner);
        return Ok(QuestionValue::Text(unescaped));
    }

    // Explicit `0x` hex numeric
    if trimmed.starts_with("0x") || trimmed.starts_with("0X") {
        let val = parse_hex_u64(trimmed).map_err(|_| SceError::ScriptParse {
            line: line_no,
            message: format!("Invalid hex Value '{}'", trimmed),
        })?;
        return Ok(QuestionValue::Numeric(val));
    }

    // Plain hex numeric (e.g., `41`) when width fits in an integer
    if width <= 8 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        if let Ok(val) = u64::from_str_radix(trimmed, 16) {
            return Ok(QuestionValue::Numeric(val));
        }
    }

    // Fallback: raw text string
    Ok(QuestionValue::Text(trimmed.to_string()))
}
