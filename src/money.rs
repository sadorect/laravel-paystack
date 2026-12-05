//! Amounts of money, held in the currency's smallest unit.
//!
//! Paystack takes and returns every amount in the currency's subunit: kobo for the naira, pesewas
//! for the cedi, cents for the rand, shilling and dollar. Mixing the two units is one of the most
//! common causes of payment bugs, where an order for ₦500 is charged ₦5 or ₦50,000.
//!
//! [`Money`] removes the guesswork. It always stores the subunit amount next to its
//! [`Currency`], there is no constructor that takes a bare number without saying which unit it
//! is in, and no floating point is used anywhere.
//!
//! ```
//! use laravel_paystack::{Currency, Money};
//!
//! let price = Money::major(500, Currency::Ngn).unwrap();
//! assert_eq!(price.subunits(), 50_000);
//! assert_eq!(price, Money::subunit(50_000, Currency::Ngn));
//! assert_eq!(price, "NGN 500.00".parse::<Money>().unwrap());
//! assert_eq!(price.to_string(), "NGN 500.00");
//! ```

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A currency Paystack can charge in.
///
/// Every supported currency has 100 subunits to the main unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
#[non_exhaustive]
pub enum Currency {
    /// Nigerian naira. Subunit: kobo.
    Ngn,
    /// Ghanaian cedi. Subunit: pesewa.
    Ghs,
    /// Kenyan shilling. Subunit: cent.
    Kes,
    /// South African rand. Subunit: cent.
    Zar,
    /// US dollar. Subunit: cent.
    Usd,
}

impl Currency {
    /// The number of subunits in one main unit.
    #[must_use]
    pub const fn subunits_per_unit(self) -> u64 {
        100
    }

    /// The ISO 4217 code Paystack expects, such as `NGN`.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Ngn => "NGN",
            Self::Ghs => "GHS",
            Self::Kes => "KES",
            Self::Zar => "ZAR",
            Self::Usd => "USD",
        }
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl FromStr for Currency {
    type Err = MoneyError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_uppercase().as_str() {
            "NGN" => Ok(Self::Ngn),
            "GHS" => Ok(Self::Ghs),
            "KES" => Ok(Self::Kes),
            "ZAR" => Ok(Self::Zar),
            "USD" => Ok(Self::Usd),
            _ => Err(MoneyError::UnsupportedCurrency),
        }
    }
}

/// Why an amount of money couldn't be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MoneyError {
    /// The amount is too large to hold.
    #[error("the amount is too large")]
    Overflow,
    /// The amount isn't a valid decimal number with at most two decimal places.
    #[error("the amount must be a positive number with at most two decimal places")]
    InvalidAmount,
    /// The currency isn't one Paystack supports.
    #[error("the currency isn't supported")]
    UnsupportedCurrency,
    /// Two amounts in different currencies were combined.
    #[error("can't combine {0} and {1}")]
    CurrencyMismatch(Currency, Currency),
}

/// An amount of money in a specific currency, stored in the currency's subunit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Money {
    subunits: u64,
    currency: Currency,
}

impl Money {
    /// An amount given in the subunit (kobo, pesewas or cents), as Paystack sends it.
    #[must_use]
    pub const fn subunit(subunits: u64, currency: Currency) -> Self {
        Self { subunits, currency }
    }

    /// An amount given in whole main units (naira, cedis, rand, shillings or dollars).
    pub fn major(units: u64, currency: Currency) -> Result<Self, MoneyError> {
        units
            .checked_mul(currency.subunits_per_unit())
            .map(|subunits| Self { subunits, currency })
            .ok_or(MoneyError::Overflow)
    }

    /// An amount given as decimal text in the main unit, such as `"1250.50"`.
    ///
    /// Up to two decimal places are accepted. Signs, exponents, separators and floating point
    /// parsing are all rejected, so `"1,000"`, `"-5"` and `"1e3"` fail.
    pub fn parse_major(text: &str, currency: Currency) -> Result<Self, MoneyError> {
        let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));

        let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
        if whole.is_empty() || !digits(whole) || !digits(fraction) || fraction.len() > 2 {
            return Err(MoneyError::InvalidAmount);
        }
        if text.ends_with('.') {
            return Err(MoneyError::InvalidAmount);
        }

        let whole: u64 = whole.parse().map_err(|_| MoneyError::Overflow)?;
        let fraction: u64 = format!("{fraction:0<2}")
            .parse()
            .map_err(|_| MoneyError::InvalidAmount)?;

        whole
            .checked_mul(currency.subunits_per_unit())
            .and_then(|subunits| subunits.checked_add(fraction))
            .map(|subunits| Self { subunits, currency })
            .ok_or(MoneyError::Overflow)
    }

    /// The amount in the currency's subunit, as Paystack expects it.
    #[must_use]
    pub const fn subunits(self) -> u64 {
        self.subunits
    }

    /// The currency of the amount.
    #[must_use]
    pub const fn currency(self) -> Currency {
        self.currency
    }

    /// Whether the amount is zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.subunits == 0
    }

    /// Add two amounts in the same currency.
    pub fn checked_add(self, other: Self) -> Result<Self, MoneyError> {
        self.same_currency(other)?;
        self.subunits
            .checked_add(other.subunits)
            .map(|subunits| Self { subunits, ..self })
            .ok_or(MoneyError::Overflow)
    }

    /// Subtract an amount in the same currency, returning `None` below zero.
    pub fn checked_sub(self, other: Self) -> Result<Option<Self>, MoneyError> {
        self.same_currency(other)?;
        Ok(self
            .subunits
            .checked_sub(other.subunits)
            .map(|subunits| Self { subunits, ..self }))
    }

    fn same_currency(self, other: Self) -> Result<(), MoneyError> {
        if self.currency == other.currency {
            Ok(())
        } else {
            Err(MoneyError::CurrencyMismatch(self.currency, other.currency))
        }
    }
}

impl fmt::Display for Money {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let per_unit = self.currency.subunits_per_unit();
        write!(
            f,
            "{} {}.{:02}",
            self.currency,
            self.subunits / per_unit,
            self.subunits % per_unit
        )
    }
}

impl FromStr for Money {
    type Err = MoneyError;

    /// Parse text such as `NGN 500.00`, the same form [`Display`](fmt::Display) writes.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (currency, amount) = text.trim().split_once(' ').ok_or(MoneyError::InvalidAmount)?;
        Self::parse_major(amount.trim(), currency.parse()?)
    }
}
