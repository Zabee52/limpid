//! `{% unless %}`: `if` with its first test turned around. `elsif` and `else` work as in `if`.

use super::if_;
use crate::{EnvironmentBuilder, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("unless", |parser: &mut TagParser| if_::parse(parser, true))
}
