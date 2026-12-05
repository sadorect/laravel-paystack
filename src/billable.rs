//! Cashier-style billing, with customers and subscriptions stored in your database.
//!
//! Enable the `billable` feature, run the package's migrations, and implement [`Billable`] for
//! your user model:
//!
//! ```ignore
//! impl Billable for User {
//!     const BILLABLE_TYPE: &'static str = "users";
//!
//!     fn billable_id(&self) -> i64 {
//!         self.id
//!     }
//!
//!     fn billing_email(&self) -> String {
//!         self.email.clone()
//!     }
//! }
//!
//! // Send the user to checkout for the "pro" plan:
//! let checkout = user.billing().subscribe("default", "PLN_pro").checkout(&paystack, callback_url).await?;
//!
//! // Later, anywhere:
//! if user.billing().subscribed("default").await? { /* … */ }
//! ```
//!
//! Paystack creates the subscription once the first payment succeeds. The webhook route then
//! stores it, and keeps it up to date as it renews, fails or is cancelled.

use laravel::crypt::Encrypted;
use laravel::errors::Status;
use laravel::model::{create, model, update};
use laravel::time::Timestamp;

use crate::{Currency, InitializeTransaction, Money, Paystack, PaystackError, Subscription, SubscriptionStatus};

laravel::db::migrations!(pub(crate) fn migrations = "database/migrations");

/// The status of a stored subscription whose first payment hasn't happened yet.
pub const INCOMPLETE: &str = "incomplete";

/// What went wrong with billing.
#[derive(Debug, thiserror::Error, Status)]
#[non_exhaustive]
pub enum BillingError {
    /// Paystack refused or failed the request.
    #[error(transparent)]
    Paystack(#[from] PaystackError),

    /// The database query failed.
    #[error("the billing records couldn't be read or saved")]
    #[status(500)]
    Database(laravel::Error),

    /// The billable already has a valid subscription with this name.
    #[error("there's already an active subscription named {0}")]
    #[status(409)]
    AlreadySubscribed(String),

    /// The subscription hasn't been confirmed by Paystack yet.
    #[error("the subscription isn't active at Paystack yet")]
    #[status(409)]
    Incomplete,
}

impl From<laravel::Error> for BillingError {
    fn from(error: laravel::Error) -> Self {
        Self::Database(error)
    }
}

/// A Paystack customer that belongs to one of your billable models.
#[model(table = "paystack_customers")]
pub struct PaystackCustomer {
    /// The row's id.
    pub id: i64,
    /// The billable model's [`Billable::BILLABLE_TYPE`].
    pub billable_type: String,
    /// The billable model's id.
    pub billable_id: i64,
    /// The `CUS_…` code.
    pub customer_code: String,
    /// The email address the customer was created with.
    pub email: String,
    /// When it was stored.
    pub created_at: Timestamp,
    /// When it last changed.
    pub updated_at: Timestamp,
}

/// A subscription that belongs to one of your billable models.
#[model(table = "paystack_subscriptions")]
pub struct PaystackSubscription {
    /// The row's id.
    pub id: i64,
    /// The billable model's [`Billable::BILLABLE_TYPE`].
    pub billable_type: String,
    /// The billable model's id.
    pub billable_id: i64,
    /// Your name for it, such as `default`.
    pub name: String,
    /// The `SUB_…` code, once Paystack has created it.
    pub subscription_code: Option<String>,
    /// The plan's `PLN_…` code.
    pub plan_code: String,
    /// The customer's `CUS_…` code.
    pub customer_code: String,
    /// Paystack's status, or [`INCOMPLETE`] before the first payment.
    pub status: String,
    /// The amount charged each period, in subunits.
    pub amount: i64,
    /// The currency code.
    pub currency: String,
    /// When the next charge is due, as Paystack's ISO 8601 text.
    pub next_payment_date: Option<String>,
    /// The reference of the checkout that started it.
    pub checkout_reference: Option<String>,
    /// The token that, with the code, can cancel the subscription. Encrypted at rest.
    #[serde(skip)]
    pub email_token: Option<Encrypted<String>>,
    /// When it was stored.
    pub created_at: Timestamp,
    /// When it last changed.
    pub updated_at: Timestamp,
}

impl PaystackSubscription {
    /// Paystack's status for the subscription.
    #[must_use]
    pub fn paystack_status(&self) -> SubscriptionStatus {
        self.status.as_str().into()
    }

    /// Whether the subscription is paid up for the current period.
    #[must_use]
    pub fn valid(&self) -> bool {
        self.paystack_status().is_valid()
    }

    /// Whether the subscription was cancelled but the paid period hasn't ended yet.
    #[must_use]
    pub fn on_grace_period(&self) -> bool {
        self.paystack_status() == SubscriptionStatus::NonRenewing
    }

    /// Whether the last charge failed. Ask the customer to update their card with
    /// [`PaystackSubscription::manage_link`].
    #[must_use]
    pub fn past_due(&self) -> bool {
        self.paystack_status() == SubscriptionStatus::Attention
    }

    /// The amount charged each period.
    pub fn price(&self) -> Result<Money, PaystackError> {
        let currency: Currency = self.currency.parse()?;
        let subunits = u64::try_from(self.amount).map_err(|_| PaystackError::InvalidResponse)?;

        Ok(Money::subunit(subunits, currency))
    }

    fn code_and_token(&self) -> Result<(&str, crate::Secret), BillingError> {
        match (&self.subscription_code, &self.email_token) {
            (Some(code), Some(token)) => Ok((code, crate::Secret::new(token.as_str()))),
            _ => Err(BillingError::Incomplete),
        }
    }

    /// Cancel the subscription. It stays valid until the end of the paid period.
    pub async fn cancel(&mut self, paystack: &Paystack) -> Result<(), BillingError> {
        let (code, token) = self.code_and_token()?;
        paystack.disable_subscription(code, &token).await?;

        self.sync_from_paystack(paystack).await
    }

    /// Restart a cancelled subscription.
    pub async fn resume(&mut self, paystack: &Paystack) -> Result<(), BillingError> {
        let (code, token) = self.code_and_token()?;
        paystack.enable_subscription(code, &token).await?;

        self.sync_from_paystack(paystack).await
    }

    /// A Paystack page where the customer can change their card.
    pub async fn manage_link(&self, paystack: &Paystack) -> Result<String, BillingError> {
        let code = self.subscription_code.as_deref().ok_or(BillingError::Incomplete)?;

        Ok(paystack.subscription_manage_link(code).await?)
    }

    /// Reload the subscription's state from Paystack.
    pub async fn sync_from_paystack(&mut self, paystack: &Paystack) -> Result<(), BillingError> {
        let code = self.subscription_code.as_deref().ok_or(BillingError::Incomplete)?;
        let subscription = paystack.subscription(code).await?;
        apply(self, &subscription).await
    }
}

/// A model that can have Paystack customers and subscriptions, such as your `User`.
pub trait Billable {
    /// A short, stable name for the model's table, such as `users`. It's stored with each
    /// customer and subscription, so don't change it once you have subscribers.
    const BILLABLE_TYPE: &'static str;

    /// The model's id.
    fn billable_id(&self) -> i64;

    /// The email address Paystack bills.
    fn billing_email(&self) -> String;

    /// Billing for this model.
    fn billing(&self) -> Billing {
        Billing {
            billable_type: Self::BILLABLE_TYPE,
            billable_id: self.billable_id(),
            email: self.billing_email(),
        }
    }
}

/// Billing for one billable model. Get it with [`Billable::billing`].
#[derive(Debug, Clone)]
pub struct Billing {
    billable_type: &'static str,
    billable_id: i64,
    email: String,
}

impl Billing {
    /// The model's Paystack customer, creating it at Paystack if needed.
    pub async fn customer(&self, paystack: &Paystack) -> Result<PaystackCustomer, BillingError> {
        if let Some(customer) = self.stored_customer().await? {
            return Ok(customer);
        }

        let created = paystack.create_customer(&self.email, None, None).await?;

        // The unique index on the billable makes a concurrent request resolve to the same row.
        let customer = PaystackCustomer::first_or_create(
            PaystackCustomer::billable_type.eq(self.billable_type) & PaystackCustomer::billable_id.eq(self.billable_id),
            create!(PaystackCustomer {
                customer_code: created.code,
                email: created.email,
                ..
            }),
        )
        .await?;

        Ok(customer)
    }

    async fn stored_customer(&self) -> Result<Option<PaystackCustomer>, BillingError> {
        Ok(PaystackCustomer::first_where(
            PaystackCustomer::billable_type.eq(self.billable_type) & PaystackCustomer::billable_id.eq(self.billable_id),
        )
        .await?)
    }

    /// Start subscribing to a plan under `name`, such as `default`.
    #[must_use]
    pub fn subscribe(&self, name: impl Into<String>, plan_code: impl Into<String>) -> NewSubscription {
        NewSubscription {
            billing: self.clone(),
            name: name.into(),
            plan_code: plan_code.into(),
        }
    }

    /// The most recent subscription with this name.
    pub async fn subscription(&self, name: &str) -> Result<Option<PaystackSubscription>, BillingError> {
        Ok(PaystackSubscription::query()
            .filter(
                PaystackSubscription::billable_type.eq(self.billable_type)
                    & PaystackSubscription::billable_id.eq(self.billable_id)
                    & PaystackSubscription::name.eq(name),
            )
            .order_by(PaystackSubscription::id.desc())
            .first()
            .await?)
    }

    /// Every stored subscription, newest first.
    pub async fn subscriptions(&self) -> Result<Vec<PaystackSubscription>, BillingError> {
        Ok(PaystackSubscription::query()
            .filter(
                PaystackSubscription::billable_type.eq(self.billable_type)
                    & PaystackSubscription::billable_id.eq(self.billable_id),
            )
            .order_by(PaystackSubscription::id.desc())
            .get()
            .await?)
    }

    /// Whether the model has a valid subscription with this name.
    pub async fn subscribed(&self, name: &str) -> Result<bool, BillingError> {
        Ok(self
            .subscription(name)
            .await?
            .is_some_and(|subscription| subscription.valid()))
    }

    /// Whether the model has a valid subscription with this name, to this plan.
    pub async fn subscribed_to_plan(&self, name: &str, plan_code: &str) -> Result<bool, BillingError> {
        Ok(self
            .subscription(name)
            .await?
            .is_some_and(|subscription| subscription.valid() && subscription.plan_code == plan_code))
    }
}

/// A subscription being started. Finish it with [`NewSubscription::checkout`] or
/// [`NewSubscription::create`].
#[derive(Debug, Clone)]
pub struct NewSubscription {
    billing: Billing,
    name: String,
    plan_code: String,
}

/// A checkout for a new subscription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkout {
    /// Redirect the customer here.
    pub authorization_url: String,
    /// The transaction reference.
    pub reference: String,
}

impl NewSubscription {
    async fn ensure_not_subscribed(&self) -> Result<(), BillingError> {
        if self.billing.subscribed(&self.name).await? {
            return Err(BillingError::AlreadySubscribed(self.name.clone()));
        }
        Ok(())
    }

    /// Send the customer to Paystack's checkout. Paystack creates the subscription once they
    /// pay, and the webhook route stores it.
    pub async fn checkout(self, paystack: &Paystack, callback_url: &str) -> Result<Checkout, BillingError> {
        self.ensure_not_subscribed().await?;

        let plan = paystack.plan(&self.plan_code).await?;
        let customer = self.billing.customer(paystack).await?;
        let reference = format!("sub-{}", laravel::str::random(24).to_lowercase());

        let started = paystack
            .initialize(
                InitializeTransaction::new(&customer.email, plan.amount)
                    .plan(&plan.code)
                    .reference(&reference)
                    .callback_url(callback_url),
            )
            .await?;

        create!(PaystackSubscription {
            billable_type: self.billing.billable_type,
            billable_id: self.billing.billable_id,
            name: self.name,
            plan_code: plan.code,
            customer_code: customer.customer_code,
            status: INCOMPLETE,
            amount: i64::try_from(plan.amount.subunits()).map_err(|_| PaystackError::InvalidResponse)?,
            currency: plan.amount.currency().code(),
            checkout_reference: started.reference.clone(),
            ..
        })
        .await?;

        Ok(Checkout {
            authorization_url: started.authorization_url,
            reference: started.reference,
        })
    }

    /// Subscribe a customer who has already paid with a reusable card, without checkout.
    pub async fn create(self, paystack: &Paystack) -> Result<PaystackSubscription, BillingError> {
        self.ensure_not_subscribed().await?;

        let customer = self.billing.customer(paystack).await?;
        let subscription = paystack
            .create_subscription(&customer.customer_code, &self.plan_code)
            .await?;

        let mut stored = create!(PaystackSubscription {
            billable_type: self.billing.billable_type,
            billable_id: self.billing.billable_id,
            name: self.name,
            plan_code: subscription.plan_code.clone(),
            customer_code: customer.customer_code,
            status: INCOMPLETE,
            amount: 0_i64,
            currency: subscription.amount.currency().code(),
            ..
        })
        .await?;
        apply(&mut stored, &subscription).await?;

        Ok(stored)
    }
}

/// Copy Paystack's state onto a stored subscription.
async fn apply(stored: &mut PaystackSubscription, subscription: &Subscription) -> Result<(), BillingError> {
    let amount = i64::try_from(subscription.amount.subunits()).map_err(|_| PaystackError::InvalidResponse)?;

    update!(stored {
        subscription_code: subscription.code.clone(),
        plan_code: subscription.plan_code.clone(),
        status: subscription.status.as_str(),
        amount,
        currency: subscription.amount.currency().code(),
        next_payment_date: subscription.next_payment_date.clone(),
        email_token: subscription.email_token.expose(),
    })
    .await?;

    Ok(())
}

/// Store a subscription's current state, called by the webhook route.
///
/// The stored row is found by its code, then by the newest incomplete checkout for the same
/// customer and plan. A subscription for a customer this application doesn't know is ignored.
pub(crate) async fn sync_subscription(subscription: &Subscription) -> laravel::Result<()> {
    let by_code =
        PaystackSubscription::first_where(PaystackSubscription::subscription_code.eq(&subscription.code)).await?;

    let stored = match by_code {
        Some(stored) => Some(stored),
        None => {
            PaystackSubscription::query()
                .filter(
                    PaystackSubscription::customer_code.eq(&subscription.customer_code)
                        & PaystackSubscription::plan_code.eq(&subscription.plan_code)
                        & PaystackSubscription::subscription_code.is_null(),
                )
                .order_by(PaystackSubscription::id.desc())
                .first()
                .await?
        }
    };

    let mut stored = if let Some(stored) = stored {
        stored
    } else {
        // Created outside this application, such as on the dashboard: store it if the
        // customer belongs to a billable model.
        let Some(customer) =
            PaystackCustomer::first_where(PaystackCustomer::customer_code.eq(&subscription.customer_code)).await?
        else {
            tracing::info!("Ignored a subscription for a Paystack customer this application doesn't know");
            return Ok(());
        };

        create!(PaystackSubscription {
            billable_type: customer.billable_type,
            billable_id: customer.billable_id,
            name: "default",
            plan_code: subscription.plan_code.clone(),
            customer_code: customer.customer_code,
            status: INCOMPLETE,
            amount: 0_i64,
            currency: subscription.amount.currency().code(),
            ..
        })
        .await?
    };

    apply(&mut stored, subscription).await.map_err(|error| match error {
        BillingError::Database(error) => error,
        other => laravel::abort_with(500, other.to_string()),
    })
}
