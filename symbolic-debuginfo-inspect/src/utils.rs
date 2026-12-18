use std::io;

use crate::ReadAt;

/// Minimum prefix used by the common format detection functions.
pub type Prefix = [u8; 16];

pub fn parse_prefix(reader: &impl ReadAt) -> io::Result<Prefix> {
    let mut prefix = Prefix::default();
    reader.read_exact_at(0, &mut prefix)?;
    Ok(prefix)
}
