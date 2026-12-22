use std::fmt;
use std::io;

/// A byte count declared in a file, before applying a caller's limit.
///
/// The wrapper has the same layout and valid bit patterns as the field in
/// the file. Use [`Self::split_prefix`] to borrow input or [`Self::checked`]
/// to obtain a size for an allocation.
///
/// ```compile_fail
/// use symbolic_debuginfo_common::UntrustedSize;
/// let size = UntrustedSize::from(42u32);
/// let buffer = Vec::<u8>::with_capacity(size.into());
/// ```
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct UntrustedSize<T = u64>(T);

impl<T: TryInto<usize>> UntrustedSize<T> {
    /// Borrow the declared bytes if they fit in the input.
    pub fn prefix(self, bytes: &[u8]) -> Option<&[u8]> {
        self.split_prefix(bytes).map(|(prefix, _)| prefix)
    }

    /// Split the input into the declared prefix and the remaining bytes.
    pub fn split_prefix(self, bytes: &[u8]) -> Option<(&[u8], &[u8])> {
        bytes.split_at_checked(self.0.try_into().ok()?)
    }

    /// Check the caller's limit and Rust's maximum byte buffer size.
    pub fn checked(self, max: usize) -> Result<CheckedSize, SizeError> {
        let size = self.0.try_into().map_err(|_| SizeError::OutOfRange)?;
        if size > max.min(isize::MAX as usize) {
            return Err(SizeError::LimitExceeded(size));
        }
        Ok(CheckedSize(size))
    }
}

impl UntrustedSize<u32> {
    /// Check the declared length against the available input, preserving the full slice.
    /// Missing input (e.g. missing alignment padding) is invalid even for an empty field.
    pub fn checked_in(self, input: Option<&[u8]>) -> Result<(&[u8], CheckedSize), SizeMismatch> {
        let mismatch = SizeMismatch {
            expected: self.0 as usize,
            found: input.map_or(0, <[u8]>::len),
        };
        let bytes = input.ok_or(mismatch)?;
        let size = self.checked(bytes.len()).map_err(|_| mismatch)?;
        Ok((bytes, size))
    }
}

impl<T> From<T> for UntrustedSize<T> {
    fn from(size: T) -> Self {
        Self(size)
    }
}

// Cache writers serialize the same headers that the parsers borrow.
impl TryFrom<usize> for UntrustedSize<u32> {
    type Error = io::Error;

    fn try_from(size: usize) -> io::Result<Self> {
        u32::try_from(size)
            .map(Self)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "byte count exceeds u32::MAX"))
    }
}

impl<T: fmt::Debug> fmt::Debug for UntrustedSize<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A declared byte count could not be satisfied by the available input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SizeMismatch {
    expected: usize,
    found: usize,
}

impl SizeMismatch {
    /// The number of bytes declared in the file.
    pub fn expected(self) -> usize {
        self.expected
    }

    /// The number of bytes available, or zero if the input was missing.
    pub fn found(self) -> usize {
        self.found
    }
}

impl fmt::Display for SizeMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "expected {} bytes, found {}", self.expected, self.found)
    }
}

impl std::error::Error for SizeMismatch {}

/// Why a declared byte count could not be used for an allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeError {
    /// The count cannot be represented as a native byte count.
    OutOfRange,
    /// The declared count exceeds the configured or platform limit.
    LimitExceeded(usize),
}

/// A native byte count obtained by applying a limit to an [`UntrustedSize`].
///
/// Use [`UntrustedSize::checked`] to supply the required limit.
///
/// ```compile_fail
/// use symbolic_debuginfo_common::{CheckedSize, UntrustedSize};
/// let size: CheckedSize = UntrustedSize::from(42u32).into();
/// ```
///
/// ```compile_fail
/// use symbolic_debuginfo_common::CheckedSize;
/// let size = CheckedSize(42);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckedSize(usize);

impl CheckedSize {
    /// Returns the number of bytes accepted under the caller's limit.
    pub fn get(self) -> usize {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::{SizeError, UntrustedSize};

    #[test]
    fn test_checked() {
        let size = UntrustedSize::from(42u32);
        assert_eq!(size.checked(42).unwrap().get(), 42);
        assert_eq!(size.checked(41), Err(SizeError::LimitExceeded(42)));
        assert!(UntrustedSize::from(1u64 << 32).checked(42).is_err());
        assert!(
            UntrustedSize::from(isize::MAX as u64 + 1)
                .checked(usize::MAX)
                .is_err()
        );
        assert_eq!(UntrustedSize::from(0u64).checked(0).unwrap().get(), 0);
        assert_eq!(
            UntrustedSize::from(-1i32).checked(usize::MAX),
            Err(SizeError::OutOfRange)
        );
    }

    #[test]
    fn test_split_prefix() {
        let bytes = &b"abc"[..];
        for len in 0..=bytes.len() {
            let size = UntrustedSize::from(len as u32);
            assert_eq!(size.split_prefix(bytes), Some(bytes.split_at(len)));
        }
        assert!(UntrustedSize::from(4u32).prefix(bytes).is_none());
        assert!(UntrustedSize::from(-1i32).prefix(bytes).is_none());
        assert!(UntrustedSize::from(u64::MAX).prefix(bytes).is_none());
    }

    #[test]
    fn test_checked_in() {
        let size = UntrustedSize::from(2u32);
        let missing = size.checked_in(None).unwrap_err();
        assert_eq!((missing.expected(), missing.found()), (2, 0));
        let short = size.checked_in(Some(b"a")).unwrap_err();
        assert_eq!((short.expected(), short.found()), (2, 1));
        let (bytes, checked) = size.checked_in(Some(b"abc")).unwrap();
        assert_eq!(bytes, b"abc");
        assert_eq!(checked.get(), 2);
    }

    #[test]
    fn test_checked_in_empty_field() {
        let size = UntrustedSize::from(0u32);
        assert!(size.checked_in(None).is_err());
        assert_eq!(size.checked_in(Some(b"")).unwrap().1.get(), 0);
    }

    #[test]
    fn test_u32_from_usize() {
        assert_eq!(
            UntrustedSize::<u32>::try_from(42usize).unwrap(),
            UntrustedSize::from(42u32)
        );
        if let Some(size) = (u32::MAX as usize).checked_add(1) {
            assert!(UntrustedSize::<u32>::try_from(size).is_err());
        }
    }

    #[test]
    fn test_layout() {
        assert_eq!(size_of::<UntrustedSize<u32>>(), size_of::<u32>());
        assert_eq!(align_of::<UntrustedSize<u32>>(), align_of::<u32>());
        assert_eq!(size_of::<UntrustedSize<u64>>(), size_of::<u64>());
        assert_eq!(align_of::<UntrustedSize<u64>>(), align_of::<u64>());
    }
}
