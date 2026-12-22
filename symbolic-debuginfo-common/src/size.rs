/// A byte count declared in a file, before applying a caller's limit.
///
/// Use [`Self::prefix`] or [`Self::split_prefix`] to borrow input, or
/// [`Self::checked`] to obtain a size for an allocation.
///
/// ```compile_fail
/// use symbolic_debuginfo_common::UntrustedSize;
/// let size = UntrustedSize::from(42);
/// let buffer = Vec::<u8>::with_capacity(size.into());
/// ```
#[derive(Clone, Copy, Debug)]
pub struct UntrustedSize(u64);

impl UntrustedSize {
    /// Check the caller's limit and Rust's maximum byte buffer size.
    pub fn checked(self, max: usize) -> Option<CheckedSize> {
        let size = usize::try_from(self.0).ok()?;
        (size <= max.min(isize::MAX as usize)).then_some(CheckedSize(size))
    }

    /// Borrow the declared prefix if it fits in the input.
    pub fn prefix(self, bytes: &[u8]) -> Option<&[u8]> {
        self.split_prefix(bytes).map(|(prefix, _)| prefix)
    }

    /// Split the input into the declared prefix and the remaining bytes.
    pub fn split_prefix(self, bytes: &[u8]) -> Option<(&[u8], &[u8])> {
        bytes.split_at_checked(usize::try_from(self.0).ok()?)
    }
}

impl From<u64> for UntrustedSize {
    fn from(size: u64) -> Self {
        Self(size)
    }
}

/// A native byte count obtained by applying a limit to an [`UntrustedSize`].
///
/// Use [`UntrustedSize::checked`] to supply the required limit.
///
/// ```compile_fail
/// use symbolic_debuginfo_common::{CheckedSize, UntrustedSize};
/// let size: CheckedSize = UntrustedSize::from(42).into();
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
    use super::UntrustedSize;

    #[test]
    fn test_checked() {
        let size = UntrustedSize::from(42);
        assert_eq!(size.checked(42).unwrap().get(), 42);
        assert!(size.checked(41).is_none());
        assert!(UntrustedSize::from(1u64 << 32).checked(42).is_none());
        assert!(
            UntrustedSize::from(isize::MAX as u64 + 1)
                .checked(usize::MAX)
                .is_none()
        );
        assert_eq!(UntrustedSize::from(0).checked(0).unwrap().get(), 0);
    }

    #[test]
    fn test_prefix() {
        assert_eq!(UntrustedSize::from(2).prefix(b"abc"), Some(&b"ab"[..]));
        assert!(UntrustedSize::from(4).prefix(b"abc").is_none());
        assert!(UntrustedSize::from(u64::MAX).prefix(b"abc").is_none());
    }

    #[test]
    fn test_split_prefix() {
        let bytes = &b"abc"[..];
        for len in 0..=bytes.len() {
            let size = UntrustedSize::from(len as u64);
            assert_eq!(size.split_prefix(bytes), Some(bytes.split_at(len)));
        }
        assert!(UntrustedSize::from(4).split_prefix(bytes).is_none());
        assert!(UntrustedSize::from(u64::MAX).split_prefix(bytes).is_none());
    }
}
