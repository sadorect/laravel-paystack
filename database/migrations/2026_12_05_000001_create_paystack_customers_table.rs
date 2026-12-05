use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("paystack_customers", |table| {
            table.id();
            table.string("billable_type");
            table.big_integer("billable_id");
            table.string("customer_code").unique();
            table.string("email");
            table.timestamps();

            table.unique(["billable_type", "billable_id"]);
        })
        .await
}
