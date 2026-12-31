//! The application key is independent of the task allocator and the current
//! database epoch. Parsing and formatting never pass through a machine integer.

use core::{fmt, str::FromStr};

/// The 16 bytes chosen by an application for one addition. Keep them
/// across retries, including process restarts and backup restoration.
///
/// ```
/// use ito_ports::acceptance::HostTaskId;
/// let key = HostTaskId::from_bytes([0xff; 16]);
/// assert_eq!(key.to_string().parse(), Ok(key));
/// ```
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct HostTaskId([u8; 16]);

impl HostTaskId {
    /// No UUID version or variant bits are reserved by the engine.
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// Original bytes in display order.
    pub const fn to_bytes(self) -> [u8; 16] {
        self.0
    }
}

impl fmt::Debug for HostTaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostTaskId").finish_non_exhaustive()
    }
}

impl fmt::Display for HostTaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, byte) in self.0.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl FromStr for HostTaskId {
    type Err = crate::store::StoreFailure;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = Self::Err::OutOfRange;
        if text.len() != 36 || !text.is_ascii() {
            return Err(invalid);
        }
        let mut bytes = [0; 16];
        let mut offset = 0;
        for (i, byte) in bytes.iter_mut().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                if text.as_bytes()[offset] != b'-' {
                    return Err(invalid);
                }
                offset += 1;
            }
            let pair = &text[offset..offset + 2];
            if !pair.as_bytes().iter().all(u8::is_ascii_hexdigit) {
                return Err(invalid);
            }
            *byte = u8::from_str_radix(pair, 16).map_err(|_| invalid)?;
            offset += 2;
        }
        Ok(Self(bytes))
    }
}

#[cfg(test)]
mod tests;
