use serde::Deserialize;

/// A byte count declared in a file, before applying a caller's limit.
///
/// Use this as a Serde field or convert a binary header field at the parser
/// boundary. Call [`Self::prefix`] to borrow input or [`Self::checked`] to
/// obtain a size for an allocation.
///
/// ```compile_fail
/// use symbolic_debuginfo_common::UntrustedSize;
/// let size = UntrustedSize::from(42);
/// let buffer = Vec::<u8>::with_capacity(size.into());
/// ```
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(transparent)]
pub struct UntrustedSize(u64);

impl From<u64> for UntrustedSize {
    fn from(size: u64) -> Self {
        Self(size)
    }
}

impl UntrustedSize {
    /// Check the caller's limit and Rust's maximum byte buffer size.
    pub fn checked(self, max: usize) -> Option<CheckedSize> {
        let size = usize::try_from(self.0).ok()?;
        (size <= max.min(isize::MAX as usize)).then_some(CheckedSize(size))
    }

    /// Borrow the declared prefix if it fits in the input.
    pub fn prefix(self, bytes: &[u8]) -> Option<&[u8]> {
        bytes.get(..usize::try_from(self.0).ok()?)
    }
}

/// A native byte count obtained by applying a limit to an [`UntrustedSize`].
///
/// Only the file declaration can be deserialized. The caller supplies the limit.
///
/// ```compile_fail
/// use symbolic_debuginfo_common::CheckedSize;
/// let size = serde_json::from_str::<CheckedSize>("42").unwrap();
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
    use serde::Deserialize;

    use super::UntrustedSize;

    #[test]
    fn test_checked() {
        #[derive(Deserialize)]
        struct Header {
            size: UntrustedSize,
        }

        let header: Header = serde_json::from_str(r#"{"size":42}"#).unwrap();
        assert_eq!(header.size.checked(42).unwrap().get(), 42);
        assert!(header.size.checked(41).is_none());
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
}
