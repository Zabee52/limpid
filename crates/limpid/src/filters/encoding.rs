//! Encoding filters: `base64_encode`, `base64_decode`, `base64_url_safe_encode`, `base64_url_safe_decode`.
//!
//! Not written yet. This file is the family's home: write each filter as a function and
//! register it below. `AGENTS.md` ("Adding a filter") says how, and `math.rs` and `misc.rs`
//! show the shape.

use crate::EnvironmentBuilder;

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env
}
