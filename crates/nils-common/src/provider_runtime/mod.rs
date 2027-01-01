pub mod accounts;
pub mod active_guard;
pub mod agy;
pub mod auth;
pub mod config;
pub mod error;
pub mod exec;
pub mod json;
pub mod jwt;
pub mod paths;
pub mod persistence;
pub mod profile;
pub mod remote;

pub use error::{CoreError, CoreErrorCategory, ProviderCategoryHint};
pub use exec::ExecOptions;
pub use profile::{
    ExecInvocation, ExecProfile, HomePathSelection, PathsProfile, ProviderDefaults,
    ProviderEnvKeys, ProviderProfile,
};
