//! Clean-room UEFI IFR Form Package (`EFI_HII_PACKAGE_FORMS`, type `0x02`) parser.
//!
//! Derived from UEFI Specification v2.10, Chapter 34 (Internal Forms Representation).

use crate::error::{Result, SceError};
use crate::hii::strings::StringPackageSet;
use crate::hii::{HiiFormSet, HiiOption, HiiQuestion, HiiQuestionKind, HiiVarStore};
use crate::types::Guid;
use std::collections::HashMap;

/// UEFI IFR opcode constants (UEFI Spec v2.10, Section 34.3.8).
pub const EFI_IFR_FORM_OP: u8 = 0x01;
pub const EFI_IFR_ONE_OF_OP: u8 = 0x05;
pub const EFI_IFR_CHECKBOX_OP: u8 = 0x06;
pub const EFI_IFR_NUMERIC_OP: u8 = 0x07;
pub const EFI_IFR_ONE_OF_OPTION_OP: u8 = 0x09;
pub const EFI_IFR_FORM_SET_OP: u8 = 0x0E;
pub const EFI_IFR_STRING_OP: u8 = 0x1C;
pub const EFI_IFR_VARSTORE_OP: u8 = 0x24;
pub const EFI_IFR_VARSTORE_EFI_OP: u8 = 0x26;
pub const EFI_IFR_END_OP: u8 = 0x29;
pub const EFI_IFR_DEFAULT_OP: u8 = 0x5B;

/// `EFI_IFR_ONE_OF_OPTION` flags.
pub const EFI_IFR_OPTION_DEFAULT: u8 = 0x10;
/// `EFI_IFR_CHECKBOX` flags.
pub const EFI_IFR_CHECKBOX_DEFAULT: u8 = 0x01;

/// `EFI_IFR_TYPE_*` value encoding tags.
pub const EFI_IFR_TYPE_NUM_SIZE_8: u8 = 0x00;
pub const EFI_IFR_TYPE_NUM_SIZE_16: u8 = 0x01;
pub const EFI_IFR_TYPE_NUM_SIZE_32: u8 = 0x02;
pub const EFI_IFR_TYPE_NUM_SIZE_64: u8 = 0x03;
pub const EFI_IFR_TYPE_BOOLEAN: u8 = 0x04;

/// Parsed result of a single `EFI_HII_PACKAGE_FORMS` package.
#[derive(Debug, Default)]
pub struct ParsedFormPackage {
    pub varstores: Vec<HiiVarStore>,
    pub formsets: Vec<HiiFormSet>,
    pub questions: Vec<HiiQuestion>,
}

enum ScopeEntry {
    FormSet,
    Form,
    Question(Box<HiiQuestion>),
    Other,
}

struct QuestionHeader {
    prompt_id: u16,
    help_id: u16,
    question_id: u16,
    varstore_id: u16,
    var_offset: u16,
}

/// Parse a complete `EFI_HII_PACKAGE_FORMS` package slice (including the 4-byte package header).
pub fn parse_form_package(
    pkg: &[u8],
    base_offset: usize,
    strings: &StringPackageSet,
    preferred_lang: &str,
) -> Result<ParsedFormPackage> {
    if pkg.len() < 4 {
        return Err(SceError::HiiParse {
            offset: base_offset,
            message: format!("Form package too small: {} bytes", pkg.len()),
        });
    }

    let mut out = ParsedFormPackage::default();
    let mut scope_stack: Vec<ScopeEntry> = Vec::new();
    let mut current_formset_title = String::new();
    let mut current_form_title = String::new();

    let mut pos = 4usize;
    while pos < pkg.len() {
        if pos + 2 > pkg.len() {
            return Err(SceError::HiiParse {
                offset: base_offset + pos,
                message: "Truncated IFR opcode header".to_string(),
            });
        }

        let opcode = pkg[pos];
        let len_and_scope = pkg[pos + 1];
        let length = (len_and_scope & 0x7F) as usize;
        let has_scope = (len_and_scope & 0x80) != 0;

        if length < 2 {
            return Err(SceError::HiiParse {
                offset: base_offset + pos,
                message: format!(
                    "Invalid IFR opcode 0x{:02X} length {} (< 2)",
                    opcode, length
                ),
            });
        }
        if pos + length > pkg.len() {
            return Err(SceError::HiiParse {
                offset: base_offset + pos,
                message: format!(
                    "IFR opcode 0x{:02X} length {} extends past package end ({})",
                    opcode,
                    length,
                    pkg.len()
                ),
            });
        }

        let op = &pkg[pos..pos + length];
        let op_abs = base_offset + pos;

        match opcode {
            EFI_IFR_FORM_SET_OP => {
                if op.len() < 22 {
                    return Err(SceError::HiiParse {
                        offset: op_abs,
                        message: format!("Truncated EFI_IFR_FORM_SET ({} bytes)", op.len()),
                    });
                }
                let guid = read_guid(op, 2, op_abs)?;
                let title_id = read_u16_le(op, 18, op_abs)?;
                let help_id = read_u16_le(op, 20, op_abs)?;
                let title = strings.resolve(title_id, preferred_lang);
                let help = strings.resolve(help_id, preferred_lang);

                current_formset_title = title.clone();
                current_form_title.clear();
                out.formsets.push(HiiFormSet { guid, title, help });

                if has_scope {
                    scope_stack.push(ScopeEntry::FormSet);
                }
            }

            EFI_IFR_FORM_OP => {
                if op.len() < 6 {
                    return Err(SceError::HiiParse {
                        offset: op_abs,
                        message: format!("Truncated EFI_IFR_FORM ({} bytes)", op.len()),
                    });
                }
                let _form_id = read_u16_le(op, 2, op_abs)?;
                let title_id = read_u16_le(op, 4, op_abs)?;
                current_form_title = strings.resolve(title_id, preferred_lang);

                if has_scope {
                    scope_stack.push(ScopeEntry::Form);
                }
            }

            EFI_IFR_VARSTORE_OP => {
                if op.len() < 22 {
                    return Err(SceError::HiiParse {
                        offset: op_abs,
                        message: format!("Truncated EFI_IFR_VARSTORE ({} bytes)", op.len()),
                    });
                }
                let guid = read_guid(op, 2, op_abs)?;
                let id = read_u16_le(op, 18, op_abs)?;
                let size = read_u16_le(op, 20, op_abs)?;
                let name = read_ascii_nul(&op[22..]);

                out.varstores.push(HiiVarStore {
                    id,
                    guid,
                    name,
                    size,
                    attributes: None,
                    is_efi: false,
                });

                if has_scope {
                    scope_stack.push(ScopeEntry::Other);
                }
            }

            EFI_IFR_VARSTORE_EFI_OP => {
                if op.len() < 24 {
                    return Err(SceError::HiiParse {
                        offset: op_abs,
                        message: format!("Truncated EFI_IFR_VARSTORE_EFI ({} bytes)", op.len()),
                    });
                }
                let id = read_u16_le(op, 2, op_abs)?;
                let guid = read_guid(op, 4, op_abs)?;
                let attributes = read_u32_le(op, 20, op_abs)?;
                let (size, name) = if op.len() >= 26 {
                    let sz = read_u16_le(op, 24, op_abs)?;
                    let nm = if op.len() > 26 {
                        read_ascii_nul(&op[26..])
                    } else {
                        String::new()
                    };
                    (sz, nm)
                } else {
                    (0, String::new())
                };

                out.varstores.push(HiiVarStore {
                    id,
                    guid,
                    name,
                    size,
                    attributes: Some(attributes),
                    is_efi: true,
                });

                if has_scope {
                    scope_stack.push(ScopeEntry::Other);
                }
            }

            EFI_IFR_ONE_OF_OP => {
                if op.len() < 14 {
                    return Err(SceError::HiiParse {
                        offset: op_abs,
                        message: format!("Truncated EFI_IFR_ONE_OF ({} bytes)", op.len()),
                    });
                }
                let qh = parse_question_header(op, op_abs)?;
                let width = decode_size_flag(op[13] & 0x03);
                let question = HiiQuestion {
                    question_id: qh.question_id,
                    prompt: strings.resolve(qh.prompt_id, preferred_lang),
                    help: strings.resolve(qh.help_id, preferred_lang),
                    formset_title: current_formset_title.clone(),
                    form_title: current_form_title.clone(),
                    varstore_id: qh.varstore_id,
                    varstore: None,
                    varstore_is_efi: false,
                    varstore_size: None,
                    varstore_attributes: None,
                    offset: qh.var_offset as usize,
                    width,
                    default_value: None,
                    kind: HiiQuestionKind::OneOf {
                        options: Vec::new(),
                    },
                };
                if has_scope {
                    scope_stack.push(ScopeEntry::Question(Box::new(question)));
                } else {
                    out.questions.push(question);
                }
            }

            EFI_IFR_ONE_OF_OPTION_OP => {
                if op.len() < 6 {
                    return Err(SceError::HiiParse {
                        offset: op_abs,
                        message: format!("Truncated EFI_IFR_ONE_OF_OPTION ({} bytes)", op.len()),
                    });
                }
                let text_id = read_u16_le(op, 2, op_abs)?;
                let flags = op[4];
                let val_type = op[5];
                let is_default = (flags & EFI_IFR_OPTION_DEFAULT) != 0;

                if let Some(value) = read_typed_value(op, 6, val_type, op_abs)? {
                    let text = strings.resolve(text_id, preferred_lang);
                    if let Some(q) = innermost_question_mut(&mut scope_stack) {
                        if let HiiQuestionKind::OneOf { ref mut options } = q.kind {
                            options.push(HiiOption {
                                value,
                                text,
                                is_default,
                            });
                        }
                        if is_default && q.default_value.is_none() {
                            q.default_value = Some(value);
                        }
                    }
                }

                if has_scope {
                    scope_stack.push(ScopeEntry::Other);
                }
            }

            EFI_IFR_NUMERIC_OP => {
                if op.len() < 14 {
                    return Err(SceError::HiiParse {
                        offset: op_abs,
                        message: format!("Truncated EFI_IFR_NUMERIC ({} bytes)", op.len()),
                    });
                }
                let qh = parse_question_header(op, op_abs)?;
                let width = decode_size_flag(op[13] & 0x03);
                let needed = 14 + width * 3;
                if op.len() < needed {
                    return Err(SceError::HiiParse {
                        offset: op_abs,
                        message: format!(
                            "Truncated EFI_IFR_NUMERIC data: {} bytes (need {})",
                            op.len(),
                            needed
                        ),
                    });
                }
                let min = read_uint_width(op, 14, width, op_abs)?;
                let max = read_uint_width(op, 14 + width, width, op_abs)?;
                let step = read_uint_width(op, 14 + width * 2, width, op_abs)?;

                let question = HiiQuestion {
                    question_id: qh.question_id,
                    prompt: strings.resolve(qh.prompt_id, preferred_lang),
                    help: strings.resolve(qh.help_id, preferred_lang),
                    formset_title: current_formset_title.clone(),
                    form_title: current_form_title.clone(),
                    varstore_id: qh.varstore_id,
                    varstore: None,
                    varstore_is_efi: false,
                    varstore_size: None,
                    varstore_attributes: None,
                    offset: qh.var_offset as usize,
                    width,
                    default_value: None,
                    kind: HiiQuestionKind::Numeric { min, max, step },
                };
                if has_scope {
                    scope_stack.push(ScopeEntry::Question(Box::new(question)));
                } else {
                    out.questions.push(question);
                }
            }

            EFI_IFR_CHECKBOX_OP => {
                if op.len() < 14 {
                    return Err(SceError::HiiParse {
                        offset: op_abs,
                        message: format!("Truncated EFI_IFR_CHECKBOX ({} bytes)", op.len()),
                    });
                }
                let qh = parse_question_header(op, op_abs)?;
                let flags = op[13];
                let default_value = if (flags & EFI_IFR_CHECKBOX_DEFAULT) != 0 {
                    Some(1)
                } else {
                    None
                };

                let question = HiiQuestion {
                    question_id: qh.question_id,
                    prompt: strings.resolve(qh.prompt_id, preferred_lang),
                    help: strings.resolve(qh.help_id, preferred_lang),
                    formset_title: current_formset_title.clone(),
                    form_title: current_form_title.clone(),
                    varstore_id: qh.varstore_id,
                    varstore: None,
                    varstore_is_efi: false,
                    varstore_size: None,
                    varstore_attributes: None,
                    offset: qh.var_offset as usize,
                    width: 1,
                    default_value,
                    kind: HiiQuestionKind::CheckBox,
                };
                if has_scope {
                    scope_stack.push(ScopeEntry::Question(Box::new(question)));
                } else {
                    out.questions.push(question);
                }
            }

            EFI_IFR_STRING_OP => {
                if op.len() < 16 {
                    return Err(SceError::HiiParse {
                        offset: op_abs,
                        message: format!("Truncated EFI_IFR_STRING ({} bytes)", op.len()),
                    });
                }
                let qh = parse_question_header(op, op_abs)?;
                let min_len = op[13];
                let max_len = op[14];
                // UEFI HII strings are stored as UCS-2 (UTF-16LE): 2 bytes per character.
                let width = (max_len as usize) * 2;

                let question = HiiQuestion {
                    question_id: qh.question_id,
                    prompt: strings.resolve(qh.prompt_id, preferred_lang),
                    help: strings.resolve(qh.help_id, preferred_lang),
                    formset_title: current_formset_title.clone(),
                    form_title: current_form_title.clone(),
                    varstore_id: qh.varstore_id,
                    varstore: None,
                    varstore_is_efi: false,
                    varstore_size: None,
                    varstore_attributes: None,
                    offset: qh.var_offset as usize,
                    width,
                    default_value: None,
                    kind: HiiQuestionKind::String { min_len, max_len },
                };
                if has_scope {
                    scope_stack.push(ScopeEntry::Question(Box::new(question)));
                } else {
                    out.questions.push(question);
                }
            }

            EFI_IFR_DEFAULT_OP => {
                if op.len() < 5 {
                    return Err(SceError::HiiParse {
                        offset: op_abs,
                        message: format!("Truncated EFI_IFR_DEFAULT ({} bytes)", op.len()),
                    });
                }
                let default_id = read_u16_le(op, 2, op_abs)?;
                let val_type = op[4];

                if let Some(value) = read_typed_value(op, 5, val_type, op_abs)? {
                    if let Some(q) = innermost_question_mut(&mut scope_stack) {
                        // Prefer Standard Default (0x0000), or fill if unset.
                        if default_id == 0 || q.default_value.is_none() {
                            q.default_value = Some(value);
                        }
                    }
                }

                if has_scope {
                    scope_stack.push(ScopeEntry::Other);
                }
            }

            EFI_IFR_END_OP => {
                if let Some(entry) = scope_stack.pop() {
                    match entry {
                        ScopeEntry::Question(q) => out.questions.push(*q),
                        ScopeEntry::Form => current_form_title.clear(),
                        ScopeEntry::FormSet => {
                            current_formset_title.clear();
                            current_form_title.clear();
                        }
                        ScopeEntry::Other => {}
                    }
                }
            }

            // Unknown opcode: skip safely using `length`, preserving scope balance.
            _ => {
                if has_scope {
                    scope_stack.push(ScopeEntry::Other);
                }
            }
        }

        pos += length;
    }

    // Reject unclosed scopes (missing EFI_IFR_END) instead of silently accepting truncated IFR.
    if !scope_stack.is_empty() {
        return Err(SceError::HiiParse {
            offset: base_offset + pos,
            message: format!(
                "Unclosed IFR scope(s): {} missing EFI_IFR_END opcode(s)",
                scope_stack.len()
            ),
        });
    }

    // Resolve varstore_id -> HiiVarStore metadata for all questions in this form package.
    let varstore_map: HashMap<u16, &HiiVarStore> =
        out.varstores.iter().map(|vs| (vs.id, vs)).collect();
    for q in &mut out.questions {
        if q.varstore_id != 0 {
            if let Some(vs) = varstore_map.get(&q.varstore_id) {
                q.varstore = Some(vs.efi_variable_id());
                q.varstore_is_efi = vs.is_efi;
                q.varstore_size = if vs.size > 0 {
                    Some(vs.size as usize)
                } else {
                    None
                };
                q.varstore_attributes = vs.attributes;
            }
        }
    }

    Ok(out)
}

fn innermost_question_mut(stack: &mut [ScopeEntry]) -> Option<&mut HiiQuestion> {
    for entry in stack.iter_mut().rev() {
        if let ScopeEntry::Question(ref mut q) = entry {
            return Some(q.as_mut());
        }
    }
    None
}

fn parse_question_header(op: &[u8], op_abs: usize) -> Result<QuestionHeader> {
    if op.len() < 13 {
        return Err(SceError::HiiParse {
            offset: op_abs,
            message: format!("Truncated EFI_IFR_QUESTION_HEADER ({} bytes)", op.len()),
        });
    }
    Ok(QuestionHeader {
        prompt_id: read_u16_le(op, 2, op_abs)?,
        help_id: read_u16_le(op, 4, op_abs)?,
        question_id: read_u16_le(op, 6, op_abs)?,
        varstore_id: read_u16_le(op, 8, op_abs)?,
        var_offset: read_u16_le(op, 10, op_abs)?,
    })
}

fn decode_size_flag(code: u8) -> usize {
    match code & 0x03 {
        0 => 1,
        1 => 2,
        2 => 4,
        _ => 8,
    }
}

fn read_typed_value(op: &[u8], offset: usize, val_type: u8, op_abs: usize) -> Result<Option<u64>> {
    let width = match val_type {
        EFI_IFR_TYPE_NUM_SIZE_8 | EFI_IFR_TYPE_BOOLEAN => 1,
        EFI_IFR_TYPE_NUM_SIZE_16 => 2,
        EFI_IFR_TYPE_NUM_SIZE_32 => 4,
        EFI_IFR_TYPE_NUM_SIZE_64 => 8,
        // Non-integer types (time, date, string, buffer, etc.) are skipped gracefully
        _ => return Ok(None),
    };
    let v = read_uint_width(op, offset, width, op_abs)?;
    Ok(Some(v))
}

fn read_uint_width(data: &[u8], offset: usize, width: usize, op_abs: usize) -> Result<u64> {
    let slice = data.get(offset..offset + width).ok_or(SceError::HiiParse {
        offset: op_abs + offset,
        message: format!("Truncated {}-byte integer value in IFR opcode", width),
    })?;
    let mut buf = [0u8; 8];
    buf[..width].copy_from_slice(slice);
    Ok(u64::from_le_bytes(buf))
}

fn read_u16_le(data: &[u8], offset: usize, op_abs: usize) -> Result<u16> {
    let bytes = data.get(offset..offset + 2).ok_or(SceError::HiiParse {
        offset: op_abs + offset,
        message: "Truncated u16 in IFR opcode".to_string(),
    })?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32_le(data: &[u8], offset: usize, op_abs: usize) -> Result<u32> {
    let bytes = data.get(offset..offset + 4).ok_or(SceError::HiiParse {
        offset: op_abs + offset,
        message: "Truncated u32 in IFR opcode".to_string(),
    })?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_guid(data: &[u8], offset: usize, op_abs: usize) -> Result<Guid> {
    let bytes = data.get(offset..offset + 16).ok_or(SceError::HiiParse {
        offset: op_abs + offset,
        message: "Truncated GUID in IFR opcode".to_string(),
    })?;
    let mut arr = [0u8; 16];
    arr.copy_from_slice(bytes);
    Ok(Guid::from_le_bytes(arr))
}

fn read_ascii_nul(slice: &[u8]) -> String {
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).into_owned()
}
