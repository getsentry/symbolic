//! Lightweight inspection of debug files.
//!
//! This is a much more lightweight way of accessing metadata of debug files than `symbolic-debuginfo`,
//! but exposes a much more limited API.
#![warn(missing_docs)]

mod archive;
mod object;
mod reader;

pub use archive::{Archive, Compression, ObjectDescriptor};
pub use object::Object;
pub use reader::{ReadAt, Reader};
pub use symbolic_debuginfo_common::{FileFormat, ObjectKind};
