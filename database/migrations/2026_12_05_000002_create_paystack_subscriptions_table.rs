use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("paystack_subscriptions", |table| {
            table.id();
            table.string("billable_type");
            table.big_integer("billable_id");
            table.string("name");
            table.string("subscription_code").nullable().unique();
            table.string("plan_code");
            table.string("customer_code");
            table.string("status");
            table.big_integer("amount");
            table.string("currency");
            table.string("next_payment_date").nullable();
            table.string("checkout_reference").nullable().unique();
            // Encrypted: with the code, it can cancel the subscription.
            table.text("email_token").nullable();
            table.timestamps();

            table.index(["billable_type", "billable_id", "name"]);
            table.index(["customer_code", "plan_code"]);
        })
        .await
}
