//! SO-MCP authority consumer. MA stores only locally verified receipts and
//! never creates leases, fencing tokens, reservations, or publication grants.

#[cfg(test)]
mod tests;
mod trust_root;
mod types;
mod verify;

pub use trust_root::*;
pub use types::*;
pub(crate) use verify::verify_purpose_envelope_at;
pub use verify::*;
