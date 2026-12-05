use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("webhook_logs", |table| {
            table.id();
            table.string("event");
            table.string("summary");
            table.timestamps();
        })
        .await
}
