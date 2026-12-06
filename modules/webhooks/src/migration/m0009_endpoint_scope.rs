//! Endpoint theo nhánh (mô hình mối đe doạ 04/12): nút tổ chức của endpoint, người chịu trách nhiệm và bản chụp
//! quyền của họ, lý do máy chủ tự tắt. Endpoint đã có giữ `org_id` NULL — endpoint của cả khách.
//! Index `(tenant_id, org_id, id)`: danh sách lọc theo nhánh của người quản lý, sắp theo `id`.
//!
//! Endpoint đã có không biết ai tạo: trước bản này người chỉ quản lý một nhánh cũng tạo được endpoint nhận event của
//! mọi nhánh. Thành endpoint cả khách không chủ thì đường rò đó sống tiếp sau nâng cấp. Nên endpoint đang bật bị tạm
//! dừng (`paused_reason` = `review_after_upgrade`); người quản lý webhook cho cả khách rà rồi bật lại (bật lại kiểm
//! quyền của họ với mọi event của endpoint, như lúc tạo), hay xoá / tạo lại cho một nút.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Alter, DataStep, Plan};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;

pub(crate) struct Migration;

const TABLE: &str = "webhooks_endpoint";
const INDEX: &str = "webhooks_endpoint_org_idx";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_endpoint_scope"
    }

    fn up(&self, plan: &mut Plan) {
        // Mỗi cột một câu `ALTER`: SQLite chỉ thêm được một cột mỗi câu.
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("org_id")));
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("owner_id")));
        plan.alter_table(Alter::table(TABLE).add_column(schema::uuid_null("owner_credential")));
        plan.alter_table(Alter::table(TABLE).add_column(schema::text_null("owner_limit")));
        plan.alter_table(Alter::table(TABLE).add_column(schema::string_null("paused_reason")));
        plan.create_index(Index::new(INDEX).on(TABLE, ["tenant_id", "org_id", "id"]));
        plan.data(PauseForReview);
    }

    // Endpoint do migration `up` tạm dừng được bật lại khi quay về: bản cũ không có `paused_reason`, đọc `disabled_at`
    // như endpoint người tắt. Bước dữ liệu phải chạy TRƯỚC khi bỏ cột `paused_reason` (nó đọc cột đó).
    fn down(&self, plan: &mut Plan) {
        plan.data(ResumePaused);
        plan.drop_index(INDEX, TABLE);
        for column in ["paused_reason", "owner_limit", "owner_credential", "owner_id", "org_id"] {
            plan.alter_table(Alter::table(TABLE).drop_column(column));
        }
    }
}

/// Tạm dừng endpoint đang bật có từ trước bản này, chờ người quản lý cả khách rà lại.
struct PauseForReview;

// `#[async_trait]`: `DataStep` được gọi qua `dyn` (Rust chưa hỗ trợ trực tiếp hàm `async` trong trait như vậy).
#[autoxide_kernel::async_trait]
impl DataStep for PauseForReview {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // Thời điểm tính trong ứng dụng (UTC): hàm thời gian của hai database viết khác nhau.
        let now = Timestamp::now();
        // tenant-scope: migration tạm dừng endpoint cũ của mọi khách.
        db.sql(
            "UPDATE webhooks_endpoint SET disabled_at = :now, paused_reason = :reason \
             WHERE disabled_at IS NULL",
        )
        .bind("now", now)
        .bind("reason", crate::scope::REVIEW_AFTER_UPGRADE.to_owned())
        .execute()
        .await?;
        Ok(())
    }
}

/// Trả `disabled_at` về NULL cho endpoint bị `PauseForReview` tạm dừng (còn nguyên lý do): trước nâng cấp chúng đang bật.
struct ResumePaused;

#[autoxide_kernel::async_trait]
impl DataStep for ResumePaused {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: migration quay lui cho endpoint của mọi khách.
        db.sql("UPDATE webhooks_endpoint SET disabled_at = NULL WHERE paused_reason = :reason")
            .bind("reason", crate::scope::REVIEW_AFTER_UPGRADE.to_owned())
            .execute()
            .await?;
        Ok(())
    }
}
