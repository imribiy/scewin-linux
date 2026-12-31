//! Safe, bounds-checked byte-level patching for UEFI variables.

use crate::error::{Result, SceError};
use crate::types::{EfiVariable, EfiVariableId};

/// A single bounded byte-range patch targeting a specific UEFI variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VarPatch {
    pub var_id: EfiVariableId,
    pub offset: usize,
    pub new_bytes: Vec<u8>,
    pub label: String,
}

/// Apply `patches` to `var` with strict bounds checking and atomic validation.
///
/// Every patch is validated against `var.id` and `var.data.len()` before any
/// byte in `var.data` is modified. This function never resizes `var.data`.
pub fn apply_patches_to_var(var: &mut EfiVariable, patches: &[VarPatch]) -> Result<()> {
    let data_len = var.data.len();

    // First pass: validate all patches and reject overlapping byte ranges before mutating anything.
    let mut ranges: Vec<(usize, usize, &str)> = Vec::with_capacity(patches.len());
    for patch in patches {
        if patch.var_id != var.id {
            return Err(SceError::InvalidValue(format!(
                "Patch '{}' targets variable '{}', but was applied to '{}'",
                patch.label, patch.var_id, var.id
            )));
        }

        let width = patch.new_bytes.len();
        let end = patch
            .offset
            .checked_add(width)
            .ok_or_else(|| SceError::OutOfBounds {
                var: var.id.to_string(),
                offset: patch.offset,
                width,
                len: data_len,
            })?;

        if end > data_len {
            return Err(SceError::OutOfBounds {
                var: var.id.to_string(),
                offset: patch.offset,
                width,
                len: data_len,
            });
        }

        ranges.push((patch.offset, end, patch.label.as_str()));
    }

    ranges.sort_by_key(|&(start, end, _)| (start, end));
    for pair in ranges.windows(2) {
        let (s1, e1, l1) = pair[0];
        let (s2, e2, l2) = pair[1];
        if s2 < e1 {
            return Err(SceError::InvalidValue(format!(
                "Overlapping patches on '{}': '{}' [0x{:X}..0x{:X}) overlaps '{}' [0x{:X}..0x{:X})",
                var.id, l1, s1, e1, l2, s2, e2
            )));
        }
    }

    // Second pass: apply all validated patches in order.
    for patch in patches {
        var.write_bytes(patch.offset, &patch.new_bytes)?;
    }

    Ok(())
}
