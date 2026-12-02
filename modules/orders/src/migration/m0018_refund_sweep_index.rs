//! Index cho job `orders.resend_refunds`: quét lượt hoàn `pending` theo `updated_at` (mọi khách), như
//! `ledger_refunds_status_sweep_idx` của `ledger`. Chỉ thêm index: không phá bản đang chạy.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const NAME: &str = "orders_refunds_status_sweep_idx";

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0018_refund_sweep_index"
    }
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        super::index(manager, "orders_refunds", NAME, &["status", "updated_at"], false).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_index(Index::drop().name(NAME).table(Alias::new("orders_refunds")).to_owned())
            .await
    }
}
