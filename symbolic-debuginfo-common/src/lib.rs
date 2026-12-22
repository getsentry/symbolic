//! Shared object file types and header detection for Symbolic's debug file parsers.
//!
//! This crate is an implementation detail of Symbolic and should not be relied upon directly.
//!
//! All functionality is exposed through the `symbolic-debuginfo` and `symbolic-debuginfo-inspect` crates.
#![warn(missing_docs)]

pub mod breakpad;
pub mod elf;
pub mod macho;
pub mod pdb;
pub mod pe;
pub mod ppdb;
pub mod sourcebundle;
pub mod wasm;

mod detection;
mod size;
mod types;

pub use detection::{peek_archive, peek_object};
pub use size::{CheckedSize, SizeError, SizeMismatch, UntrustedSize};
pub use types::*;
