//! Context construction and injection.

pub mod compile;
pub mod injector;

pub use compile::{compile_context, AnchorsResult, BudgetResult, CompileRequest, CompileResult};
pub use injector::{CharBudget, ContextConfig, ContextInjector, ContextResult};
