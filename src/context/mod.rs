//! Context construction and injection.

pub mod injector;
pub mod role_compiler;

pub use injector::{CharBudget, ContextConfig, ContextInjector, ContextResult};
pub use role_compiler::{RoleCompiler, RoleContext};
