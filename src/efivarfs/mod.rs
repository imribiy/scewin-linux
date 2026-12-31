//! Linux `efivarfs` storage engine, `FS_IMMUTABLE_FL` handling, safe variable
//! patching, and checksum-verified backup/rollback.

pub mod backup;
pub(crate) mod dirfd;
pub mod immutable;
pub mod patch;
pub mod store;

pub use backup::{
    transactional_write_vars, unique_backup_dir, BackupEntry, BackupManager, BackupManifest,
};
pub use dirfd::write_regular_file_no_follow;
pub use immutable::ImmutableGuard;
pub use patch::{apply_patches_to_var, VarPatch};
pub use store::{
    EfiVarStore, EfivarfsStatus, MemoryEfivarStore, SysEfivarfsStore, DEFAULT_EFIVARS_DIR,
};

#[cfg(test)]
mod tests;
