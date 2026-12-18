use std::io;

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

/// A bounded view of a positional reader. All offsets are relative to this view.
#[derive(Debug)]
pub struct Reader<R> {
    inner: R,
    offset: u64,
    len: u64,
}

impl<R: ReadAt> Reader<R> {
    /// Creates a view of the first `len` bytes of `inner`.
    pub fn new(inner: R, len: u64) -> Self {
        Self {
            inner,
            offset: 0,
            len,
        }
    }

    /// Length of this view in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether this view has zero length.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Borrows a range of this view without reading any bytes.
    ///
    /// Returns [`io::ErrorKind::UnexpectedEof`] if the range extends past this view.
    pub fn subreader(&self, offset: u64, len: u64) -> io::Result<Reader<&R>> {
        Ok(Reader {
            inner: &self.inner,
            offset: self.absolute_offset(offset, len)?,
            len,
        })
    }

    fn absolute_offset(&self, offset: u64, len: u64) -> io::Result<u64> {
        if offset > self.len || len > self.len - offset {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        // Each view is contained in its parent, so its end fits in a u64.
        Ok(self.offset + offset)
    }
}

impl<R: ReadAt> ReadAt for Reader<R> {
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let absolute = self.absolute_offset(offset, buf.len() as u64)?;
        if buf.is_empty() {
            return Ok(());
        }
        self.inner.read_exact_at(absolute, buf)
    }
}
