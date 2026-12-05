//! Plans, customers and subscriptions.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::{PLAN_CURRENCIES, ensure_currency, validate_code};
use crate::{Currency, Money, MoneyError, Paystack, PaystackError, Secret};

/// How often a plan bills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Interval {
    /// Every day.
    Daily,
    /// Every week.
    Weekly,
    /// Every month.
    Monthly,
    /// Every three months.
    Quarterly,
    /// Every six months.
    Biannually,
    /// Every year.
    Annually,
}

/// A request to create a plan.
#[derive(Debug, Clone)]
pub struct CreatePlan {
    name: String,
    amount: Money,
    interval: Interval,
    description: Option<String>,
    invoice_limit: Option<u32>,
    send_invoices: Option<bool>,
    send_sms: Option<bool>,
}

impl CreatePlan {
    /// A plan that charges `amount` every `interval`.
    #[must_use]
    pub fn new(name: impl Into<String>, amount: Money, interval: Interval) -> Self {
        Self {
            name: name.into(),
            amount,
            interval,
            description: None,
            invoice_limit: None,
            send_invoices: None,
            send_sms: None,
        }
    }

    /// A description shown to customers.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Stop after this many charges.
    #[must_use]
    pub fn invoice_limit(mut self, limit: u32) -> Self {
        self.invoice_limit = Some(limit);
        self
    }

    /// Whether Paystack emails invoices to customers.
    #[must_use]
    pub fn send_invoices(mut self, send: bool) -> Self {
        self.send_invoices = Some(send);
        self
    }

    /// Whether Paystack texts customers about charges.
    #[must_use]
    pub fn send_sms(mut self, send: bool) -> Self {
        self.send_sms = Some(send);
        self
    }
}

#[derive(Serialize)]
struct CreatePlanBody<'a> {
    name: &'a str,
    amount: u64,
    interval: Interval,
    currency: Currency,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    invoice_limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    send_invoices: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    send_sms: Option<bool>,
}

/// A billing plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// The plan's `PLN_…` code.
    pub code: String,
    /// Its name.
    pub name: String,
    /// What it charges each interval.
    pub amount: Money,
    /// How often it charges.
    pub interval: Interval,
}

#[derive(Deserialize)]
pub(crate) struct RawPlan {
    plan_code: String,
    name: String,
    amount: u64,
    currency: String,
    interval: Interval,
}

impl TryFrom<RawPlan> for Plan {
    type Error = PaystackError;

    fn try_from(raw: RawPlan) -> Result<Self, Self::Error> {
        Ok(Self {
            code: raw.plan_code,
            name: raw.name,
            amount: Money::subunit(raw.amount, raw.currency.parse()?),
            interval: raw.interval,
        })
    }
}

/// A customer at Paystack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Customer {
    /// The customer's `CUS_…` code.
    pub code: String,
    /// Their email address.
    pub email: String,
}

#[derive(Deserialize)]
struct RawCustomer {
    customer_code: String,
    email: String,
}

/// A subscription's state at Paystack.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SubscriptionStatus {
    /// Paid up, and will be charged on the next payment date.
    Active,
    /// Still paid up, but won't be charged again: it was cancelled or is on its last cycle.
    NonRenewing,
    /// Still paid up, but the last charge failed. Paystack retries on the next payment date.
    Attention,
    /// Every billing cycle is done.
    Complete,
    /// Cancelled, with no further charges.
    Cancelled,
    /// A status this crate doesn't know yet.
    #[serde(untagged)]
    Other(String),
}

impl SubscriptionStatus {
    /// Whether the customer has paid for the current period, so access should be allowed.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Active | Self::NonRenewing | Self::Attention)
    }

    /// The status as Paystack writes it, such as `non-renewing`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Active => "active",
            Self::NonRenewing => "non-renewing",
            Self::Attention => "attention",
            Self::Complete => "complete",
            Self::Cancelled => "cancelled",
            Self::Other(other) => other,
        }
    }
}

impl std::fmt::Display for SubscriptionStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&str> for SubscriptionStatus {
    fn from(value: &str) -> Self {
        serde_json::from_value(Value::String(value.to_owned())).unwrap_or_else(|_| Self::Other(value.to_owned()))
    }
}

/// A subscription, as Paystack reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscription {
    /// The subscription's `SUB_…` code.
    pub code: String,
    /// Its state.
    pub status: SubscriptionStatus,
    /// The amount charged each period.
    pub amount: Money,
    /// The plan's `PLN_…` code.
    pub plan_code: String,
    /// The customer's `CUS_…` code.
    pub customer_code: String,
    /// When the next charge is due, as Paystack's ISO 8601 text.
    pub next_payment_date: Option<String>,
    /// The token that, with the code, lets the subscription be cancelled. Keep it secret.
    pub email_token: Secret,
}

#[derive(Deserialize)]
pub(crate) struct RawSubscription {
    subscription_code: String,
    status: String,
    amount: u64,
    #[serde(default)]
    next_payment_date: Option<String>,
    email_token: String,
    plan: RawSubscriptionPlan,
    customer: RawCustomer,
}

#[derive(Deserialize)]
struct RawSubscriptionPlan {
    plan_code: String,
    currency: String,
}

impl TryFrom<RawSubscription> for Subscription {
    type Error = PaystackError;

    fn try_from(raw: RawSubscription) -> Result<Self, Self::Error> {
        Ok(Self {
            code: raw.subscription_code,
            status: raw.status.as_str().into(),
            amount: Money::subunit(raw.amount, raw.plan.currency.parse()?),
            plan_code: raw.plan.plan_code,
            customer_code: raw.customer.customer_code,
            next_payment_date: raw.next_payment_date,
            email_token: Secret::new(raw.email_token),
        })
    }
}

#[derive(Serialize)]
struct CodeAndToken<'a> {
    code: &'a str,
    token: &'a str,
}

#[derive(Deserialize)]
struct ManageLink {
    link: String,
}

impl Paystack {
    /// Create a plan.
    pub async fn create_plan(&self, plan: CreatePlan) -> Result<Plan, PaystackError> {
        if plan.amount.is_zero() || plan.name.trim().is_empty() {
            return Err(PaystackError::InvalidAmount(MoneyError::InvalidAmount));
        }
        ensure_currency(plan.amount.currency(), PLAN_CURRENCIES, "a plan")?;

        let body = CreatePlanBody {
            name: plan.name.trim(),
            amount: plan.amount.subunits(),
            interval: plan.interval,
            currency: plan.amount.currency(),
            description: plan.description.as_deref(),
            invoice_limit: plan.invoice_limit,
            send_invoices: plan.send_invoices,
            send_sms: plan.send_sms,
        };

        let raw: RawPlan = Self::send(self.post("/plan").json(&body)).await?;
        raw.try_into()
    }

    /// Fetch a plan by its `PLN_…` code.
    pub async fn plan(&self, code: &str) -> Result<Plan, PaystackError> {
        validate_code(code, "PLN_")?;

        let raw: RawPlan = Self::send(self.get("/plan/{code}").url_parameters([("code", code)])).await?;
        if raw.plan_code != code {
            return Err(PaystackError::InvalidResponse);
        }
        raw.try_into()
    }

    /// Create a customer, or return the existing one with this email address.
    pub async fn create_customer(
        &self,
        email: &str,
        first_name: Option<&str>,
        last_name: Option<&str>,
    ) -> Result<Customer, PaystackError> {
        crate::client::validate_email(email)?;

        let mut body = serde_json::json!({ "email": email.trim() });
        if let Some(first_name) = first_name {
            body["first_name"] = first_name.into();
        }
        if let Some(last_name) = last_name {
            body["last_name"] = last_name.into();
        }

        let raw: RawCustomer = Self::send(self.post("/customer").json(&body)).await?;
        Ok(Customer {
            code: raw.customer_code,
            email: raw.email,
        })
    }

    /// Subscribe a customer (`CUS_…`) with a saved card to a plan (`PLN_…`).
    ///
    /// The customer must already have paid you with a reusable card. For a new customer, start a
    /// transaction with [`InitializeTransaction::plan`](crate::InitializeTransaction::plan)
    /// instead.
    pub async fn create_subscription(
        &self,
        customer_code: &str,
        plan_code: &str,
    ) -> Result<Subscription, PaystackError> {
        #[derive(Deserialize)]
        struct Created {
            subscription_code: String,
        }

        validate_code(customer_code, "CUS_")?;
        validate_code(plan_code, "PLN_")?;

        let body = serde_json::json!({ "customer": customer_code, "plan": plan_code });
        let created: Created = Self::send(self.post("/subscription").json(&body)).await?;

        // The create response holds ids, not codes, so fetch the full subscription.
        self.subscription(&created.subscription_code).await
    }

    /// Fetch a subscription by its `SUB_…` code.
    pub async fn subscription(&self, code: &str) -> Result<Subscription, PaystackError> {
        validate_code(code, "SUB_")?;

        let raw: RawSubscription =
            Self::send(self.get("/subscription/{code}").url_parameters([("code", code)])).await?;
        if raw.subscription_code != code {
            return Err(PaystackError::InvalidResponse);
        }
        raw.try_into()
    }

    /// Cancel a subscription. Paystack stops charging it; access lasts until the period ends.
    pub async fn disable_subscription(&self, code: &str, email_token: &Secret) -> Result<(), PaystackError> {
        validate_code(code, "SUB_")?;

        let body = CodeAndToken {
            code,
            token: email_token.expose(),
        };
        Self::send_ack(self.post("/subscription/disable").json(&body)).await
    }

    /// Restart a cancelled subscription.
    pub async fn enable_subscription(&self, code: &str, email_token: &Secret) -> Result<(), PaystackError> {
        validate_code(code, "SUB_")?;

        let body = CodeAndToken {
            code,
            token: email_token.expose(),
        };
        Self::send_ack(self.post("/subscription/enable").json(&body)).await
    }

    /// A link to Paystack's page where the customer can change the card for a subscription.
    pub async fn subscription_manage_link(&self, code: &str) -> Result<String, PaystackError> {
        validate_code(code, "SUB_")?;

        let link: ManageLink = Self::send(
            self.get("/subscription/{code}/manage/link")
                .url_parameters([("code", code)]),
        )
        .await?;

        if is_paystack_url(&link.link) {
            Ok(link.link)
        } else {
            Err(PaystackError::InvalidResponse)
        }
    }
}

/// Whether a URL is an `https` page on `paystack.com` or one of its subdomains, so a link we
/// redirect customers to can't point anywhere else.
pub(crate) fn is_paystack_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();

    host == "paystack.com" || host.ends_with(".paystack.com")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paystack_links_are_trusted() {
        assert!(is_paystack_url("https://paystack.com/manage/subscriptions/abc"));
        assert!(is_paystack_url("https://checkout.paystack.com/abc"));
        assert!(!is_paystack_url("http://paystack.com/abc"));
        assert!(!is_paystack_url("https://paystack.com.evil.example/abc"));
        assert!(!is_paystack_url("https://evilpaystack.com/abc"));
        assert!(!is_paystack_url("https://evil.example/?u=https://paystack.com"));
        assert!(!is_paystack_url("https://user@evil.example"));
    }

    #[test]
    fn statuses_parse_from_paystack_text() {
        assert_eq!(
            SubscriptionStatus::from("non-renewing"),
            SubscriptionStatus::NonRenewing
        );
        assert_eq!(SubscriptionStatus::from("active"), SubscriptionStatus::Active);
        assert_eq!(
            SubscriptionStatus::from("paused"),
            SubscriptionStatus::Other("paused".into())
        );
        assert!(SubscriptionStatus::Attention.is_valid());
        assert!(!SubscriptionStatus::Cancelled.is_valid());
        assert_eq!(SubscriptionStatus::NonRenewing.to_string(), "non-renewing");
    }
}
