//! Context construction and injection.

pub mod compiler;
pub mod injector;

pub use injector::{CharBudget, ContextConfig, ContextInjector, ContextResult};
