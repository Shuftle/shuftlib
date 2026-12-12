// These link definitions come before the README, so in the generated docs
// they win over its docs.rs links and point to this version's items.
#![doc = "[`Game`]: engine::Game"]
#![doc = "[`Session`]: engine::Session"]
#![doc = "[`tressette`]: tressette"]
#![doc = ""]
#![doc = include_str!("../README.md")]

pub mod cards;
pub mod engine;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tressette;

/// The `rand` version this crate's API uses, so callers can pass a compatible random number generator.
pub use rand;
