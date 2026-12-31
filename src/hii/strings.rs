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

            // SCSU compressed string blocks: skip gracefully while maintaining current_id
            SIBT_STRING_SCSU => {
                pos = skip_nul_bytes(pkg, pos, base_offset)?;
                current_id = current_id.saturating_add(1);
            }

            SIBT_STRING_SCSU_FONT => {
                if pos >= pkg.len() {
                    return Err(SceError::HiiParse {
                        offset: base_offset + pos,
                        message: "Truncated SIBT_STRING_SCSU_FONT block".to_string(),
                    });
                }
                pos += 1; // FontIdentifier
                pos = skip_nul_bytes(pkg, pos, base_offset)?;
                current_id = current_id.saturating_add(1);
            }

            SIBT_STRINGS_SCSU => {
                let count = read_u16_le(pkg, pos, base_offset)?;
                pos += 2;
                for _ in 0..count {
                    pos = skip_nul_bytes(pkg, pos, base_offset)?;
                    current_id = current_id.saturating_add(1);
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
                    pos = skip_nul_bytes(pkg, pos, base_offset)?;
                    current_id = current_id.saturating_add(1);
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

fn skip_nul_bytes(data: &[u8], start: usize, base_offset: usize) -> Result<usize> {
    let mut pos = start;
    while pos < data.len() {
        if data[pos] == 0 {
            return Ok(pos + 1);
        }
        pos += 1;
    }
    Err(SceError::HiiParse {
        offset: base_offset + start,
        message: "Unterminated byte string in string package".to_string(),
    })
}
