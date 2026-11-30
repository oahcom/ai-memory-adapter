//! Context construction and injection.

pub mod compile;
pub mod injector;

pub use compile::{CompileRequest, CompileResult, ContextCompiler};
pub use injector::{CharBudget, ContextConfig, ContextInjector, ContextResult};
