//! `{% tablerow item in collection cols: 3 %}`: a loop that writes table rows and cells.
//!
//! Not written yet. This file is the tag's home: write its `Node`, and register it below.
//! `AGENTS.md` ("Adding a tag") says how, and `for_.rs`, `capture.rs` and `raw.rs` show the
//! three shapes a tag takes.

use crate::EnvironmentBuilder;

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env
}
