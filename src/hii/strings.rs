//! Clean-room UEFI HII String Package (`EFI_HII_PACKAGE_STRINGS`, type `0x04`) parser.
//!
//! Derived from UEFI Specification v2.10, Chapter 33.3.6 (String Package).

use crate::error::{Result, SceError};
use std::collections::HashMap;

/// String Info Block Type (SIBT) opcodes per UEFI Spec v2.10 Table 33.5.
pub const SIBT_END: u8 = 0x00;
pub const SIBT_STRING_SCSU: u8 = 0x10;
pub const SIBT_STRING_SCSU_FONT: u8 = 0x11;
pub const SIBT_STRINGS_SCSU: u8 = 0x12;
pub const SIBT_STRINGS_SCSU_FONT: u8 = 0x13;
pub const SIBT_STRING_UCS2: u8 = 0x14;
pub const SIBT_STRINGS_UCS2: u8 = 0x15;
pub const SIBT_STRING_UCS2_FONT: u8 = 0x16;
pub const SIBT_STRINGS_UCS2_FONT: u8 = 0x17;
pub const SIBT_DUPLICATE: u8 = 0x20;
pub const SIBT_SKIP1: u8 = 0x21;
pub const SIBT_SKIP2: u8 = 0x22;
pub const SIBT_EXT1: u8 = 0x30;
pub const SIBT_EXT2: u8 = 0x31;
pub const SIBT_EXT4: u8 = 0x32;
pub const SIBT_FONT: u8 = 0x40;

/// Minimum size of `EFI_HII_STRING_PACKAGE_HDR` (4B pkg hdr + 4B HdrSize + 4B StringInfoOffset
/// + 32B LanguageWindow + 2B LanguageName + at least 1B NUL terminator for Language).
pub const MIN_STRING_PACKAGE_HDR_LEN: usize = 47;

/// Parsed contents of a single `EFI_HII_PACKAGE_STRINGS` package for one language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StringTable {
    pub language: String,
    pub strings: HashMap<u16, String>,
}

/// Collection of string tables across all languages in an HII package list.
#[derive(Debug, Clone, Default)]
pub struct StringPackageSet {
    pub tables: Vec<StringTable>,
}

impl StringPackageSet {
    pub fn new() -> Self {
        Self { tables: Vec::new() }
    }

    pub fn push(&mut self, table: StringTable) {
        if let Some(existing) = self
            .tables
            .iter_mut()
            .find(|t| t.language.eq_ignore_ascii_case(&table.language))
        {
            existing.strings.extend(table.strings);
        } else {
            self.tables.push(table);
        }
    }

    pub fn languages(&self) -> Vec<String> {
        self.tables.iter().map(|t| t.language.clone()).collect()
    }

    /// Resolve a `EFI_STRING_ID` using language fallback order:
    /// 1. `preferred_lang` (case-insensitive)
    /// 2. `"x-AMI"` (case-insensitive)
    /// 3. `"en-US"` (case-insensitive)
    /// 4. First available language containing the string ID
    ///
    /// String ID `0` always resolves to an empty string per UEFI specification.
    pub fn resolve(&self, id: u16, preferred_lang: &str) -> String {
        if id == 0 {
            return String::new();
        }

        // 1. Preferred language
        if !preferred_lang.is_empty() {
            if let Some(s) = self.lookup_in_lang(preferred_lang, id) {
                return s.to_string();
            }
        }

        // 2. Fallback: "x-AMI"
        if !preferred_lang.eq_ignore_ascii_case("x-AMI") {
            if let Some(s) = self.lookup_in_lang("x-AMI", id) {
                return s.to_string();
            }
        }

        // 3. Fallback: "en-US"
        if !preferred_lang.eq_ignore_ascii_case("en-US") {
            if let Some(s) = self.lookup_in_lang("en-US", id) {
                return s.to_string();
            }
        }

        // 4. First available language
        for table in &self.tables {
            if let Some(s) = table.strings.get(&id) {
                return s.clone();
            }
        }

        String::new()
    }

    fn lookup_in_lang(&self, lang: &str, id: u16) -> Option<&str> {
        self.tables
            .iter()
            .find(|t| t.language.eq_ignore_ascii_case(lang))
            .and_then(|t| t.strings.get(&id))
            .map(String::as_str)
    }
}

/// Parse a complete `EFI_HII_PACKAGE_STRINGS` package slice (including the 4-byte package header).
pub fn parse_string_package(pkg: &[u8], base_offset: usize) -> Result<StringTable> {
    if pkg.len() < MIN_STRING_PACKAGE_HDR_LEN {
        return Err(SceError::HiiParse {
            offset: base_offset,
            message: format!(
                "String package too small: {} bytes (minimum {})",
                pkg.len(),
                MIN_STRING_PACKAGE_HDR_LEN
            ),
        });
    }

    let hdr_size = read_u32_le(pkg, 4, base_offset)? as usize;
    let string_info_offset = read_u32_le(pkg, 8, base_offset)? as usize;

    if hdr_size < MIN_STRING_PACKAGE_HDR_LEN || hdr_size > pkg.len() {
        return Err(SceError::HiiParse {
            offset: base_offset + 4,
            message: format!(
                "Invalid StringPackage HdrSize {} (package len {})",
                hdr_size,
                pkg.len()
            ),
        });
    }

    if string_info_offset < 46 || string_info_offset > pkg.len() {
        return Err(SceError::HiiParse {
            offset: base_offset + 8,
            message: format!(
                "Invalid StringInfoOffset {} (package len {})",
                string_info_offset,
                pkg.len()
            ),
        });
    }

    // Parse null-terminated ASCII language code at offset 46..hdr_size
    let lang_slice = &pkg[46..hdr_size];
    let nul_pos = lang_slice
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(lang_slice.len());
    let language = String::from_utf8_lossy(&lang_slice[..nul_pos]).into_owned();

    let mut strings = HashMap::new();
    let mut pos = string_info_offset;
    let mut current_id: u16 = 1;

    while pos < pkg.len() {
        let block_type = pkg[pos];
        pos += 1;

        match block_type {
            SIBT_END => break,

            SIBT_STRING_UCS2 => {
                let (text, next_pos) = read_ucs2_nul(pkg, pos, base_offset)?;
                strings.insert(current_id, text);
                current_id = current_id.saturating_add(1);
                pos = next_pos;
            }

            SIBT_STRING_UCS2_FONT => {
                if pos >= pkg.len() {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos,
                        message: "Truncated SIBT_STRING_UCS2_FONT block".to_string(),
                    });
                }
                pos += 1; // FontIdentifier
                let (text, next_pos) = read_ucs2_nul(pkg, pos, base_offset)?;
                strings.insert(current_id, text);
                current_id = current_id.saturating_add(1);
                pos = next_pos;
            }

            SIBT_STRINGS_UCS2 => {
                let count = read_u16_le(pkg, pos, base_offset)?;
                pos += 2;
                for _ in 0..count {
                    let (text, next_pos) = read_ucs2_nul(pkg, pos, base_offset)?;
                    strings.insert(current_id, text);
                    current_id = current_id.saturating_add(1);
                    pos = next_pos;
                }
            }

            SIBT_STRINGS_UCS2_FONT => {
                if pos >= pkg.len() {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos,
                        message: "Truncated SIBT_STRINGS_UCS2_FONT block".to_string(),
                    });
                }
                pos += 1; // FontIdentifier
                let count = read_u16_le(pkg, pos, base_offset)?;
                pos += 2;
                for _ in 0..count {
                    let (text, next_pos) = read_ucs2_nul(pkg, pos, base_offset)?;
                    strings.insert(current_id, text);
                    current_id = current_id.saturating_add(1);
                    pos = next_pos;
                }
            }

            SIBT_DUPLICATE => {
                let target_id = read_u16_le(pkg, pos, base_offset)?;
                pos += 2;
                if let Some(existing) = strings.get(&target_id).cloned() {
                    strings.insert(current_id, existing);
                }
                current_id = current_id.saturating_add(1);
            }

            SIBT_SKIP1 => {
                if pos >= pkg.len() {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos,
                        message: "Truncated SIBT_SKIP1 block".to_string(),
                    });
                }
                let skip = pkg[pos] as u16;
                pos += 1;
                current_id = current_id.saturating_add(skip);
            }

            SIBT_SKIP2 => {
                let skip = read_u16_le(pkg, pos, base_offset)?;
                pos += 2;
                current_id = current_id.saturating_add(skip);
            }

            // SCSU compressed string blocks (UTS #6): decode into UTF-8 string
            SIBT_STRING_SCSU => {
                let (text, next_pos) = read_scsu_nul(pkg, pos, base_offset)?;
                strings.insert(current_id, text);
                current_id = current_id.saturating_add(1);
                pos = next_pos;
            }

            SIBT_STRING_SCSU_FONT => {
                if pos >= pkg.len() {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos,
                        message: "Truncated SIBT_STRING_SCSU_FONT block".to_string(),
                    });
                }
                pos += 1; // FontIdentifier
                let (text, next_pos) = read_scsu_nul(pkg, pos, base_offset)?;
                strings.insert(current_id, text);
                current_id = current_id.saturating_add(1);
                pos = next_pos;
            }

            SIBT_STRINGS_SCSU => {
                let count = read_u16_le(pkg, pos, base_offset)?;
                pos += 2;
                for _ in 0..count {
                    let (text, next_pos) = read_scsu_nul(pkg, pos, base_offset)?;
                    strings.insert(current_id, text);
                    current_id = current_id.saturating_add(1);
                    pos = next_pos;
                }
            }

            SIBT_STRINGS_SCSU_FONT => {
                if pos >= pkg.len() {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos,
                        message: "Truncated SIBT_STRINGS_SCSU_FONT block".to_string(),
                    });
                }
                pos += 1; // FontIdentifier
                let count = read_u16_le(pkg, pos, base_offset)?;
                pos += 2;
                for _ in 0..count {
                    let (text, next_pos) = read_scsu_nul(pkg, pos, base_offset)?;
                    strings.insert(current_id, text);
                    current_id = current_id.saturating_add(1);
                    pos = next_pos;
                }
            }

            // Extended blocks with explicit length
            SIBT_EXT1 => {
                // pos is right after BlockType; next bytes: BlockType2 (1B), Length (1B)
                if pos + 2 > pkg.len() {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos,
                        message: "Truncated SIBT_EXT1 block".to_string(),
                    });
                }
                let total_len = pkg[pos + 1] as usize;
                if total_len < 3 || (pos - 1) + total_len > pkg.len() {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos - 1,
                        message: format!("Invalid SIBT_EXT1 length {}", total_len),
                    });
                }
                pos = (pos - 1) + total_len;
            }

            SIBT_EXT2 => {
                // BlockType (1B) + BlockType2 (1B) + Length (2B)
                if pos + 3 > pkg.len() {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos,
                        message: "Truncated SIBT_EXT2 block".to_string(),
                    });
                }
                let total_len = read_u16_le(pkg, pos + 1, base_offset)? as usize;
                if total_len < 4 || (pos - 1) + total_len > pkg.len() {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos - 1,
                        message: format!("Invalid SIBT_EXT2 length {}", total_len),
                    });
                }
                pos = (pos - 1) + total_len;
            }

            SIBT_EXT4 => {
                // BlockType (1B) + BlockType2 (1B) + Length (4B)
                if pos + 5 > pkg.len() {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos,
                        message: "Truncated SIBT_EXT4 block".to_string(),
                    });
                }
                let total_len = read_u32_le(pkg, pos + 1, base_offset)? as usize;
                if total_len < 6 || (pos - 1) + total_len > pkg.len() {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos - 1,
                        message: format!("Invalid SIBT_EXT4 length {}", total_len),
                    });
                }
                pos = (pos - 1) + total_len;
            }

            SIBT_FONT => {
                // FontId (1B) + FontSize (2B) + FontStyle (4B) + NUL-terminated UTF-16LE FontName
                if pos + 7 > pkg.len() {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos,
                        message: "Truncated SIBT_FONT block".to_string(),
                    });
                }
                pos += 7;
                let (_, next_pos) = read_ucs2_nul(pkg, pos, base_offset)?;
                pos = next_pos;
            }

            // Unknown block type whose length cannot be determined: stop gracefully
            _ => break,
        }
    }

    Ok(StringTable { language, strings })
}

fn read_u16_le(data: &[u8], offset: usize, base_offset: usize) -> Result<u16> {
    let bytes = data.get(offset..offset + 2).ok_or(SceError::HiiParse {
        offset: base_offset + offset,
        message: "Unexpected EOF reading u16 in string package".to_string(),
    })?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32_le(data: &[u8], offset: usize, base_offset: usize) -> Result<u32> {
    let bytes = data.get(offset..offset + 4).ok_or(SceError::HiiParse {
        offset: base_offset + offset,
        message: "Unexpected EOF reading u32 in string package".to_string(),
    })?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_ucs2_nul(data: &[u8], start: usize, base_offset: usize) -> Result<(String, usize)> {
    let mut pos = start;
    let mut units = Vec::new();
    while pos + 2 <= data.len() {
        let code_unit = u16::from_le_bytes([data[pos], data[pos + 1]]);
        pos += 2;
        if code_unit == 0 {
            return Ok((String::from_utf16_lossy(&units), pos));
        }
        units.push(code_unit);
    }
    Err(SceError::HiiParse {
        offset: base_offset + start,
        message: "Unterminated UTF-16LE string in string package".to_string(),
    })
}

/// Clean-room UTS #6 SCSU (Standard Compression Scheme for Unicode) decoder
/// for NUL-terminated `SIBT_STRING_SCSU` strings.
fn read_scsu_nul(data: &[u8], start: usize, base_offset: usize) -> Result<(String, usize)> {
    const STATIC_WINDOWS: [u32; 8] = [
        0x0000, 0x0080, 0x0100, 0x0300, 0x2000, 0x2080, 0x2100, 0x3000,
    ];
    let mut dynamic_windows: [u32; 8] = [
        0x0080, 0x00C0, 0x0400, 0x0600, 0x0900, 0x3040, 0x30A0, 0xFF00,
    ];
    let mut active_window: usize = 0;
    let mut unicode_mode = false;
    let mut out = String::new();
    let mut pos = start;

    let decode_window_offset = |idx: u8, off: usize| -> Result<u32> {
        let base = match idx {
            0x01..=0x67 => u32::from(idx) * 0x80,
            0x68..=0xA7 => u32::from(idx) * 0x80 + 0xAC00,
            0xF9 => 0x00C0,
            0xFA => 0x0250,
            0xFB => 0x0370,
            0xFC => 0x0530,
            0xFD => 0x3040,
            0xFE => 0x30A0,
            0xFF => 0xFF60,
            _ => {
                return Err(SceError::HiiParse {
                    offset: base_offset + off,
                    message: format!("Reserved SCSU dynamic window index 0x{:02X}", idx),
                });
            }
        };
        Ok(base)
    };

    let push_scalar = |out: &mut String, cp: u32, off: usize| -> Result<()> {
        let ch = char::from_u32(cp).ok_or_else(|| SceError::HiiParse {
            offset: base_offset + off,
            message: format!("Invalid Unicode code point U+{:04X} in SCSU string", cp),
        })?;
        out.push(ch);
        Ok(())
    };

    while pos < data.len() {
        if !unicode_mode {
            let b = data[pos];
            pos += 1;
            match b {
                0x00 => return Ok((out, pos)),
                0x01..=0x08 => {
                    // SQn: quote single byte from static/dynamic window n
                    let w = (b - 1) as usize;
                    if pos >= data.len() {
                        return Err(SceError::HiiParse {
                            offset: base_offset + pos,
                            message: "Truncated SCSU SQn tag".to_string(),
                        });
                    }
                    let q = data[pos];
                    pos += 1;
                    let cp = if q < 0x80 {
                        STATIC_WINDOWS[w] + u32::from(q)
                    } else {
                        dynamic_windows[w] + u32::from(q - 0x80)
                    };
                    push_scalar(&mut out, cp, pos)?;
                }
                0x09 | 0x0A | 0x0D | 0x20..=0x7F => {
                    out.push(char::from(b));
                }
                0x0E => {
                    // SQU: quote single 16-bit big-endian Unicode unit
                    if pos + 2 > data.len() {
                        return Err(SceError::HiiParse {
                            offset: base_offset + pos,
                            message: "Truncated SCSU SQU tag".to_string(),
                        });
                    }
                    let u = u16::from_be_bytes([data[pos], data[pos + 1]]);
                    pos += 2;
                    push_scalar(&mut out, u32::from(u), pos)?;
                }
                0x0F => {
                    // SCU: switch to Unicode mode
                    unicode_mode = true;
                }
                0x10..=0x17 => {
                    // SCn: select dynamic window n
                    active_window = (b - 0x10) as usize;
                }
                0x18..=0x1F => {
                    // SDn: define dynamic window n
                    let w = (b - 0x18) as usize;
                    if pos >= data.len() {
                        return Err(SceError::HiiParse {
                            offset: base_offset + pos,
                            message: "Truncated SCSU SDn tag".to_string(),
                        });
                    }
                    let idx = data[pos];
                    pos += 1;
                    dynamic_windows[w] = decode_window_offset(idx, pos)?;
                    active_window = w;
                }
                0x80..=0xFF => {
                    let cp = dynamic_windows[active_window] + u32::from(b - 0x80);
                    push_scalar(&mut out, cp, pos)?;
                }
                other => {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos - 1,
                        message: format!("Unsupported SCSU control byte 0x{:02X}", other),
                    });
                }
            }
        } else {
            if pos >= data.len() {
                break;
            }
            let hi = data[pos];
            match hi {
                0xE0..=0xE7 => {
                    // UCn: switch to single-byte mode with window n
                    active_window = (hi - 0xE0) as usize;
                    unicode_mode = false;
                    pos += 1;
                }
                0xE8..=0xEF => {
                    // UDn: define dynamic window n and switch to single-byte mode
                    let w = (hi - 0xE8) as usize;
                    if pos + 1 >= data.len() {
                        return Err(SceError::HiiParse {
                            offset: base_offset + pos,
                            message: "Truncated SCSU UDn tag".to_string(),
                        });
                    }
                    let idx = data[pos + 1];
                    pos += 2;
                    dynamic_windows[w] = decode_window_offset(idx, pos)?;
                    active_window = w;
                    unicode_mode = false;
                }
                0xF0 => {
                    // UQU: quote next 2 bytes as literal big-endian BMP code unit
                    if pos + 3 > data.len() {
                        return Err(SceError::HiiParse {
                            offset: base_offset + pos,
                            message: "Truncated SCSU UQU tag".to_string(),
                        });
                    }
                    let u = u16::from_be_bytes([data[pos + 1], data[pos + 2]]);
                    pos += 3;
                    if u == 0 {
                        return Ok((out, pos));
                    }
                    push_scalar(&mut out, u32::from(u), pos)?;
                }
                0xF1..=0xF2 => {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos,
                        message: format!("Unsupported SCSU extended tag 0x{:02X}", hi),
                    });
                }
                _ => {
                    if pos + 2 > data.len() {
                        return Err(SceError::HiiParse {
                            offset: base_offset + pos,
                            message: "Truncated UTF-16BE character in SCSU Unicode mode"
                                .to_string(),
                        });
                    }
                    let u = u16::from_be_bytes([data[pos], data[pos + 1]]);
                    pos += 2;
                    if u == 0 {
                        return Ok((out, pos));
                    }
                    push_scalar(&mut out, u32::from(u), pos)?;
                }
            }
        }
    }

    Err(SceError::HiiParse {
        offset: base_offset + start,
        message: "Unterminated SCSU string in string package".to_string(),
    })
}
