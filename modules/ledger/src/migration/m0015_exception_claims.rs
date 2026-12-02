//! Cột `claimed_payment_id` của `ledger_exceptions` (mục `resolving` nhớ thanh toán đang được ghi thu, để gọi lại hay
//! lịch `ledger.finish_resolving` hoàn tất đúng lệnh đã nhận mục), cột `claim_captured` (chính lệnh đó đã ghi thu), `claim_id` (mã của lần nhận mục) và
//! index cho lịch đó (quét mục `resolving` theo
//! `updated_at`, như `ledger_refunds_status_sweep_idx`). Chỉ thêm cột (nullable / có mặc định) và index: không phá
//! bản đang chạy.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLE: &str = "ledger_exceptions";
const INDEX: &str = "ledger_exceptions_status_sweep_idx";

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0015_exception_claims"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(TABLE)
                    .add_column(schema::uuid_null("claimed_payment_id"))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(TABLE)
                    .add_column(schema::boolean("claim_captured").default(false))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter().table(TABLE).add_column(schema::uuid_null("claim_id")).to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name(INDEX)
                    .table(Alias::new(TABLE))
                    .col(Alias::new("status"))
                    .col(Alias::new("updated_at"))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().name(INDEX).table(Alias::new(TABLE)).to_owned()).await?;
        manager.alter_table(Table::alter().table(TABLE).drop_column("claim_id").to_owned()).await?;
        manager
            .alter_table(Table::alter().table(TABLE).drop_column("claim_captured").to_owned())
            .await?;
        manager
            .alter_table(Table::alter().table(TABLE).drop_column("claimed_payment_id").to_owned())
            .await
    }
}
