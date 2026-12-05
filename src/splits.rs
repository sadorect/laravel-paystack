//! Split payments: subaccounts and saved splits.

use serde::{Deserialize, Serialize};

use crate::client::{SPLIT_CURRENCIES, ensure_currency, validate_code};
use crate::{Currency, Money, MoneyError, Paystack, PaystackError};

/// A percentage with two decimal places, such as 12.5%, held as hundredths of a percent.
///
/// ```
/// use laravel_paystack::Percentage;
///
/// assert_eq!(Percentage::from_basis_points(1250).unwrap().to_string(), "12.50%");
/// assert!(Percentage::from_basis_points(10_001).is_err());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Percentage(u16);

impl Percentage {
    /// A percentage in basis points: 1250 is 12.5%. At most 10,000 (100%).
    pub fn from_basis_points(points: u16) -> Result<Self, MoneyError> {
        if points <= 10_000 {
            Ok(Self(points))
        } else {
            Err(MoneyError::InvalidAmount)
        }
    }

    /// A whole percentage: 20 is 20%.
    pub fn whole(percent: u8) -> Result<Self, MoneyError> {
        Self::from_basis_points(u16::from(percent) * 100)
    }

    /// The percentage in basis points.
    #[must_use]
    pub const fn basis_points(self) -> u16 {
        self.0
    }

    /// The percentage as a JSON number, such as `12.5`, as Paystack expects it.
    fn to_json(self) -> serde_json::Value {
        let text = format!("{}.{:02}", self.0 / 100, self.0 % 100);
        serde_json::from_str(&text).unwrap_or_default()
    }
}

impl std::fmt::Display for Percentage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{:02}%", self.0 / 100, self.0 % 100)
    }
}

/// A request to create a subaccount: a partner whose share of payments is settled to their own
/// bank account.
#[derive(Debug, Clone)]
pub struct CreateSubaccount {
    business_name: String,
    bank_code: String,
    account_number: String,
    percentage_charge: Percentage,
    description: Option<String>,
}

impl CreateSubaccount {
    /// A subaccount settled to `account_number` at `bank_code`. You keep `percentage_charge` of
    /// each payment it receives.
    #[must_use]
    pub fn new(
        business_name: impl Into<String>,
        bank_code: impl Into<String>,
        account_number: impl Into<String>,
        percentage_charge: Percentage,
    ) -> Self {
        Self {
            business_name: business_name.into(),
            bank_code: bank_code.into(),
            account_number: account_number.into(),
            percentage_charge,
            description: None,
        }
    }

    /// A note for your own records.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }
}

/// A subaccount.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subaccount {
    /// The subaccount's `ACCT_…` code.
    pub code: String,
    /// The business name.
    pub business_name: String,
    /// Whether Paystack has verified the settlement account.
    pub verified: bool,
}

#[derive(Deserialize)]
struct RawSubaccount {
    subaccount_code: String,
    business_name: String,
    #[serde(default)]
    is_verified: bool,
}

/// Who pays Paystack's fee on a split payment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum SplitBearer {
    /// Your main account.
    #[default]
    Account,
    /// One subaccount, by its `ACCT_…` code.
    Subaccount(String),
    /// Everyone, in proportion to their share.
    AllProportional,
    /// Everyone, equally.
    All,
}

/// How a split divides each payment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SplitShares {
    /// Each subaccount gets a percentage. You keep what's left.
    Percentage(Vec<(String, Percentage)>),
    /// Each subaccount gets a fixed amount. You keep what's left.
    Flat(Vec<(String, Money)>),
}

/// A request to create a saved split.
#[derive(Debug, Clone)]
pub struct CreateSplit {
    name: String,
    currency: Currency,
    shares: SplitShares,
    bearer: SplitBearer,
}

impl CreateSplit {
    /// A split of payments in `currency`.
    #[must_use]
    pub fn new(name: impl Into<String>, currency: Currency, shares: SplitShares) -> Self {
        Self {
            name: name.into(),
            currency,
            shares,
            bearer: SplitBearer::default(),
        }
    }

    /// Who pays Paystack's fee.
    #[must_use]
    pub fn bearer(mut self, bearer: SplitBearer) -> Self {
        self.bearer = bearer;
        self
    }

    fn validate(&self) -> Result<(), PaystackError> {
        ensure_currency(self.currency, SPLIT_CURRENCIES, "a split payment")?;
        if self.name.trim().is_empty() {
            return Err(PaystackError::InvalidAmount(MoneyError::InvalidAmount));
        }

        let codes: Vec<&String> = match &self.shares {
            SplitShares::Percentage(shares) => {
                let total: u32 = shares.iter().map(|(_, share)| u32::from(share.basis_points())).sum();
                if total > 10_000 || shares.iter().any(|(_, share)| share.basis_points() == 0) {
                    return Err(PaystackError::InvalidAmount(MoneyError::InvalidAmount));
                }
                shares.iter().map(|(code, _)| code).collect()
            }
            SplitShares::Flat(shares) => {
                for (_, share) in shares {
                    if share.currency() != self.currency {
                        return Err(MoneyError::CurrencyMismatch(share.currency(), self.currency).into());
                    }
                    if share.is_zero() {
                        return Err(PaystackError::InvalidAmount(MoneyError::InvalidAmount));
                    }
                }
                shares.iter().map(|(code, _)| code).collect()
            }
        };

        if codes.is_empty() {
            return Err(PaystackError::InvalidAmount(MoneyError::InvalidAmount));
        }
        for (index, code) in codes.iter().enumerate() {
            validate_code(code, "ACCT_")?;
            if codes[..index].contains(code) {
                return Err(PaystackError::InvalidCode { expected: "ACCT_" });
            }
        }
        if let SplitBearer::Subaccount(code) = &self.bearer {
            validate_code(code, "ACCT_")?;
        }

        Ok(())
    }
}

/// A saved split.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSplit {
    /// The split's `SPL_…` code. Pass it to
    /// [`InitializeTransaction::split_code`](crate::InitializeTransaction::split_code).
    pub code: String,
    /// Its name.
    pub name: String,
    /// Its currency.
    pub currency: Currency,
}

#[derive(Deserialize)]
struct RawSplit {
    split_code: String,
    name: String,
    currency: String,
}

impl Paystack {
    /// Create a subaccount.
    pub async fn create_subaccount(&self, subaccount: CreateSubaccount) -> Result<Subaccount, PaystackError> {
        let alphanumeric = |text: &str, max: usize| {
            !text.is_empty() && text.len() <= max && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
        };
        if !alphanumeric(&subaccount.account_number, 34) || !alphanumeric(&subaccount.bank_code, 20) {
            return Err(PaystackError::InvalidReference);
        }
        if subaccount.business_name.trim().is_empty() {
            return Err(PaystackError::InvalidReference);
        }

        let mut body = serde_json::json!({
            "business_name": subaccount.business_name.trim(),
            "settlement_bank": subaccount.bank_code,
            "account_number": subaccount.account_number,
            "percentage_charge": subaccount.percentage_charge.to_json(),
        });
        if let Some(description) = &subaccount.description {
            body["description"] = description.as_str().into();
        }

        let raw: RawSubaccount = Self::send(self.post("/subaccount").json(&body)).await?;
        Ok(Subaccount {
            code: raw.subaccount_code,
            business_name: raw.business_name,
            verified: raw.is_verified,
        })
    }

    /// Create a saved split.
    pub async fn create_split(&self, split: CreateSplit) -> Result<SavedSplit, PaystackError> {
        split.validate()?;

        let (kind, subaccounts) = match &split.shares {
            SplitShares::Percentage(shares) => (
                "percentage",
                shares
                    .iter()
                    .map(|(code, share)| serde_json::json!({ "subaccount": code, "share": share.to_json() }))
                    .collect::<Vec<_>>(),
            ),
            SplitShares::Flat(shares) => (
                "flat",
                shares
                    .iter()
                    .map(|(code, share)| serde_json::json!({ "subaccount": code, "share": share.subunits() }))
                    .collect(),
            ),
        };
        let (bearer_type, bearer_subaccount) = match &split.bearer {
            SplitBearer::Account => ("account", None),
            SplitBearer::Subaccount(code) => ("subaccount", Some(code.as_str())),
            SplitBearer::AllProportional => ("all-proportional", None),
            SplitBearer::All => ("all", None),
        };

        let mut body = serde_json::json!({
            "name": split.name.trim(),
            "type": kind,
            "currency": split.currency,
            "subaccounts": subaccounts,
            "bearer_type": bearer_type,
        });
        if let Some(code) = bearer_subaccount {
            body["bearer_subaccount"] = code.into();
        }

        let raw: RawSplit = Self::send(self.post("/split").json(&body)).await?;
        Ok(SavedSplit {
            code: raw.split_code,
            name: raw.name,
            currency: raw.currency.parse()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn percent(points: u16) -> Percentage {
        Percentage::from_basis_points(points).unwrap()
    }

    #[test]
    fn percentages_become_exact_json_numbers() {
        assert_eq!(percent(1250).to_json(), serde_json::json!(12.5));
        assert_eq!(percent(5).to_json(), serde_json::json!(0.05));
        assert_eq!(percent(10_000).to_json(), serde_json::json!(100.0));
    }

    #[test]
    fn splits_cant_give_away_more_than_everything() {
        let over = CreateSplit::new(
            "Too much",
            Currency::Ngn,
            SplitShares::Percentage(vec![("ACCT_a".into(), percent(6000)), ("ACCT_b".into(), percent(5000))]),
        );
        assert!(over.validate().is_err());

        let fine = CreateSplit::new(
            "Fine",
            Currency::Ngn,
            SplitShares::Percentage(vec![("ACCT_a".into(), percent(6000)), ("ACCT_b".into(), percent(4000))]),
        );
        assert!(fine.validate().is_ok());
    }

    #[test]
    fn flat_shares_must_be_in_the_split_currency() {
        let mixed = CreateSplit::new(
            "Mixed",
            Currency::Ngn,
            SplitShares::Flat(vec![("ACCT_a".into(), Money::subunit(100, Currency::Usd))]),
        );
        assert!(matches!(
            mixed.validate(),
            Err(PaystackError::InvalidAmount(MoneyError::CurrencyMismatch(..)))
        ));
    }

    #[test]
    fn splits_reject_bad_codes_duplicates_and_unsupported_currencies() {
        let cases = [
            CreateSplit::new("Bad", Currency::Ngn, SplitShares::Flat(vec![])),
            CreateSplit::new(
                "Bad",
                Currency::Ngn,
                SplitShares::Percentage(vec![("RCP_a".into(), percent(100))]),
            ),
            CreateSplit::new(
                "Bad",
                Currency::Ngn,
                SplitShares::Percentage(vec![("ACCT_a".into(), percent(100)), ("ACCT_a".into(), percent(100))]),
            ),
            CreateSplit::new(
                "Bad",
                Currency::Kes,
                SplitShares::Percentage(vec![("ACCT_a".into(), percent(100))]),
            ),
        ];

        for case in cases {
            assert!(case.validate().is_err(), "{case:?}");
        }
    }
}
