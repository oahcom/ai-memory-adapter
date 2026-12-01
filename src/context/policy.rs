//! Shared context-policy constants and effective budget defaults.

/// Version identifier for the Reviewer isolation policy.
pub const REVIEWER_POLICY_VERSION: &str = "reviewer-isolation-v3";

/// The single global upper bound for context budgets.
pub const MAX_CONTEXT_CHARS: usize = 65_536;

/// Nominal Reviewer default before applying the global context limit.
pub const NOMINAL_DEFAULT_REVIEWER_MAX_CHARS: usize = 100_000;

/// Nominal typed-context default before applying the global context limit.
pub const NOMINAL_DEFAULT_TYPED_CONTEXT_MAX_CHARS: usize = 16_000;

/// Effective Reviewer default, capped at the global context limit.
pub const DEFAULT_REVIEWER_MAX_CHARS: usize = effective_reviewer_max_chars();

/// Effective typed-context default, capped at the global context limit.
pub const DEFAULT_TYPED_CONTEXT_MAX_CHARS: usize = effective_typed_max_chars();

/// Returns the Reviewer default without exceeding the global context limit.
pub const fn effective_reviewer_max_chars() -> usize {
    if NOMINAL_DEFAULT_REVIEWER_MAX_CHARS < MAX_CONTEXT_CHARS {
        NOMINAL_DEFAULT_REVIEWER_MAX_CHARS
    } else {
        MAX_CONTEXT_CHARS
    }
}

/// Returns the typed-context default without exceeding the global context limit.
pub const fn effective_typed_max_chars() -> usize {
    if NOMINAL_DEFAULT_TYPED_CONTEXT_MAX_CHARS < MAX_CONTEXT_CHARS {
        NOMINAL_DEFAULT_TYPED_CONTEXT_MAX_CHARS
    } else {
        MAX_CONTEXT_CHARS
    }
}
