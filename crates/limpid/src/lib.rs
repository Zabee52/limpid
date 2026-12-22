//! limpid renders Liquid templates to the same bytes as Shopify's Ruby Liquid.

// The engine this crate started from. The spec bridge runs on it until the rebuilt engine passes
// everything it passes, and then it goes away.
#[doc(hidden)]
pub mod legacy;
