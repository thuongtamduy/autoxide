//! The notifications already received (`kernel_inbound_deliveries`), in the database of the tenant that received each: written
//! in the module's own transaction, so a notification counts as received exactly when what the module stored is committed.
//!
//! On a merge the rows go with the data; on a split both tenants keep them, since either may be offered the notification
//! when it is sent again.

use jiff::SignedDuration;
use sea_orm::sea_query::{Alias, Condition, Expr, ExprTrait as _};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::{InboundAnswer, MAX_ANSWER_BYTES, REMEMBERED_DAYS};
use crate::database::Database;
use crate::db::{Queries as _, Record, TenantKey, TenantTx};
use crate::error::Error;
use crate::migration::{Index, Migration, Plan, Table, schema};
use crate::privacy::{DataCategory, Keep, RetentionPolicy};
use crate::tenancy::{TenantContext, TenantId};
use crate::time::Timestamp;

const TABLE: &str = "kernel_inbound_deliveries";

/// One notification received. Primary key: (`tenant_id`, `id`).
#[derive(Record, Clone, Debug)]
#[record(table = "kernel_inbound_deliveries", scope = tenant)]
pub(crate) struct DeliveryRow {
    pub(crate) tenant_id: TenantKey,
    /// [`delivery_key`].
    pub(crate) id: Uuid,
    pub(crate) received_at: Timestamp,
    /// The answer given, to be given again.
    pub(crate) status: i32,
    pub(crate) content_type: String,
    pub(crate) body: String,
}

/// Migration of the kernel: the table of [`DeliveryRow`].
pub(crate) struct InboundDeliveries;

impl Migration for InboundDeliveries {
    fn name(&self) -> &'static str {
        "m0013_inbound_deliveries"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("kernel_inbound_deliveries")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::timestamp_with_time_zone("received_at"))
                .column(schema::integer("status"))
                .column(schema::string_len("content_type", 100))
                .column(schema::text("body"))
                .primary_key(["tenant_id", "id"]),
        );
        // Lượt dọn mỗi giờ của mọi khách trên database.
        plan.create_index(
            Index::new("kernel_inbound_deliveries_sweep_idx")
                .on("kernel_inbound_deliveries", ["received_at"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("kernel_inbound_deliveries");
    }
}

/// The key of notification `id` sent to webhook `path` at an address `issuer` gave out. The issuer is part of it: once two
/// tenants are merged, their two provider accounts may number their notifications alike.
//
// Băm về một UUID thay vì giữ nguyên chữ: khoá ngắn và cố định, ID của nhà cung cấp dài bao nhiêu cũng được, và bước so khoá
// của lượt tách / gộp tra theo cột UUID được.
pub(super) fn delivery_key(issuer: TenantId, path: &str, id: &str) -> Uuid {
    let mut hash = Sha256::new();
    hash.update(issuer.as_uuid().as_bytes());
    // Độ dài đứng trước chữ: hai cặp (path, id) khác nhau không bao giờ nối thành cùng một chuỗi.
    hash.update((path.len() as u64).to_be_bytes());
    hash.update(path.as_bytes());
    hash.update(id.as_bytes());
    let digest = hash.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

/// Claims notification `id` in `transaction`: `false` when it was received before. Of two transactions claiming it at once,
/// the second waits for the first to end and is told `false` only if that one committed.
pub(super) async fn claim(
    transaction: &TenantTx,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<bool, Error> {
    let row = DeliveryRow {
        tenant_id: TenantKey::new(tenant.id()),
        id,
        received_at: Timestamp::now(),
        status: 204,
        content_type: String::new(),
        body: String::new(),
    };
    let inserted = transaction
        .insert(row)
        .on_conflict_do_nothing([DeliveryRow::TENANT_ID.key(), DeliveryRow::ID.key()])
        .exec()
        .await?;
    Ok(inserted > 0)
}

/// Keeps the answer to notification `id` claimed in `transaction`.
pub(super) async fn keep_answer(
    transaction: &TenantTx,
    id: Uuid,
    answer: &InboundAnswer,
) -> Result<(), Error> {
    if answer.body.len() > MAX_ANSWER_BYTES || answer.content_type.len() > 100 {
        return Err(Error::internal(format!(
            "the answer to an inbound webhook has {} bytes; at most {MAX_ANSWER_BYTES} are kept",
            answer.body.len()
        )));
    }
    transaction
        .update::<DeliveryRow>()
        .set(DeliveryRow::STATUS, i32::from(answer.status))
        .set(DeliveryRow::CONTENT_TYPE, answer.content_type.clone())
        .set(DeliveryRow::BODY, answer.body.clone())
        .filter(DeliveryRow::ID.eq(id))
        .exec()
        .await
        .map(drop)
}

/// The answer given to notification `id` when it was received.
pub(super) async fn answer_given(
    tenant: &TenantContext,
    id: Uuid,
) -> Result<Option<InboundAnswer>, Error> {
    // `read_latest()`: lượt vừa nhận xong ở máy chủ khác, bản sao đọc có thể chưa thấy.
    let row = tenant
        .db()
        .read_latest()
        .find::<DeliveryRow>()
        .filter(DeliveryRow::ID.eq(id))
        .one()
        .await?;
    Ok(row.map(|row| InboundAnswer {
        status: u16::try_from(row.status).unwrap_or(204),
        content_type: row.content_type,
        body: row.body,
    }))
}

/// Deletes, on `database`, the notifications of every tenant received more than [`REMEMBERED_DAYS`] days ago. The job worker
/// calls it in its hourly clean-up. Returns the rows deleted.
pub(crate) async fn purge(database: &Database) -> Result<u64, Error> {
    let before = Timestamp::now() - SignedDuration::from_hours(24 * i64::from(REMEMBERED_DAYS));
    let old = Condition::all().add(Expr::col(Alias::new("received_at")).lt(before));
    // tenant-scope: dọn theo hạn mọi khách của database, không đọc dữ liệu nào ra.
    crate::db::delete_in_batches(database.write(), TABLE, &["tenant_id", "id"], old).await
}

pub(crate) fn retention_policy() -> RetentionPolicy {
    RetentionPolicy::new(
        "kernel.inbound_deliveries",
        "Webhook notifications received from a tenant's providers: a hash of the provider's id and the answer given, so that \
         one sent again is not received twice. The notification itself is not kept here.",
        DataCategory::Basic,
        Keep::Days(REMEMBERED_DAYS),
    )
}
