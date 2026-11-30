//! Index cho lịch `ledger.retry_refunds` (D-20261130-unclaimed-payments): quét lượt hoàn `pending` theo `updated_at`, như
//! `ledger_payouts_status_sweep_idx` của lịch `ledger.check_payouts`. Chỉ thêm index: không phá bản đang chạy.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0014_refund_retry_index"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_index(
                Index::create()
                    .name("ledger_refunds_status_sweep_idx")
                    .table(Alias::new("ledger_refunds"))
                    .col(Alias::new("status"))
                    .col(Alias::new("updated_at"))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_index(
                Index::drop()
                    .name("ledger_refunds_status_sweep_idx")
                    .table(Alias::new("ledger_refunds"))
                    .to_owned(),
            )
            .await
    }
}
