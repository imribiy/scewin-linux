//! Builder helpers for constructing valid UEFI HII package list binaries.
//!
//! Useful for unit tests, integration tests, and synthetic firmware fixtures.

use crate::hii::ifr::{
    EFI_IFR_CHECKBOX_DEFAULT, EFI_IFR_CHECKBOX_OP, EFI_IFR_DEFAULT_OP, EFI_IFR_END_OP,
    EFI_IFR_FORM_OP, EFI_IFR_FORM_SET_OP, EFI_IFR_NUMERIC_OP, EFI_IFR_ONE_OF_OP,
    EFI_IFR_ONE_OF_OPTION_OP, EFI_IFR_OPTION_DEFAULT, EFI_IFR_STRING_OP, EFI_IFR_TYPE_NUM_SIZE_16,
    EFI_IFR_TYPE_NUM_SIZE_32, EFI_IFR_TYPE_NUM_SIZE_64, EFI_IFR_TYPE_NUM_SIZE_8,
    EFI_IFR_VARSTORE_EFI_OP, EFI_IFR_VARSTORE_OP,
};
use crate::hii::strings::{
    SIBT_DUPLICATE, SIBT_END, SIBT_SKIP1, SIBT_SKIP2, SIBT_STRINGS_UCS2, SIBT_STRING_UCS2,
};
use crate::hii::{EFI_HII_PACKAGE_END, EFI_HII_PACKAGE_FORMS, EFI_HII_PACKAGE_STRINGS};
use crate::types::Guid;

/// Encode a 4-byte `EFI_HII_PACKAGE_HEADER` (lower 24 bits = length, upper 8 bits = type).
pub fn encode_package_header(pkg_type: u8, length: usize) -> [u8; 4] {
    let raw = ((pkg_type as u32) << 24) | ((length as u32) & 0x00FF_FFFF);
    raw.to_le_bytes()
}

/// Builder for an `EFI_HII_PACKAGE_STRINGS` (`0x04`) package.
#[derive(Debug, Clone)]
pub struct StringPackageBuilder {
    language: String,
    blocks: Vec<u8>,
    next_id: u16,
}

impl StringPackageBuilder {
    pub fn new(language: impl Into<String>) -> Self {
        Self {
            language: language.into(),
            blocks: Vec::new(),
            next_id: 1,
        }
    }

    /// Add a single `SIBT_STRING_UCS2` string and return its assigned `EFI_STRING_ID`.
    pub fn add_string(&mut self, text: impl AsRef<str>) -> u16 {
        let id = self.next_id;
        self.blocks.push(SIBT_STRING_UCS2);
        push_ucs2_nul(&mut self.blocks, text.as_ref());
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    /// Add multiple strings in a single `SIBT_STRINGS_UCS2` block and return the first assigned ID.
    pub fn add_strings(&mut self, texts: &[&str]) -> u16 {
        let first_id = self.next_id;
        self.blocks.push(SIBT_STRINGS_UCS2);
        self.blocks
            .extend_from_slice(&(texts.len() as u16).to_le_bytes());
        for t in texts {
            push_ucs2_nul(&mut self.blocks, t);
            self.next_id = self.next_id.saturating_add(1);
        }
        first_id
    }

    /// Skip `count` string IDs using `SIBT_SKIP1` or `SIBT_SKIP2`.
    pub fn skip(&mut self, count: u16) -> &mut Self {
        if count <= u8::MAX as u16 {
            self.blocks.push(SIBT_SKIP1);
            self.blocks.push(count as u8);
        } else {
            self.blocks.push(SIBT_SKIP2);
            self.blocks.extend_from_slice(&count.to_le_bytes());
        }
        self.next_id = self.next_id.saturating_add(count);
        self
    }

    /// Duplicate an existing `target_id` into the next string ID using `SIBT_DUPLICATE`.
    pub fn duplicate(&mut self, target_id: u16) -> u16 {
        let id = self.next_id;
        self.blocks.push(SIBT_DUPLICATE);
        self.blocks.extend_from_slice(&target_id.to_le_bytes());
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    /// Append raw SIBT block bytes directly (useful for testing SCSU / extended / malformed blocks).
    pub fn raw_block(&mut self, bytes: &[u8]) -> &mut Self {
        self.blocks.extend_from_slice(bytes);
        self
    }

    /// Serialize into a complete `EFI_HII_PACKAGE_STRINGS` package (with 4-byte header).
    pub fn build(&self) -> Vec<u8> {
        let lang_bytes = self.language.as_bytes();
        let hdr_size = 46 + lang_bytes.len() + 1;
        let string_info_offset = hdr_size;
        let total_len = hdr_size + self.blocks.len() + 1; // +1 for SIBT_END

        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(&encode_package_header(EFI_HII_PACKAGE_STRINGS, total_len));
        out.extend_from_slice(&(hdr_size as u32).to_le_bytes());
        out.extend_from_slice(&(string_info_offset as u32).to_le_bytes());
        out.extend_from_slice(&[0u8; 32]); // LanguageWindow[16]
        out.extend_from_slice(&1u16.to_le_bytes()); // LanguageName
        out.extend_from_slice(lang_bytes);
        out.push(0); // NUL terminator
        out.extend_from_slice(&self.blocks);
        out.push(SIBT_END);
        out
    }
}

/// Builder for an `EFI_HII_PACKAGE_FORMS` (`0x02`) package.
#[derive(Debug, Clone, Default)]
pub struct FormPackageBuilder {
    opcodes: Vec<u8>,
}

impl FormPackageBuilder {
    pub fn new() -> Self {
        Self {
            opcodes: Vec::new(),
        }
    }

    /// Emit `EFI_IFR_FORM_SET` (opens scope).
    pub fn form_set(&mut self, guid: Guid, title_id: u16, help_id: u16) -> &mut Self {
        let mut payload = Vec::with_capacity(21);
        payload.extend_from_slice(&guid.to_le_bytes());
        payload.extend_from_slice(&title_id.to_le_bytes());
        payload.extend_from_slice(&help_id.to_le_bytes());
        payload.push(0); // Flags (0 class GUIDs)
        self.push_op(EFI_IFR_FORM_SET_OP, true, &payload);
        self
    }

    /// Emit `EFI_IFR_FORM` (opens scope).
    pub fn form(&mut self, form_id: u16, title_id: u16) -> &mut Self {
        let mut payload = Vec::with_capacity(4);
        payload.extend_from_slice(&form_id.to_le_bytes());
        payload.extend_from_slice(&title_id.to_le_bytes());
        self.push_op(EFI_IFR_FORM_OP, true, &payload);
        self
    }

    /// Emit `EFI_IFR_VARSTORE`.
    pub fn varstore(&mut self, guid: Guid, varstore_id: u16, size: u16, name: &str) -> &mut Self {
        let mut payload = Vec::with_capacity(20 + name.len() + 1);
        payload.extend_from_slice(&guid.to_le_bytes());
        payload.extend_from_slice(&varstore_id.to_le_bytes());
        payload.extend_from_slice(&size.to_le_bytes());
        payload.extend_from_slice(name.as_bytes());
        payload.push(0);
        self.push_op(EFI_IFR_VARSTORE_OP, false, &payload);
        self
    }

    /// Emit `EFI_IFR_VARSTORE_EFI`.
    pub fn varstore_efi(
        &mut self,
        varstore_id: u16,
        guid: Guid,
        attributes: u32,
        size: u16,
        name: &str,
    ) -> &mut Self {
        let mut payload = Vec::with_capacity(24 + name.len() + 1);
        payload.extend_from_slice(&varstore_id.to_le_bytes());
        payload.extend_from_slice(&guid.to_le_bytes());
        payload.extend_from_slice(&attributes.to_le_bytes());
        payload.extend_from_slice(&size.to_le_bytes());
        payload.extend_from_slice(name.as_bytes());
        payload.push(0);
        self.push_op(EFI_IFR_VARSTORE_EFI_OP, false, &payload);
        self
    }

    /// Emit `EFI_IFR_ONE_OF` (opens scope for options and defaults).
    #[allow(clippy::too_many_arguments)]
    pub fn one_of(
        &mut self,
        prompt_id: u16,
        help_id: u16,
        question_id: u16,
        varstore_id: u16,
        offset: u16,
        width: u8,
    ) -> &mut Self {
        let mut payload =
            encode_question_header(prompt_id, help_id, question_id, varstore_id, offset);
        payload.push(encode_size_flag(width));
        self.push_op(EFI_IFR_ONE_OF_OP, true, &payload);
        self
    }

    /// Emit `EFI_IFR_ONE_OF_OPTION` inside a `one_of` scope.
    pub fn one_of_option(
        &mut self,
        text_id: u16,
        value: u64,
        width: u8,
        is_default: bool,
    ) -> &mut Self {
        let (val_type, byte_width) = encode_value_type(width);
        let mut payload = Vec::with_capacity(4 + byte_width);
        payload.extend_from_slice(&text_id.to_le_bytes());
        payload.push(if is_default {
            EFI_IFR_OPTION_DEFAULT
        } else {
            0
        });
        payload.push(val_type);
        payload.extend_from_slice(&value.to_le_bytes()[..byte_width]);
        self.push_op(EFI_IFR_ONE_OF_OPTION_OP, false, &payload);
        self
    }

    /// Emit `EFI_IFR_NUMERIC`.
    #[allow(clippy::too_many_arguments)]
    pub fn numeric(
        &mut self,
        prompt_id: u16,
        help_id: u16,
        question_id: u16,
        varstore_id: u16,
        offset: u16,
        width: u8,
        min: u64,
        max: u64,
        step: u64,
        has_scope: bool,
    ) -> &mut Self {
        let (_, byte_width) = encode_value_type(width);
        let mut payload =
            encode_question_header(prompt_id, help_id, question_id, varstore_id, offset);
        payload.push(encode_size_flag(width));
        payload.extend_from_slice(&min.to_le_bytes()[..byte_width]);
        payload.extend_from_slice(&max.to_le_bytes()[..byte_width]);
        payload.extend_from_slice(&step.to_le_bytes()[..byte_width]);
        self.push_op(EFI_IFR_NUMERIC_OP, has_scope, &payload);
        self
    }

    /// Emit `EFI_IFR_CHECKBOX`.
    #[allow(clippy::too_many_arguments)]
    pub fn checkbox(
        &mut self,
        prompt_id: u16,
        help_id: u16,
        question_id: u16,
        varstore_id: u16,
        offset: u16,
        default_checked: bool,
        has_scope: bool,
    ) -> &mut Self {
        let mut payload =
            encode_question_header(prompt_id, help_id, question_id, varstore_id, offset);
        payload.push(if default_checked {
            EFI_IFR_CHECKBOX_DEFAULT
        } else {
            0
        });
        self.push_op(EFI_IFR_CHECKBOX_OP, has_scope, &payload);
        self
    }

    /// Emit `EFI_IFR_STRING`.
    #[allow(clippy::too_many_arguments)]
    pub fn string_question(
        &mut self,
        prompt_id: u16,
        help_id: u16,
        question_id: u16,
        varstore_id: u16,
        offset: u16,
        min_len: u8,
        max_len: u8,
        has_scope: bool,
    ) -> &mut Self {
        let mut payload =
            encode_question_header(prompt_id, help_id, question_id, varstore_id, offset);
        payload.push(min_len);
        payload.push(max_len);
        payload.push(0); // Flags
        self.push_op(EFI_IFR_STRING_OP, has_scope, &payload);
        self
    }

    /// Emit `EFI_IFR_DEFAULT` inside a question scope.
    pub fn default_value(&mut self, default_id: u16, value: u64, width: u8) -> &mut Self {
        let (val_type, byte_width) = encode_value_type(width);
        let mut payload = Vec::with_capacity(3 + byte_width);
        payload.extend_from_slice(&default_id.to_le_bytes());
        payload.push(val_type);
        payload.extend_from_slice(&value.to_le_bytes()[..byte_width]);
        self.push_op(EFI_IFR_DEFAULT_OP, false, &payload);
        self
    }

    /// Emit `EFI_IFR_END`.
    pub fn end(&mut self) -> &mut Self {
        self.push_op(EFI_IFR_END_OP, false, &[]);
        self
    }

    /// Emit an arbitrary IFR opcode (useful for testing unknown opcodes and nested scopes).
    pub fn raw_opcode(&mut self, opcode: u8, scope: bool, payload: &[u8]) -> &mut Self {
        self.push_op(opcode, scope, payload);
        self
    }

    /// Serialize into a complete `EFI_HII_PACKAGE_FORMS` package (with 4-byte header).
    pub fn build(&self) -> Vec<u8> {
        let total_len = 4 + self.opcodes.len();
        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(&encode_package_header(EFI_HII_PACKAGE_FORMS, total_len));
        out.extend_from_slice(&self.opcodes);
        out
    }

    fn push_op(&mut self, opcode: u8, scope: bool, payload: &[u8]) {
        let total_len = (2 + payload.len()) as u8;
        let len_and_scope = (total_len & 0x7F) | if scope { 0x80 } else { 0 };
        self.opcodes.push(opcode);
        self.opcodes.push(len_and_scope);
        self.opcodes.extend_from_slice(payload);
    }
}

/// Builder for a complete UEFI HII Package List (`EFI_HII_PACKAGE_LIST_HEADER` + packages + `END`).
#[derive(Debug, Clone)]
pub struct HiiPackageListBuilder {
    guid: Guid,
    packages: Vec<Vec<u8>>,
}

impl HiiPackageListBuilder {
    pub fn new(guid: Guid) -> Self {
        Self {
            guid,
            packages: Vec::new(),
        }
    }

    pub fn add_string_package(&mut self, pkg: &StringPackageBuilder) -> &mut Self {
        self.packages.push(pkg.build());
        self
    }

    pub fn add_form_package(&mut self, pkg: &FormPackageBuilder) -> &mut Self {
        self.packages.push(pkg.build());
        self
    }

    pub fn add_raw_package(&mut self, pkg_bytes: Vec<u8>) -> &mut Self {
        self.packages.push(pkg_bytes);
        self
    }

    /// Serialize into a complete `EFI_HII_PACKAGE_LIST` binary ending with `EFI_HII_PACKAGE_END`.
    pub fn build(&self) -> Vec<u8> {
        let packages_len: usize = self.packages.iter().map(Vec::len).sum();
        let total_len = 20 + packages_len + 4; // 20B list header + packages + 4B END package

        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(&self.guid.to_le_bytes());
        out.extend_from_slice(&(total_len as u32).to_le_bytes());
        for pkg in &self.packages {
            out.extend_from_slice(pkg);
        }
        out.extend_from_slice(&encode_package_header(EFI_HII_PACKAGE_END, 4));
        out
    }
}

fn push_ucs2_nul(buf: &mut Vec<u8>, s: &str) {
    for unit in s.encode_utf16() {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
}

fn encode_question_header(
    prompt_id: u16,
    help_id: u16,
    question_id: u16,
    varstore_id: u16,
    offset: u16,
) -> Vec<u8> {
    let mut v = Vec::with_capacity(11);
    v.extend_from_slice(&prompt_id.to_le_bytes());
    v.extend_from_slice(&help_id.to_le_bytes());
    v.extend_from_slice(&question_id.to_le_bytes());
    v.extend_from_slice(&varstore_id.to_le_bytes());
    v.extend_from_slice(&offset.to_le_bytes());
    v.push(0); // Question.Flags
    v
}

fn encode_size_flag(width: u8) -> u8 {
    match width {
        1 => 0,
        2 => 1,
        4 => 2,
        _ => 3,
    }
}

fn encode_value_type(width: u8) -> (u8, usize) {
    match width {
        1 => (EFI_IFR_TYPE_NUM_SIZE_8, 1),
        2 => (EFI_IFR_TYPE_NUM_SIZE_16, 2),
        4 => (EFI_IFR_TYPE_NUM_SIZE_32, 4),
        _ => (EFI_IFR_TYPE_NUM_SIZE_64, 8),
    }
}
