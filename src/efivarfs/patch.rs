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

    // First pass: validate all patches before mutating anything.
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
    }

    // Second pass: apply all validated patches in order.
    for patch in patches {
        var.write_bytes(patch.offset, &patch.new_bytes)?;
    }

    Ok(())
}
