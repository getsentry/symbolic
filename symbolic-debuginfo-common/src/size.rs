use std::fmt;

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

impl<T> From<T> for UntrustedSize<T> {
    fn from(size: T) -> Self {
        Self(size)
    }
}

impl<T: fmt::Debug> fmt::Debug for UntrustedSize<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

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
    fn test_layout() {
        assert_eq!(size_of::<UntrustedSize<u32>>(), size_of::<u32>());
        assert_eq!(align_of::<UntrustedSize<u32>>(), align_of::<u32>());
        assert_eq!(size_of::<UntrustedSize<u64>>(), size_of::<u64>());
        assert_eq!(align_of::<UntrustedSize<u64>>(), align_of::<u64>());
    }
}
