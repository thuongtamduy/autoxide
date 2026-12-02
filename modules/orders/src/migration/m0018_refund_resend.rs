//! Lượt hoàn gửi lại được an toàn: cột `send_lease_until` (đang có lời gọi / job gửi lượt hoàn tới `ledger` tới mốc
//! này — không ai gửi chen) và index cho job `orders.resend_refunds` (quét lượt hoàn `pending` theo đã / chưa có mã
//! `ledger` rồi `updated_at`, mọi
//! khách, như `ledger_refunds_status_sweep_idx` của `ledger`). Chỉ thêm cột nullable và index: không phá bản đang chạy.

use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

const TABLE: &str = "orders_refunds";
const NAME: &str = "orders_refunds_status_sweep_idx";

impl MigrationName for Migration {
    fn name(&self) -> &str {
        "m0018_refund_resend"
    }
}

#[autoxide_kernel::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(TABLE)
                    .add_column(schema::timestamp_with_time_zone_null("send_lease_until"))
                    .to_owned(),
            )
            .await?;
        super::index(manager, TABLE, NAME, &["status", "ledger_refund_id", "updated_at"], false)
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.drop_index(Index::drop().name(NAME).table(Alias::new(TABLE)).to_owned()).await?;
        manager
            .alter_table(Table::alter().table(TABLE).drop_column("send_lease_until").to_owned())
            .await
    }
}
