//! Context construction, typed-memory compilation, and injection.

pub mod compiler;
pub mod injector;

pub use crate::adapter::{
    CheckArtifactFields, CompileRole, CompiledContext, CompiledItem, DiffArtifactFields,
    MissingItem, MissingReason,
};
pub use compiler::{
    compile, compile_at_anchor, QueryTypedForCompileRequest, QueryTypedForCompileResponse,
    TypedMemoryStore,
};
pub use injector::{CharBudget, ContextConfig, ContextInjector, ContextResult};
