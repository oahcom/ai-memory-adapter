//! Context construction and injection.

pub mod compile;
pub(crate) mod exposure;
pub mod injector;
pub mod policy;
pub mod wire;

pub use compile::{CompileRequest, CompileResult, ContextCompiler};
pub use injector::{CharBudget, ContextConfig, ContextInjector, ContextResult};
pub use policy::{
    DEFAULT_REVIEWER_MAX_CHARS, DEFAULT_TYPED_CONTEXT_MAX_CHARS, MAX_CONTEXT_CHARS,
    REVIEWER_POLICY_VERSION,
};
