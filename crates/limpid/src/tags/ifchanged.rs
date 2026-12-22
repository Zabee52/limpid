//! `{% ifchanged %}`: renders its body only when it differs from the last time.
//!
//! Not written yet. This file is the tag's home: write its `Node`, and register it below.
//! `AGENTS.md` ("Adding a tag") says how, and `for_.rs`, `capture.rs` and `raw.rs` show the
//! three shapes a tag takes.

use crate::EnvironmentBuilder;

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env
}
