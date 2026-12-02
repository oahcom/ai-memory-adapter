//! AI Memory Adapter.
//!
//! The loop driver and sandbox broker are deterministic orchestration
//! boundaries. They do not perform network or model operations.

pub mod adapter;
pub mod authority;
pub mod broker_store;
pub mod capability;
pub mod context;
pub mod convergence;
pub mod convergence_intake;
pub mod loop_closure;
pub mod loop_dispatch;
pub mod loop_driver;
pub mod provenance;
pub mod publish_executor;
pub mod review_context;
pub mod review_verdict;
pub mod rotate;
pub mod sandbox_broker;
pub mod so_mcp_authority;
pub mod storage;

#[cfg(any(test, feature = "test-support"))]
pub(crate) mod test_support;

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support_api;
