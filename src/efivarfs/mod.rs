//! Linux `efivarfs` storage engine, `FS_IMMUTABLE_FL` handling, safe variable
//! patching, and checksum-verified backup/rollback.

pub mod backup;
pub mod immutable;
pub mod patch;
pub mod store;

pub use backup::{BackupEntry, BackupManager, BackupManifest};
pub use immutable::ImmutableGuard;
pub use patch::{apply_patches_to_var, VarPatch};
pub use store::{
    EfiVarStore, EfivarfsStatus, MemoryEfivarStore, SysEfivarfsStore, DEFAULT_EFIVARS_DIR,
};

#[cfg(test)]
mod tests;
