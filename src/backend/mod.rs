//! Execution backends: clean-room native Linux engine and optional BYOB `SCELNX` wrapper.

pub mod byob;
pub mod native;

pub use byob::{translate_to_scelnx_args, ByobConfig, ByobExecutionResult, ByobRequest};
pub use native::{
    apply_import, export_to_script, get_setting, plan_import, set_setting, ImportPlan,
    ImportReport, SettingLookup,
};

#[cfg(test)]
mod tests;
