//! Id lượt thu của `ledger` đã trả kỳ (D-20261130-unclaimed-payments): `plans` nhận "kỳ đã trả bằng chính khoản này" theo
//! id lượt thu, không theo mã của đối tác. Cột cho phép null (kỳ trả tay, kỳ trả trước bản này): mở rộng, không phá bản
//! đang chạy.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0017_billing_period_payment"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table("plans_billing_period")
                    .add_column(schema::uuid_null("payment_id"))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter().table("plans_billing_period").drop_column("payment_id").to_owned(),
            )
            .await
    }
}
