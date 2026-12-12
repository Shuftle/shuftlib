#![doc = include_str!("../README.md")]

pub mod cards;
pub mod engine;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tressette;

/// The `rand` version this crate's API uses, so callers can pass a compatible random number generator.
pub use rand;
