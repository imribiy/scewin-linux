//! SCEWIN `nvram.txt` parser, validator, differ, and serializer.

pub mod diff;
pub mod parser;
pub mod serializer;

pub use diff::{diff_script_against_var, diff_scripts};
pub use parser::parse_nvram_script;
pub use serializer::serialize_nvram_script;

use crate::error::{Result, SceError};
use crate::types::EfiVariableId;

/// Text encoding used when serializing/encoding `QuestionValue::Text` to NVRAM bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StringEncoding {
    /// NUL-padded ASCII / UTF-8 bytes.
    #[default]
    Utf8,
    /// UEFI HII UCS-2 / UTF-16LE (2 bytes per code unit, NUL-padded).
    Utf16Le,
}

/// Parsed representation of an AMI SCEWIN `nvram.txt` script.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NvramScript {
    pub header_comments: Vec<String>,
    pub hii_crc32: Option<u32>,
    pub default_varstore: Option<EfiVariableId>,
    pub questions: Vec<ScriptQuestion>,
}

/// A single BIOS setup question block in `nvram.txt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptQuestion {
    pub setup_question: String,
    pub help_string: Option<String>,
    pub map_string: Option<String>,
    pub token: Option<u32>,
    pub offset: usize,
    pub width: usize,
    pub varstore: Option<EfiVariableId>,
    pub bios_default: Option<String>,
    pub text_encoding: Option<StringEncoding>,
    pub value: QuestionValue,
}

/// One selectable choice in an `Options` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptOption {
    pub value: u64,
    pub label: String,
    pub selected: bool,
}

/// Value payload of a `ScriptQuestion`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionValue {
    Options(Vec<ScriptOption>),
    Numeric(u64),
    Text(String),
    RawBytes(Vec<u8>),
}

/// A single byte-level setting change produced by diffing scripts or variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingChange {
    pub question: String,
    pub token: Option<u32>,
    pub varstore: Option<EfiVariableId>,
    pub offset: usize,
    pub width: usize,
    pub old_bytes: Vec<u8>,
    pub new_bytes: Vec<u8>,
    pub old_display: String,
    pub new_display: String,
}

impl ScriptQuestion {
    /// Returns the currently selected option if this is an `Options` question.
    pub fn selected_option(&self) -> Option<&ScriptOption> {
        match &self.value {
            QuestionValue::Options(opts) => opts.iter().find(|o| o.selected),
            _ => None,
        }
    }

    /// Encodes the question's current value as little-endian NVRAM bytes of length `self.width`.
    pub fn to_le_bytes(&self) -> Result<Vec<u8>> {
        if self.width == 0 {
            return Err(SceError::ScriptValidation {
                question: self.setup_question.clone(),
                message: "Width must be >= 1".to_string(),
            });
        }

        match &self.value {
            QuestionValue::Options(opts) => {
                let mut selected_iter = opts.iter().filter(|o| o.selected);
                let first = selected_iter
                    .next()
                    .ok_or_else(|| SceError::ScriptValidation {
                        question: self.setup_question.clone(),
                        message: "MissingSelectedOption: no option marked with '*'".to_string(),
                    })?;
                if selected_iter.next().is_some() {
                    return Err(SceError::ScriptValidation {
                        question: self.setup_question.clone(),
                        message: "MultipleSelectedOptions: more than one option marked with '*'"
                            .to_string(),
                    });
                }
                encode_uint_le(&self.setup_question, first.value, self.width)
            }
            QuestionValue::Numeric(val) => encode_uint_le(&self.setup_question, *val, self.width),
            QuestionValue::Text(s) => encode_text_bytes(
                &self.setup_question,
                s,
                self.width,
                self.text_encoding.unwrap_or_default(),
            ),
            QuestionValue::RawBytes(bytes) => {
                if bytes.len() != self.width {
                    return Err(SceError::ScriptValidation {
                        question: self.setup_question.clone(),
                        message: format!(
                            "Raw bytes length {} does not match width {}",
                            bytes.len(),
                            self.width
                        ),
                    });
                }
                Ok(bytes.clone())
            }
        }
    }

    /// Formats the current value in a human-readable SCEWIN-style representation.
    pub fn display_value(&self) -> String {
        let hex_digits = self.width.saturating_mul(2).clamp(2, 16);
        match &self.value {
            QuestionValue::Options(opts) => match opts.iter().find(|o| o.selected) {
                Some(opt) => format!("[{:0width$X}]{}", opt.value, opt.label, width = hex_digits),
                None => "<none>".to_string(),
            },
            QuestionValue::Numeric(v) => format!("<{:0width$X}>", v, width = hex_digits),
            QuestionValue::Text(s) => format!("\"{}\"", s),
            QuestionValue::RawBytes(bytes) => {
                let mut s = String::with_capacity(bytes.len() * 2 + 5);
                s.push_str("raw<");
                for b in bytes {
                    s.push_str(&format!("{:02X}", b));
                }
                s.push('>');
                s
            }
        }
    }

    /// Updates this question's value from a user-provided string (label, `[HEX]Label`, `<HEX>`,
    /// `0xHEX`, decimal integer, quoted string, or hex byte sequence).
    pub fn set_value_from_str(&mut self, val: &str) -> Result<()> {
        let trimmed = val.trim();
        let width = self.width;
        match &mut self.value {
            QuestionValue::Options(opts) => {
                // 1. Exact case-insensitive label match.
                if let Some(idx) = opts
                    .iter()
                    .position(|o| o.label.eq_ignore_ascii_case(trimmed))
                {
                    for (i, o) in opts.iter_mut().enumerate() {
                        o.selected = i == idx;
                    }
                    return Ok(());
                }

                // 2. `[HEX]Label` format: try matching by hex value inside `[...]`.
                let candidate = trimmed.strip_prefix('*').unwrap_or(trimmed).trim();
                if let Some(rest) = candidate.strip_prefix('[') {
                    if let Some(close) = rest.find(']') {
                        let hex_part = rest[..close].trim();
                        if let Ok(num) = parse_hex_u64(hex_part) {
                            if let Some(idx) = opts.iter().position(|o| o.value == num) {
                                for (i, o) in opts.iter_mut().enumerate() {
                                    o.selected = i == idx;
                                }
                                return Ok(());
                            }
                        }
                        let label_part = rest[close + 1..].trim();
                        if !label_part.is_empty() {
                            if let Some(idx) = opts
                                .iter()
                                .position(|o| o.label.eq_ignore_ascii_case(label_part))
                            {
                                for (i, o) in opts.iter_mut().enumerate() {
                                    o.selected = i == idx;
                                }
                                return Ok(());
                            }
                        }
                    }
                }

                // 3. Numeric value (`<HEX>`, `0xHEX`, decimal, or hex fallback).
                if let Ok(num) = parse_flexible_u64(trimmed) {
                    if let Some(idx) = opts.iter().position(|o| o.value == num) {
                        for (i, o) in opts.iter_mut().enumerate() {
                            o.selected = i == idx;
                        }
                        return Ok(());
                    }
                }

                let valid: Vec<String> = opts
                    .iter()
                    .map(|o| format!("[{:02X}]{}", o.value, o.label))
                    .collect();
                Err(SceError::InvalidValue(format!(
                    "'{}' is not a valid option for '{}' (valid: {})",
                    trimmed,
                    self.setup_question,
                    valid.join(", ")
                )))
            }
            QuestionValue::Numeric(cur) => {
                let parsed = parse_flexible_u64(trimmed).map_err(|_| {
                    SceError::InvalidValue(format!(
                        "'{}' is not a valid numeric value for '{}'",
                        trimmed, self.setup_question
                    ))
                })?;
                if width == 0 || width > 8 {
                    return Err(SceError::InvalidValue(format!(
                        "Unsupported numeric width {} for '{}'",
                        width, self.setup_question
                    )));
                }
                if !fits_in_width(parsed, width) {
                    return Err(SceError::InvalidValue(format!(
                        "Value 0x{:X} does not fit in {} byte(s) for '{}'",
                        parsed, width, self.setup_question
                    )));
                }
                *cur = parsed;
                Ok(())
            }
            QuestionValue::Text(cur) => {
                let unwrapped =
                    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
                        &trimmed[1..trimmed.len() - 1]
                    } else {
                        trimmed
                    };
                let encoding = self.text_encoding.unwrap_or_default();
                // Validate that the string fits in `width` under the active encoding.
                if width > 0 {
                    encode_text_bytes(&self.setup_question, unwrapped, width, encoding)
                        .map_err(|e| SceError::InvalidValue(e.to_string()))?;
                }
                *cur = unwrapped.to_string();
                Ok(())
            }
            QuestionValue::RawBytes(cur) => {
                let cleaned = trimmed
                    .strip_prefix('<')
                    .and_then(|s| s.strip_suffix('>'))
                    .unwrap_or(trimmed)
                    .trim();
                let cleaned = cleaned
                    .strip_prefix("0x")
                    .or_else(|| cleaned.strip_prefix("0X"))
                    .unwrap_or(cleaned);
                let hex_only: String = cleaned
                    .chars()
                    .filter(|c| !c.is_whitespace() && *c != ':' && *c != '-')
                    .collect();
                let bytes = decode_hex_bytes(&hex_only).map_err(|_| {
                    SceError::InvalidValue(format!(
                        "'{}' is not valid hex bytes for '{}'",
                        trimmed, self.setup_question
                    ))
                })?;
                if bytes.len() != width {
                    return Err(SceError::InvalidValue(format!(
                        "Expected {} raw byte(s) for '{}', got {}",
                        width,
                        self.setup_question,
                        bytes.len()
                    )));
                }
                *cur = bytes;
                Ok(())
            }
        }
    }
}

/// Validates all invariants of a parsed `NvramScript`:
/// - Every question has a non-empty `setup_question` and `width >= 1`.
/// - Every `Options` question has `width` in `1..=8`, exactly one `*`-selected option,
///   and all option values fit within `width` bytes.
/// - Every `Numeric` question has `width` in `1..=8` and its value fits within `width` bytes.
/// - Every `Text` question fits within `width` bytes.
/// - Every `RawBytes` question has length equal to `width`.
pub fn validate_script(script: &NvramScript) -> Result<()> {
    for q in &script.questions {
        if q.setup_question.trim().is_empty() {
            return Err(SceError::ScriptValidation {
                question: "<unnamed>".to_string(),
                message: "Setup Question name cannot be empty".to_string(),
            });
        }
        if q.width == 0 {
            return Err(SceError::ScriptValidation {
                question: q.setup_question.clone(),
                message: "Width must be >= 1".to_string(),
            });
        }

        match &q.value {
            QuestionValue::Options(opts) => {
                if q.width > 8 {
                    return Err(SceError::ScriptValidation {
                        question: q.setup_question.clone(),
                        message: format!(
                            "Options width {} exceeds maximum supported integer width 8",
                            q.width
                        ),
                    });
                }
                let selected_count = opts.iter().filter(|o| o.selected).count();
                if selected_count == 0 {
                    return Err(SceError::ScriptValidation {
                        question: q.setup_question.clone(),
                        message: "MissingSelectedOption: no option marked with '*'".to_string(),
                    });
                }
                if selected_count > 1 {
                    return Err(SceError::ScriptValidation {
                        question: q.setup_question.clone(),
                        message: format!(
                            "MultipleSelectedOptions: {} options marked with '*' (expected exactly 1)",
                            selected_count
                        ),
                    });
                }
                for opt in opts {
                    if !fits_in_width(opt.value, q.width) {
                        return Err(SceError::ScriptValidation {
                            question: q.setup_question.clone(),
                            message: format!(
                                "Option value 0x{:X} ('{}') does not fit in {} byte(s)",
                                opt.value, opt.label, q.width
                            ),
                        });
                    }
                }
            }
            QuestionValue::Numeric(val) => {
                if q.width > 8 {
                    return Err(SceError::ScriptValidation {
                        question: q.setup_question.clone(),
                        message: format!(
                            "Numeric width {} exceeds maximum supported integer width 8",
                            q.width
                        ),
                    });
                }
                if !fits_in_width(*val, q.width) {
                    return Err(SceError::ScriptValidation {
                        question: q.setup_question.clone(),
                        message: format!(
                            "Numeric value 0x{:X} does not fit in {} byte(s)",
                            val, q.width
                        ),
                    });
                }
            }
            QuestionValue::Text(s) => {
                encode_text_bytes(
                    &q.setup_question,
                    s,
                    q.width,
                    q.text_encoding.unwrap_or_default(),
                )?;
            }
            QuestionValue::RawBytes(bytes) => {
                if bytes.len() != q.width {
                    return Err(SceError::ScriptValidation {
                        question: q.setup_question.clone(),
                        message: format!(
                            "Raw bytes length {} does not match width {}",
                            bytes.len(),
                            q.width
                        ),
                    });
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn encode_text_bytes(
    question: &str,
    s: &str,
    width: usize,
    encoding: StringEncoding,
) -> Result<Vec<u8>> {
    match encoding {
        StringEncoding::Utf8 => {
            let bytes = s.as_bytes();
            if bytes.len() > width {
                return Err(SceError::ScriptValidation {
                    question: question.to_string(),
                    message: format!("Text value length {} exceeds width {}", bytes.len(), width),
                });
            }
            let mut out = vec![0u8; width];
            out[..bytes.len()].copy_from_slice(bytes);
            Ok(out)
        }
        StringEncoding::Utf16Le => {
            if !width.is_multiple_of(2) {
                return Err(SceError::ScriptValidation {
                    question: question.to_string(),
                    message: format!("UTF-16LE text width {} must be even", width),
                });
            }
            let units: Vec<u16> = s.encode_utf16().collect();
            let byte_len = units.len().saturating_mul(2);
            if byte_len > width {
                return Err(SceError::ScriptValidation {
                    question: question.to_string(),
                    message: format!(
                        "UTF-16LE text length {} bytes ({} UTF-16 units) exceeds width {} bytes",
                        byte_len,
                        units.len(),
                        width
                    ),
                });
            }
            let mut out = vec![0u8; width];
            for (i, u) in units.into_iter().enumerate() {
                let pair = u.to_le_bytes();
                out[i * 2] = pair[0];
                out[i * 2 + 1] = pair[1];
            }
            Ok(out)
        }
    }
}

pub(crate) fn fits_in_width(value: u64, width: usize) -> bool {
    if width == 0 || width > 8 {
        return false;
    }
    if width == 8 {
        true
    } else {
        value < (1u64 << (width * 8))
    }
}

pub(crate) fn encode_uint_le(question: &str, value: u64, width: usize) -> Result<Vec<u8>> {
    if width == 0 || width > 8 {
        return Err(SceError::ScriptValidation {
            question: question.to_string(),
            message: format!("Unsupported integer width {} (expected 1..=8)", width),
        });
    }
    if !fits_in_width(value, width) {
        return Err(SceError::ScriptValidation {
            question: question.to_string(),
            message: format!("Value 0x{:X} does not fit in {} byte(s)", value, width),
        });
    }
    Ok(value.to_le_bytes()[..width].to_vec())
}

pub(crate) fn parse_hex_u64(s: &str) -> std::result::Result<u64, ()> {
    let t = s.trim();
    let t = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    if t.is_empty() {
        return Err(());
    }
    u64::from_str_radix(t, 16).map_err(|_| ())
}

fn parse_flexible_u64(s: &str) -> std::result::Result<u64, ()> {
    let t = s.trim();
    if let Some(inner) = t.strip_prefix('<').and_then(|x| x.strip_suffix('>')) {
        return parse_hex_u64(inner);
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).map_err(|_| ());
    }
    t.parse::<u64>().map_err(|_| ())
}

pub(crate) fn decode_hex_bytes(hex: &str) -> std::result::Result<Vec<u8>, ()> {
    if hex.is_empty() || !hex.len().is_multiple_of(2) || !hex.is_ascii() {
        return Err(());
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    let bytes = hex.as_bytes();
    for chunk in bytes.as_chunks::<2>().0 {
        let s = std::str::from_utf8(chunk).map_err(|_| ())?;
        let b = u8::from_str_radix(s, 16).map_err(|_| ())?;
        out.push(b);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{efi_attrs, EfiVariable, Guid};
    use std::str::FromStr;

    const SAMPLE_SCRIPT: &str = "\
// Script File Generated by scewin-linux
// VarStore: Setup (EC87D643-EBA4-4BB5-A1E5-3F3E36B20DA9)

Setup Question  = Enhanced C-states
Help String     = Enables/disables C1E.
Token           = 38F // Do NOT change this line
Offset          = 16
Width           = 01
BIOS Default    = [01]Enabled
Options         = [00]Disabled // Move \"*\" to the desired Option
                 *[01]Enabled

Setup Question  = Power Limit 1
Help String     = Package power limit in watts.
Map String      = PL1_WATTS
Token           = 412 // Do NOT change this line
Offset          = 24
Width           = 02
BIOS Default    = <0064>
Value           = <0041>
";

    #[test]
    fn parse_real_world_scewin_script() {
        let script = parse_nvram_script(SAMPLE_SCRIPT).unwrap();
        assert_eq!(
            script.header_comments,
            vec!["Script File Generated by scewin-linux"]
        );
        let expected_vs =
            EfiVariableId::from_str("Setup-ec87d643-eba4-4bb5-a1e5-3f3e36b20da9").unwrap();
        assert_eq!(script.default_varstore, Some(expected_vs));
        assert_eq!(script.questions.len(), 2);

        let q0 = &script.questions[0];
        assert_eq!(q0.setup_question, "Enhanced C-states");
        assert_eq!(q0.help_string.as_deref(), Some("Enables/disables C1E."));
        assert_eq!(q0.token, Some(0x38F));
        assert_eq!(q0.offset, 0x16);
        assert_eq!(q0.width, 1);
        assert_eq!(q0.bios_default.as_deref(), Some("[01]Enabled"));
        let sel = q0.selected_option().unwrap();
        assert_eq!(sel.value, 1);
        assert_eq!(sel.label, "Enabled");
        assert_eq!(q0.to_le_bytes().unwrap(), vec![0x01]);
        assert_eq!(q0.display_value(), "[01]Enabled");

        let q1 = &script.questions[1];
        assert_eq!(q1.setup_question, "Power Limit 1");
        assert_eq!(q1.map_string.as_deref(), Some("PL1_WATTS"));
        assert_eq!(q1.token, Some(0x412));
        assert_eq!(q1.offset, 0x24);
        assert_eq!(q1.width, 2);
        assert_eq!(q1.value, QuestionValue::Numeric(0x0041));
        assert_eq!(q1.to_le_bytes().unwrap(), vec![0x41, 0x00]);
        assert_eq!(q1.display_value(), "<0041>");

        validate_script(&script).unwrap();
    }

    #[test]
    fn parse_crlf_and_tabs_and_hiicrc() {
        let crlf = "// AMI SCEWIN\r\n\
HIICrc32= 9A8B7C6D\r\n\
\r\n\
Setup Question\t= Above 4G Decoding\r\n\
Help String\t= Enable/Disable 64bit capable Devices\r\n\
Token\t=12A\t// Do NOT change this line\r\n\
Offset\t=0x10\r\n\
Width\t=01\r\n\
Options\t=*[00]Disabled\t// Move \"*\" to the desired Option\r\n\
\t\t [01]Enabled\r\n\
\r\n\
Setup Question\t= Custom Name\r\n\
Offset\t=30\r\n\
Width\t=08\r\n\
Value\t=\"MYBOARD\"\r\n";

        let script = parse_nvram_script(crlf).unwrap();
        validate_script(&script).unwrap();
        assert_eq!(script.questions.len(), 2);
        assert_eq!(script.questions[0].selected_option().unwrap().value, 0);
        assert_eq!(script.questions[0].offset, 0x10);
        assert_eq!(
            script.questions[1].value,
            QuestionValue::Text("MYBOARD".to_string())
        );
        assert_eq!(
            script.questions[1].to_le_bytes().unwrap(),
            b"MYBOARD\0".to_vec()
        );
    }

    #[test]
    fn parse_numeric_variants_and_varstore_field() {
        let text = "\
Setup Question = Plain Hex
VarStore       = CpuSetup-b08f97ff-e6e8-4193-a997-5e9e9b0adb32
Offset         = 04
Width          = 02
Value          = 0x012C // inline comment

Setup Question = Bare Hex
Offset         = 08
Width          = 01
Value          = 2A
";
        let script = parse_nvram_script(text).unwrap();
        validate_script(&script).unwrap();
        assert_eq!(script.questions.len(), 2);
        assert_eq!(
            script.questions[0].varstore.as_ref().unwrap().name,
            "CpuSetup"
        );
        assert_eq!(script.questions[0].value, QuestionValue::Numeric(0x012C));
        assert_eq!(script.questions[1].value, QuestionValue::Numeric(0x2A));
    }

    #[test]
    fn validation_catches_zero_and_multiple_stars_and_overflow() {
        // 0 selected options
        let no_star = "\
Setup Question = Test Opt
Offset = 00
Width = 01
Options = [00]Off
          [01]On
";
        let s = parse_nvram_script(no_star).unwrap();
        let err = validate_script(&s).unwrap_err();
        assert!(err.to_string().contains("MissingSelectedOption"));

        // 2 selected options
        let two_stars = "\
Setup Question = Test Opt
Offset = 00
Width = 01
Options = *[00]Off
          *[01]On
";
        let s = parse_nvram_script(two_stars).unwrap();
        let err = validate_script(&s).unwrap_err();
        assert!(err.to_string().contains("MultipleSelectedOptions"));

        // Numeric overflow
        let overflow = "\
Setup Question = Too Big
Offset = 00
Width = 01
Value = <01FF>
";
        let s = parse_nvram_script(overflow).unwrap();
        let err = validate_script(&s).unwrap_err();
        assert!(err.to_string().contains("does not fit in 1 byte"));

        // Option overflow
        let opt_overflow = "\
Setup Question = Opt Too Big
Offset = 00
Width = 01
Options = *[100]Huge
";
        let s = parse_nvram_script(opt_overflow).unwrap();
        assert!(validate_script(&s).is_err());

        // Width 0
        let zero_width = "\
Setup Question = Zero Width
Offset = 00
Width = 00
Value = <00>
";
        let s = parse_nvram_script(zero_width).unwrap();
        assert!(validate_script(&s).is_err());
    }

    #[test]
    fn malformed_inputs_return_err_without_panicking() {
        assert!(parse_nvram_script("not a valid line").is_err());
        assert!(parse_nvram_script("Setup Question = Missing Fields\n").is_err());
        assert!(parse_nvram_script(
            "Setup Question = Bad Offset\nOffset = ZZZ\nWidth = 01\nValue = <01>"
        )
        .is_err());
        assert!(parse_nvram_script(
            "Setup Question = Bad Option\nOffset = 00\nWidth = 01\nOptions = no_brackets"
        )
        .is_err());
        // Empty input is valid (0 questions).
        let empty = parse_nvram_script("").unwrap();
        assert!(empty.questions.is_empty());
    }

    #[test]
    fn round_trip_serialization() {
        let original = parse_nvram_script(SAMPLE_SCRIPT).unwrap();
        let serialized = serialize_nvram_script(&original);
        let reparsed = parse_nvram_script(&serialized).unwrap();
        assert_eq!(original, reparsed);
        validate_script(&reparsed).unwrap();
    }

    #[test]
    fn set_value_from_str_updates_options_numeric_and_text() {
        let mut script = parse_nvram_script(SAMPLE_SCRIPT).unwrap();

        // Update Options by label (case-insensitive)
        script.questions[0].set_value_from_str("disabled").unwrap();
        assert_eq!(script.questions[0].selected_option().unwrap().value, 0);
        // Update Options by numeric string
        script.questions[0].set_value_from_str("0x01").unwrap();
        assert_eq!(script.questions[0].selected_option().unwrap().value, 1);
        // Invalid option fails
        assert!(script.questions[0].set_value_from_str("Bogus").is_err());

        // Update Numeric by <HEX>, 0xHEX, and decimal
        script.questions[1].set_value_from_str("<0064>").unwrap();
        assert_eq!(script.questions[1].value, QuestionValue::Numeric(0x0064));
        script.questions[1].set_value_from_str("125").unwrap();
        assert_eq!(script.questions[1].value, QuestionValue::Numeric(125));
        // Overflow rejected
        assert!(script.questions[1].set_value_from_str("0x10000").is_err());
    }

    #[test]
    fn diff_scripts_and_diff_against_efi_var() {
        let old = parse_nvram_script(SAMPLE_SCRIPT).unwrap();
        let mut new = old.clone();
        new.questions[0].set_value_from_str("Disabled").unwrap();
        new.questions[1].set_value_from_str("<0064>").unwrap();

        let changes = diff_scripts(&old, &new).unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].question, "Enhanced C-states");
        assert_eq!(changes[0].old_bytes, vec![0x01]);
        assert_eq!(changes[0].new_bytes, vec![0x00]);
        assert_eq!(changes[0].old_display, "[01]Enabled");
        assert_eq!(changes[0].new_display, "[00]Disabled");

        assert_eq!(changes[1].question, "Power Limit 1");
        assert_eq!(changes[1].old_bytes, vec![0x41, 0x00]);
        assert_eq!(changes[1].new_bytes, vec![0x64, 0x00]);
        assert_eq!(changes[1].old_display, "<0041>");
        assert_eq!(changes[1].new_display, "<0064>");

        // Build mock EfiVariable matching `old` state
        let mut data = vec![0u8; 0x40];
        data[0x16] = 0x01; // Enhanced C-states = Enabled
        data[0x24] = 0x41; // Power Limit 1 = 0x0041 LE
        data[0x25] = 0x00;

        let var = EfiVariable {
            id: EfiVariableId::new(
                "Setup",
                Guid::from_str("ec87d643-eba4-4bb5-a1e5-3f3e36b20da9").unwrap(),
            ),
            attributes: efi_attrs::NON_VOLATILE
                | efi_attrs::BOOTSERVICE_ACCESS
                | efi_attrs::RUNTIME_ACCESS,
            data,
        };

        // Diffing `old` against `var` yields 0 changes
        assert!(diff_script_against_var(&old, &var).unwrap().is_empty());

        // Diffing `new` against `var` yields the 2 changes
        let var_changes = diff_script_against_var(&new, &var).unwrap();
        assert_eq!(var_changes.len(), 2);
        assert_eq!(var_changes[0].old_bytes, vec![0x01]);
        assert_eq!(var_changes[0].new_bytes, vec![0x00]);
        assert_eq!(var_changes[0].old_display, "[01]Enabled");
        assert_eq!(var_changes[1].old_bytes, vec![0x41, 0x00]);
        assert_eq!(var_changes[1].new_bytes, vec![0x64, 0x00]);
        assert_eq!(var_changes[1].old_display, "<0041>");

        // Out-of-bounds variable returns OutOfBounds error
        let tiny_var = EfiVariable {
            id: var.id.clone(),
            attributes: var.attributes,
            data: vec![0u8; 4],
        };
        assert!(matches!(
            diff_script_against_var(&new, &tiny_var),
            Err(SceError::OutOfBounds { .. })
        ));
    }

    #[test]
    fn raw_bytes_text_and_multi_varstore_diffing() {
        let raw_script = "\
// VarStore: Setup (EC87D643-EBA4-4BB5-A1E5-3F3E36B20DA9)

Setup Question  = Serial Blob
Offset          = 00
Width           = 0A
Value           = <00112233445566778899>

Setup Question  = Quoted String With Comment
Offset          = 10
Width           = 10
Value           = \"Hello // World\" // trailing comment

Setup Question  = Other VarStore Setting
VarStore        = CpuSetup-b08f97ff-e6e8-4193-a997-5e9e9b0adb32
Offset          = 00
Width           = 01
Value           = <05>
";
        let script = parse_nvram_script(raw_script).unwrap();
        validate_script(&script).unwrap();
        assert_eq!(
            script.questions[0].value,
            QuestionValue::RawBytes(vec![
                0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99
            ])
        );
        assert_eq!(
            script.questions[1].value,
            QuestionValue::Text("Hello // World".to_string())
        );

        // Round-trip preserves RawBytes, Text with `//`, and per-question VarStore
        let reparsed = parse_nvram_script(&serialize_nvram_script(&script)).unwrap();
        assert_eq!(script, reparsed);

        // Diff against `Setup` only includes Setup questions, skipping `CpuSetup`
        let setup_var = EfiVariable {
            id: EfiVariableId::from_str("Setup-ec87d643-eba4-4bb5-a1e5-3f3e36b20da9").unwrap(),
            attributes: efi_attrs::NON_VOLATILE,
            data: vec![0u8; 0x30],
        };
        let changes = diff_script_against_var(&script, &setup_var).unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].question, "Serial Blob");
        assert_eq!(changes[1].question, "Quoted String With Comment");
        assert_eq!(changes[1].old_display, "\"\"");
        assert_eq!(changes[1].new_display, "\"Hello // World\"");
    }

    #[test]
    fn adjacent_blocks_without_blank_line_and_64bit_numeric() {
        let text = "\
Setup Question = Q1
Offset = 00
Width = 08
Value = <FEDCBA9876543210>
Setup Question = Q2
Offset = 08
Width = 01
Options =
         *[02]Two
          [03]Three
";
        let script = parse_nvram_script(text).unwrap();
        validate_script(&script).unwrap();
        assert_eq!(script.questions.len(), 2);
        assert_eq!(
            script.questions[0].to_le_bytes().unwrap(),
            0xFEDC_BA98_7654_3210u64.to_le_bytes().to_vec()
        );
        assert_eq!(script.questions[1].selected_option().unwrap().value, 2);
    }
}
