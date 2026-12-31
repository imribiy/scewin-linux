//! Clean-room UEFI 2.x HII / IFR binary parser.
//!
//! Derived strictly from the public UEFI Specification v2.10 (Chapters 33 & 34).

pub mod builder;
pub mod ifr;
pub mod live;
pub mod strings;

pub use live::{
    find_hiidb_var, load_live_hiidb, parse_hiidb_pointer, read_live_hiidb_bytes, HiiDbPointer,
    DEFAULT_DEV_MEM, HIIDB_GUID_STR,
};

use crate::error::{Result, SceError};
use crate::hii::ifr::{parse_form_package, EFI_IFR_FORM_SET_OP};
use crate::hii::strings::{parse_string_package, StringPackageSet, MIN_STRING_PACKAGE_HDR_LEN};
use crate::types::{EfiVariableId, Guid};

/// HII Package Header type constants (UEFI Spec v2.10, Section 33.3.1).
pub const EFI_HII_PACKAGE_FORMS: u8 = 0x02;
pub const EFI_HII_PACKAGE_STRINGS: u8 = 0x04;
pub const EFI_HII_PACKAGE_END: u8 = 0xDF;

/// Size of `EFI_HII_PACKAGE_LIST_HEADER` (16-byte GUID + 4-byte PackageLength).
pub const HII_PACKAGE_LIST_HEADER_LEN: usize = 20;

/// Aggregated HII database extracted from one or more HII package lists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HiiDatabase {
    pub crc32: Option<u32>,
    pub varstores: Vec<HiiVarStore>,
    pub formsets: Vec<HiiFormSet>,
    pub questions: Vec<HiiQuestion>,
    pub languages: Vec<String>,
}

impl HiiDatabase {
    /// Merge another `HiiDatabase` into this one, deduplicating language names.
    pub fn merge(&mut self, other: HiiDatabase) {
        self.varstores.extend(other.varstores);
        self.formsets.extend(other.formsets);
        self.questions.extend(other.questions);
        for lang in other.languages {
            if !self
                .languages
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&lang))
            {
                self.languages.push(lang);
            }
        }
    }

    /// Find all questions whose prompt contains `query` (case-insensitive).
    pub fn find_questions(&self, query: &str) -> Vec<&HiiQuestion> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return self.questions.iter().collect();
        }
        self.questions
            .iter()
            .filter(|q| q.prompt.to_lowercase().contains(&needle))
            .collect()
    }

    /// Find a question by exact prompt match (trimmed), falling back to case-insensitive match.
    pub fn find_question_exact(&self, name: &str) -> Option<&HiiQuestion> {
        let target = name.trim();
        if let Some(q) = self.questions.iter().find(|q| q.prompt.trim() == target) {
            return Some(q);
        }
        self.questions
            .iter()
            .find(|q| q.prompt.trim().eq_ignore_ascii_case(target))
    }
}

/// Variable storage declared via `EFI_IFR_VARSTORE` or `EFI_IFR_VARSTORE_EFI`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiiVarStore {
    pub id: u16,
    pub guid: Guid,
    pub name: String,
    pub size: u16,
    pub attributes: Option<u32>,
    pub is_efi: bool,
}

impl HiiVarStore {
    /// Construct the corresponding Linux `efivarfs` variable identifier (`Name-GUID`).
    pub fn efi_variable_id(&self) -> EfiVariableId {
        EfiVariableId::new(self.name.clone(), self.guid)
    }
}

/// Top-level FormSet declared via `EFI_IFR_FORM_SET`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiiFormSet {
    pub guid: Guid,
    pub title: String,
    pub help: String,
}

/// Selectable option inside an `EFI_IFR_ONE_OF` question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiiOption {
    pub value: u64,
    pub text: String,
    pub is_default: bool,
}

/// Question-specific metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HiiQuestionKind {
    OneOf { options: Vec<HiiOption> },
    Numeric { min: u64, max: u64, step: u64 },
    CheckBox,
    String { min_len: u8, max_len: u8 },
}

/// A UEFI setup question parsed from IFR opcodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiiQuestion {
    pub question_id: u16,
    pub prompt: String,
    pub help: String,
    pub formset_title: String,
    pub form_title: String,
    pub varstore_id: u16,
    pub varstore: Option<EfiVariableId>,
    pub varstore_is_efi: bool,
    pub varstore_size: Option<usize>,
    pub varstore_attributes: Option<u32>,
    pub offset: usize,
    pub width: usize,
    pub default_value: Option<u64>,
    pub kind: HiiQuestionKind,
}

/// Clean-room IEEE 802.3 CRC-32 checksum over raw HII binary bytes.
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Decode a 4-byte `EFI_HII_PACKAGE_HEADER` into `(pkg_type, pkg_length)`.
fn decode_package_header(data: &[u8], offset: usize) -> Result<(u8, usize)> {
    let bytes = data.get(offset..offset + 4).ok_or(SceError::HiiParse {
        offset,
        message: "Truncated EFI_HII_PACKAGE_HEADER".to_string(),
    })?;
    let raw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let pkg_type = (raw >> 24) as u8;
    let pkg_len = (raw & 0x00FF_FFFF) as usize;
    Ok((pkg_type, pkg_len))
}

/// Parse a single UEFI `EFI_HII_PACKAGE_LIST` binary starting at offset 0 of `data`.
pub fn parse_hii_package_list(data: &[u8], preferred_lang: &str) -> Result<HiiDatabase> {
    let mut db = parse_hii_package_list_at(data, 0, preferred_lang)?;
    db.crc32 = Some(crc32_ieee(data));
    Ok(db)
}

fn parse_hii_package_list_at(
    data: &[u8],
    base_offset: usize,
    preferred_lang: &str,
) -> Result<HiiDatabase> {
    if data.len() < HII_PACKAGE_LIST_HEADER_LEN {
        return Err(SceError::HiiParse {
            offset: base_offset,
            message: format!(
                "HII package list too small: {} bytes (minimum {})",
                data.len(),
                HII_PACKAGE_LIST_HEADER_LEN
            ),
        });
    }

    let pkg_list_len = u32::from_le_bytes([data[16], data[17], data[18], data[19]]) as usize;
    if pkg_list_len < HII_PACKAGE_LIST_HEADER_LEN || pkg_list_len > data.len() {
        return Err(SceError::HiiParse {
            offset: base_offset + 16,
            message: format!(
                "Invalid HII PackageLength {} (available {} bytes)",
                pkg_list_len,
                data.len()
            ),
        });
    }

    let slice = &data[..pkg_list_len];
    let mut string_set = StringPackageSet::new();
    let mut form_slices: Vec<(usize, &[u8])> = Vec::new();

    let mut pos = HII_PACKAGE_LIST_HEADER_LEN;
    while pos < slice.len() {
        let (pkg_type, pkg_len) = decode_package_header(slice, pos)?;
        if pkg_len < 4 {
            return Err(SceError::HiiParse {
                offset: base_offset + pos,
                message: format!(
                    "Invalid HII package length {} (< 4) for type 0x{:02X}",
                    pkg_len, pkg_type
                ),
            });
        }
        if pos + pkg_len > slice.len() {
            return Err(SceError::HiiParse {
                offset: base_offset + pos,
                message: format!(
                    "HII package (type 0x{:02X}, len {}) extends past package list end ({})",
                    pkg_type,
                    pkg_len,
                    slice.len()
                ),
            });
        }

        let pkg = &slice[pos..pos + pkg_len];
        match pkg_type {
            EFI_HII_PACKAGE_END => break,
            EFI_HII_PACKAGE_STRINGS => {
                let table = parse_string_package(pkg, base_offset + pos)?;
                string_set.push(table);
            }
            EFI_HII_PACKAGE_FORMS => {
                form_slices.push((base_offset + pos, pkg));
            }
            _ => {
                // Skip other valid HII package types (fonts, images, GUID, etc.)
            }
        }

        pos += pkg_len;
    }

    let mut db = HiiDatabase {
        languages: string_set.languages(),
        ..HiiDatabase::default()
    };

    for (form_off, form_pkg) in form_slices {
        let parsed = parse_form_package(form_pkg, form_off, &string_set, preferred_lang)?;
        db.varstores.extend(parsed.varstores);
        db.formsets.extend(parsed.formsets);
        db.questions.extend(parsed.questions);
    }

    Ok(db)
}

/// Scan a raw binary blob (e.g., `hiidump.bin` or uncompressed firmware dump) for one or more
/// UEFI HII package lists or standalone HII string/form packages and aggregate all discovered
/// varstores, formsets, and questions.
pub fn scan_hii_packages(blob: &[u8], preferred_lang: &str) -> Result<HiiDatabase> {
    let mut aggregate = HiiDatabase {
        crc32: Some(crc32_ieee(blob)),
        ..HiiDatabase::default()
    };

    // Group standalone string and form packages sequentially so duplicate string IDs
    // from separate standalone package pairs do not overwrite one another.
    let mut pending_strings = StringPackageSet::new();
    let mut pending_forms: Vec<(usize, &[u8])> = Vec::new();

    let flush_standalone = |aggregate: &mut HiiDatabase,
                            strings: &mut StringPackageSet,
                            forms: &mut Vec<(usize, &[u8])>| {
        if forms.is_empty() && strings.tables.is_empty() {
            return;
        }
        let mut group_db = HiiDatabase {
            languages: strings.languages(),
            ..HiiDatabase::default()
        };
        for (form_off, form_pkg) in forms.drain(..) {
            if let Ok(parsed) = parse_form_package(form_pkg, form_off, strings, preferred_lang) {
                group_db.varstores.extend(parsed.varstores);
                group_db.formsets.extend(parsed.formsets);
                group_db.questions.extend(parsed.questions);
            }
        }
        *strings = StringPackageSet::new();
        aggregate.merge(group_db);
    };

    let mut pos = 0usize;
    while pos < blob.len() {
        // 1. Try matching a full EFI_HII_PACKAGE_LIST_HEADER at `pos`
        if let Some(list_len) = probe_package_list(blob, pos) {
            if let Ok(db) =
                parse_hii_package_list_at(&blob[pos..pos + list_len], pos, preferred_lang)
            {
                if !db.formsets.is_empty()
                    || !db.questions.is_empty()
                    || !db.varstores.is_empty()
                    || !db.languages.is_empty()
                {
                    flush_standalone(&mut aggregate, &mut pending_strings, &mut pending_forms);
                    aggregate.merge(db);
                    pos += list_len;
                    continue;
                }
            }
        }

        // 2. Try matching a standalone raw EFI_HII_PACKAGE_STRINGS or EFI_HII_PACKAGE_FORMS
        if pos + 4 <= blob.len() {
            if let Ok((pkg_type, pkg_len)) = decode_package_header(blob, pos) {
                if pkg_type == EFI_HII_PACKAGE_STRINGS
                    && pkg_len >= MIN_STRING_PACKAGE_HDR_LEN
                    && pos + pkg_len <= blob.len()
                    && looks_like_string_package(&blob[pos..pos + pkg_len])
                {
                    if let Ok(table) = parse_string_package(&blob[pos..pos + pkg_len], pos) {
                        if !table.strings.is_empty() {
                            // If we already collected standalone forms for the previous group,
                            // flush that group before starting a new string package group.
                            if !pending_forms.is_empty() {
                                flush_standalone(
                                    &mut aggregate,
                                    &mut pending_strings,
                                    &mut pending_forms,
                                );
                            }
                            pending_strings.push(table);
                            pos += pkg_len;
                            continue;
                        }
                    }
                } else if pkg_type == EFI_HII_PACKAGE_FORMS
                    && pkg_len >= 26
                    && pos + pkg_len <= blob.len()
                    && blob[pos + 4] == EFI_IFR_FORM_SET_OP
                {
                    // Validate structural integrity before accepting as a standalone form package
                    let empty_strings = StringPackageSet::new();
                    if let Ok(parsed) =
                        parse_form_package(&blob[pos..pos + pkg_len], pos, &empty_strings, "")
                    {
                        if !parsed.formsets.is_empty() {
                            pending_forms.push((pos, &blob[pos..pos + pkg_len]));
                            pos += pkg_len;
                            continue;
                        }
                    }
                }
            }
        }

        pos += 1;
    }

    flush_standalone(&mut aggregate, &mut pending_strings, &mut pending_forms);

    Ok(aggregate)
}

/// Fast structural probe to check if `blob[pos..]` begins with a valid `EFI_HII_PACKAGE_LIST_HEADER`.
fn probe_package_list(blob: &[u8], pos: usize) -> Option<usize> {
    if pos + HII_PACKAGE_LIST_HEADER_LEN + 4 > blob.len() {
        return None;
    }
    let pkg_list_len = u32::from_le_bytes([
        blob[pos + 16],
        blob[pos + 17],
        blob[pos + 18],
        blob[pos + 19],
    ]) as usize;

    if pkg_list_len < HII_PACKAGE_LIST_HEADER_LEN + 4 || pos + pkg_list_len > blob.len() {
        return None;
    }

    let slice = &blob[pos..pos + pkg_list_len];
    let mut cur = HII_PACKAGE_LIST_HEADER_LEN;
    let mut saw_end = false;
    let mut saw_useful = false;

    while cur < slice.len() {
        let (pkg_type, pkg_len) = decode_package_header(slice, cur).ok()?;
        if pkg_len < 4 || cur + pkg_len > slice.len() {
            return None;
        }
        match pkg_type {
            EFI_HII_PACKAGE_END => {
                if pkg_len != 4 {
                    return None;
                }
                saw_end = true;
                cur += pkg_len;
                break;
            }
            EFI_HII_PACKAGE_STRINGS => {
                if !looks_like_string_package(&slice[cur..cur + pkg_len]) {
                    return None;
                }
                saw_useful = true;
            }
            EFI_HII_PACKAGE_FORMS => {
                if pkg_len < 6 || slice[cur + 4] != EFI_IFR_FORM_SET_OP {
                    return None;
                }
                saw_useful = true;
            }
            0x01..=0x0A => {}
            _ => return None,
        }
        cur += pkg_len;
    }

    if saw_end && saw_useful && cur == slice.len() {
        Some(pkg_list_len)
    } else {
        None
    }
}

/// Heuristic check to filter out false positives when scanning raw blobs for string packages.
fn looks_like_string_package(pkg: &[u8]) -> bool {
    if pkg.len() < MIN_STRING_PACKAGE_HDR_LEN {
        return false;
    }
    let hdr_size = u32::from_le_bytes([pkg[4], pkg[5], pkg[6], pkg[7]]) as usize;
    let info_off = u32::from_le_bytes([pkg[8], pkg[9], pkg[10], pkg[11]]) as usize;
    if hdr_size < MIN_STRING_PACKAGE_HDR_LEN || hdr_size > pkg.len() {
        return false;
    }
    if info_off < hdr_size || info_off >= pkg.len() {
        return false;
    }
    let lang_slice = &pkg[46..hdr_size];
    let Some(nul_pos) = lang_slice.iter().position(|&b| b == 0) else {
        return false;
    };
    if nul_pos == 0 || nul_pos > 32 {
        return false;
    }
    lang_slice[..nul_pos]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hii::builder::{FormPackageBuilder, HiiPackageListBuilder, StringPackageBuilder};
    use crate::hii::strings::{SIBT_EXT1, SIBT_STRING_SCSU};
    use std::str::FromStr;

    fn sample_guid() -> Guid {
        Guid::from_str("ec87d643-eba4-4bb5-a1e5-3f3e36b20da9").unwrap()
    }

    fn alt_guid() -> Guid {
        Guid::from_str("45cf35f6-0d6e-4d04-856a-0370a5b16f53").unwrap()
    }

    #[test]
    fn parse_complete_hii_package_list() {
        let mut strs = StringPackageBuilder::new("en-US");
        let fs_title = strs.add_string("Advanced");
        let fs_help = strs.add_string("Advanced CPU and Chipset Settings");
        let form_title = strs.add_string("PCI Subsystem Settings");
        let q1_prompt = strs.add_string("Above 4G Decoding");
        let q1_help = strs.add_string("Enable or disable 64-bit PCI decoding");
        let opt_dis = strs.add_string("Disabled");
        let opt_en = strs.add_string("Enabled");
        let q2_prompt = strs.add_string("TDP Limit");
        let q2_help = strs.add_string("Package power limit in watts");
        let q3_prompt = strs.add_string("Fast Boot");
        let q3_help = strs.add_string("Skip memory training on warm boot");
        let q4_prompt = strs.add_string("Asset Tag");
        let q4_help = strs.add_string("System asset identifier");

        let mut form = FormPackageBuilder::new();
        form.form_set(sample_guid(), fs_title, fs_help)
            .varstore(sample_guid(), 1, 0x400, "Setup")
            .varstore_efi(2, alt_guid(), 0x0000_0007, 0x100, "CustomEfi")
            .form(0x1000, form_title)
            // Unknown scoped opcode (e.g. SUPPRESS_IF) wrapping a question
            .raw_opcode(0x0A, true, &[0x01, 0x02])
            .one_of(q1_prompt, q1_help, 0x0001, 1, 0x0042, 1)
            .one_of_option(opt_dis, 0, 1, true)
            .one_of_option(opt_en, 1, 1, false)
            .end() // end one_of
            .end() // end unknown scoped opcode
            .numeric(q2_prompt, q2_help, 0x0002, 2, 0x0010, 2, 15, 250, 5, true)
            .default_value(0, 65, 2)
            .end() // end numeric
            .checkbox(q3_prompt, q3_help, 0x0003, 1, 0x0080, true, false)
            .string_question(q4_prompt, q4_help, 0x0004, 1, 0x0100, 0, 16, false)
            .end() // end form
            .end(); // end form_set

        let mut list = HiiPackageListBuilder::new(sample_guid());
        list.add_string_package(&strs).add_form_package(&form);
        let bytes = list.build();

        let db = parse_hii_package_list(&bytes, "en-US").unwrap();
        assert_eq!(db.languages, vec!["en-US"]);
        assert_eq!(db.formsets.len(), 1);
        assert_eq!(db.formsets[0].title, "Advanced");
        assert_eq!(db.varstores.len(), 2);
        assert_eq!(
            db.varstores[0].efi_variable_id().filename(),
            "Setup-ec87d643-eba4-4bb5-a1e5-3f3e36b20da9"
        );
        assert!(!db.varstores[0].is_efi);
        assert!(db.varstores[1].is_efi);
        assert_eq!(db.varstores[1].attributes, Some(7));

        assert_eq!(db.questions.len(), 4);

        // OneOf
        let q1 = db.find_question_exact("Above 4G Decoding").unwrap();
        assert_eq!(q1.formset_title, "Advanced");
        assert_eq!(q1.form_title, "PCI Subsystem Settings");
        assert_eq!(q1.offset, 0x42);
        assert_eq!(q1.width, 1);
        assert_eq!(q1.default_value, Some(0));
        assert_eq!(
            q1.varstore.as_ref().unwrap().filename(),
            "Setup-ec87d643-eba4-4bb5-a1e5-3f3e36b20da9"
        );
        match &q1.kind {
            HiiQuestionKind::OneOf { options } => {
                assert_eq!(options.len(), 2);
                assert_eq!(options[0].text, "Disabled");
                assert!(options[0].is_default);
                assert_eq!(options[1].text, "Enabled");
                assert_eq!(options[1].value, 1);
            }
            other => panic!("Expected OneOf, got {:?}", other),
        }

        // Numeric
        let q2 = db.find_question_exact("tdp limit").unwrap();
        assert_eq!(q2.offset, 0x10);
        assert_eq!(q2.width, 2);
        assert_eq!(q2.default_value, Some(65));
        assert_eq!(
            q2.varstore.as_ref().unwrap().filename(),
            "CustomEfi-45cf35f6-0d6e-4d04-856a-0370a5b16f53"
        );
        assert_eq!(
            q2.kind,
            HiiQuestionKind::Numeric {
                min: 15,
                max: 250,
                step: 5
            }
        );

        // CheckBox
        let q3 = db.find_question_exact("Fast Boot").unwrap();
        assert_eq!(q3.width, 1);
        assert_eq!(q3.default_value, Some(1));
        assert_eq!(q3.kind, HiiQuestionKind::CheckBox);

        // String
        let q4 = db.find_question_exact("Asset Tag").unwrap();
        assert_eq!(q4.width, 32);
        assert_eq!(
            q4.kind,
            HiiQuestionKind::String {
                min_len: 0,
                max_len: 16
            }
        );

        // Substring search
        assert_eq!(db.find_questions("4g").len(), 1);
        assert_eq!(db.find_questions("").len(), 4);
    }

    #[test]
    fn string_table_blocks_and_language_fallback() {
        let mut ami = StringPackageBuilder::new("x-AMI");
        let id1 = ami.add_string("AMI Title");
        let id2 = ami.add_strings(&["First", "Second"]);
        ami.skip(3); // skips IDs 4, 5, 6
        let id7 = ami.add_string("After Skip1");
        ami.skip(300); // SIBT_SKIP2
        let id308 = ami.add_string("After Skip2");
        let dup_id = ami.duplicate(id1);
        // Add an SCSU block (skipped gracefully) + SIBT_EXT1 block (len 5) + another UCS2 string
        ami.raw_block(&[SIBT_STRING_SCSU, b'A', b'B', 0x00]);
        ami.raw_block(&[SIBT_EXT1, 0x99, 5, 0xAA, 0xBB]);
        let after_scsu_id = ami.add_string("After SCSU");

        assert_eq!(id1, 1);
        assert_eq!(id2, 2);
        assert_eq!(id7, 7);
        assert_eq!(id308, 308);
        assert_eq!(dup_id, 309);
        // Note: builder's next_id didn't track raw_block SCSU (+1), so actual parsed ID is 311
        let _ = after_scsu_id;

        let mut fr = StringPackageBuilder::new("fr-FR");
        fr.add_string("Titre FR");

        let pkg_ami = ami.build();
        let pkg_fr = fr.build();
        let t_ami = parse_string_package(&pkg_ami, 0).unwrap();
        let t_fr = parse_string_package(&pkg_fr, 0).unwrap();

        assert_eq!(t_ami.strings.get(&1).map(String::as_str), Some("AMI Title"));
        assert_eq!(t_ami.strings.get(&2).map(String::as_str), Some("First"));
        assert_eq!(t_ami.strings.get(&3).map(String::as_str), Some("Second"));
        assert_eq!(
            t_ami.strings.get(&7).map(String::as_str),
            Some("After Skip1")
        );
        assert_eq!(
            t_ami.strings.get(&308).map(String::as_str),
            Some("After Skip2")
        );
        assert_eq!(
            t_ami.strings.get(&309).map(String::as_str),
            Some("AMI Title")
        );
        assert_eq!(
            t_ami.strings.get(&311).map(String::as_str),
            Some("After SCSU")
        );

        let mut set = StringPackageSet::new();
        set.push(t_fr);
        set.push(t_ami);

        // Request "de-DE" -> falls back to "x-AMI"
        assert_eq!(set.resolve(1, "de-DE"), "AMI Title");
        // Request "fr-FR" -> uses "fr-FR" for ID 1, falls back to "x-AMI" for ID 2
        assert_eq!(set.resolve(1, "fr-FR"), "Titre FR");
        assert_eq!(set.resolve(2, "fr-FR"), "First");
        // ID 0 always resolves to empty
        assert_eq!(set.resolve(0, "fr-FR"), "");
    }

    #[test]
    fn scan_raw_blob_with_multiple_lists_and_standalone_packages() {
        // List 1
        let mut s1 = StringPackageBuilder::new("en-US");
        let t1 = s1.add_string("FormSet One");
        let q1 = s1.add_string("Setting Alpha");
        let mut f1 = FormPackageBuilder::new();
        f1.form_set(sample_guid(), t1, 0)
            .varstore(sample_guid(), 1, 0x100, "Setup")
            .checkbox(q1, 0, 1, 1, 0x05, false, false)
            .end();
        let mut list1 = HiiPackageListBuilder::new(sample_guid());
        list1.add_string_package(&s1).add_form_package(&f1);

        // Standalone raw string + form packages (no 20B package list header)
        let mut s2 = StringPackageBuilder::new("en-US");
        let t2 = s2.add_string("FormSet Two");
        let q2 = s2.add_string("Setting Beta");
        let mut f2 = FormPackageBuilder::new();
        f2.form_set(alt_guid(), t2, 0)
            .varstore(alt_guid(), 1, 0x80, "AltSetup")
            .numeric(q2, 0, 2, 1, 0x08, 4, 0, 1000, 10, false)
            .end();

        let mut blob = Vec::new();
        blob.extend_from_slice(&[0xFF, 0x00, 0xDE, 0xAD, 0xBE, 0xEF, 0x11, 0x22]);
        blob.extend_from_slice(&list1.build());
        blob.extend_from_slice(&[0xCC; 37]);
        blob.extend_from_slice(&s2.build());
        blob.extend_from_slice(&[0x55; 19]);
        blob.extend_from_slice(&f2.build());
        blob.extend_from_slice(&[0xAA; 16]);

        let db = scan_hii_packages(&blob, "en-US").unwrap();
        assert_eq!(db.formsets.len(), 2);
        assert_eq!(db.questions.len(), 2);
        assert!(db.find_question_exact("Setting Alpha").is_some());
        assert!(db.find_question_exact("Setting Beta").is_some());
    }

    #[test]
    fn malformed_and_truncated_inputs_never_panic() {
        // Empty / short package list
        assert!(parse_hii_package_list(&[], "en-US").is_err());
        assert!(parse_hii_package_list(&[0u8; 10], "en-US").is_err());

        // PackageLength exceeds buffer
        let mut bad_len = vec![0u8; 24];
        bad_len[16..20].copy_from_slice(&1000u32.to_le_bytes());
        assert!(parse_hii_package_list(&bad_len, "en-US").is_err());

        // Package with length < 4
        let mut bad_pkg = vec![0u8; 24];
        bad_pkg[16..20].copy_from_slice(&24u32.to_le_bytes());
        bad_pkg[20..24].copy_from_slice(&((0x02u32 << 24) | 2).to_le_bytes());
        assert!(parse_hii_package_list(&bad_pkg, "en-US").is_err());

        // IFR opcode with length < 2 (must error, not infinite loop)
        let mut bad_ifr_pkg = Vec::new();
        bad_ifr_pkg.extend_from_slice(&builder::encode_package_header(EFI_HII_PACKAGE_FORMS, 6));
        bad_ifr_pkg.extend_from_slice(&[0x01, 0x01]); // length == 1 < 2
        let empty_strs = StringPackageSet::new();
        assert!(parse_form_package(&bad_ifr_pkg, 0, &empty_strs, "en-US").is_err());

        // Unterminated UTF-16LE string in string package
        let mut bad_str_pkg = vec![0u8; 56];
        bad_str_pkg[0..4]
            .copy_from_slice(&builder::encode_package_header(EFI_HII_PACKAGE_STRINGS, 56));
        bad_str_pkg[4..8].copy_from_slice(&52u32.to_le_bytes()); // HdrSize
        bad_str_pkg[8..12].copy_from_slice(&52u32.to_le_bytes()); // StringInfoOffset
        bad_str_pkg[46..52].copy_from_slice(b"en-US\0");
        bad_str_pkg[52] = strings::SIBT_STRING_UCS2;
        bad_str_pkg[53..56].copy_from_slice(&[0x41, 0x00, 0x42]); // missing NUL
        assert!(parse_string_package(&bad_str_pkg, 0).is_err());

        // Scanner on garbage/empty blobs returns empty DB without panicking
        let empty_db = scan_hii_packages(&[], "en-US").unwrap();
        assert!(empty_db.questions.is_empty());
        let garbage: Vec<u8> = (0..256).map(|i| (i * 37) as u8).collect();
        let garbage_db = scan_hii_packages(&garbage, "en-US").unwrap();
        assert!(garbage_db.questions.is_empty());
    }

    #[test]
    fn varstore_efi_short_24b_and_64bit_questions() {
        let mut s = StringPackageBuilder::new("en-US");
        let fs_t = s.add_string("UEFI 2.1 FormSet");
        let q_num = s.add_string("64-bit Base Address");
        let q_chk = s.add_string("Enable Feature");

        // Construct a 24-byte short EFI_IFR_VARSTORE_EFI (no Size/Name fields)
        let mut vs_payload = Vec::new();
        vs_payload.extend_from_slice(&1u16.to_le_bytes());
        vs_payload.extend_from_slice(&sample_guid().to_le_bytes());
        vs_payload.extend_from_slice(&0x0000_0007u32.to_le_bytes());

        let mut f = FormPackageBuilder::new();
        f.form_set(sample_guid(), fs_t, 0)
            .raw_opcode(ifr::EFI_IFR_VARSTORE_EFI_OP, false, &vs_payload)
            .numeric(
                q_num,
                0,
                1,
                1,
                0x20,
                8,
                0x1_0000_0000,
                0xF_FFFF_FFFF,
                0x1000,
                true,
            )
            .default_value(0, 0x2_0000_0000, 8)
            .end()
            .checkbox(q_chk, 0, 2, 1, 0x28, false, true)
            .default_value(0, 1, 1)
            .end()
            .end();

        let mut list = HiiPackageListBuilder::new(sample_guid());
        list.add_string_package(&s).add_form_package(&f);
        let db = parse_hii_package_list(&list.build(), "en-US").unwrap();

        assert_eq!(db.varstores.len(), 1);
        assert!(db.varstores[0].is_efi);
        assert_eq!(db.varstores[0].size, 0);
        assert_eq!(db.varstores[0].name, "");

        let num = db.find_question_exact("64-bit Base Address").unwrap();
        assert_eq!(num.width, 8);
        assert_eq!(num.default_value, Some(0x2_0000_0000));
        assert_eq!(
            num.kind,
            HiiQuestionKind::Numeric {
                min: 0x1_0000_0000,
                max: 0xF_FFFF_FFFF,
                step: 0x1000
            }
        );

        let chk = db.find_question_exact("Enable Feature").unwrap();
        assert_eq!(chk.default_value, Some(1));
    }
}
