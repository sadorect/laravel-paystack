//! A string that never shows up in logs or debug output.

use std::fmt;
use std::str::FromStr;

use zeroize::Zeroizing;

/// A credential such as a Paystack secret key or webhook signing secret.
///
/// `Secret` has no `Display` or `Serialize` implementation, and its `Debug` output is
/// `Secret([redacted])`, so it can't end up in a log line, an error message or a JSON response by
/// accident. The memory holding it is wiped when it's dropped. Call [`Secret::expose`] at the one
/// place the raw value is needed.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Wrap a value.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    /// The raw value. Only pass it straight to where it's needed.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether the secret is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

impl FromStr for Secret {
    type Err = std::convert::Infallible;

    // Infallible on purpose: the framework quotes invalid values in its startup errors, and a
    // secret must never be quoted.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Ok(Self::new(value.trim()))
    }
}

impl From<&str> for Secret {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for Secret {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}
