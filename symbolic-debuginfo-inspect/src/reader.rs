use std::io::{self, Read};

/// Positional access to a fixed sequence of bytes.
pub trait ReadAt {
    /// Fills `buf` starting at `offset`.
    ///
    /// Should return [`io::ErrorKind::UnexpectedEof`]
    /// if the requested range extends past the end of the input.
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
}

impl<R: ReadAt + ?Sized> ReadAt for &R {
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        (**self).read_exact_at(offset, buf)
    }
}

impl ReadAt for [u8] {
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let offset = usize::try_from(offset).map_err(|_| io::ErrorKind::UnexpectedEof)?;
        self.get(offset..)
            .ok_or(io::ErrorKind::UnexpectedEof)?
            .read_exact(buf)
    }
}
