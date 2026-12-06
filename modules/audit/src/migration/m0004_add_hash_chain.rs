//! Chuỗi băm của audit log: cột `sequence`, `payload_hash`, `chain_hash` cho
//! `audit_entry`, bảng `audit_chain` giữ đầu chuỗi, và điền chuỗi cho các dòng có sẵn theo thứ tự
//! ID (UUIDv7 = thứ tự xảy ra).
//!
//! Migration này gọi cách băm ở `crate::chain` thay vì chép lại: cách băm `v1` là định dạng lưu
//! trữ, không bao giờ được sửa (bản mới là `v2` riêng), nên migration không đổi theo code.

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{Alter, DataStep, Index, Plan, Table, schema};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use uuid::Uuid;

use crate::chain::{self, Link};

pub(crate) struct Migration;

const INDEX: &str = "audit_entry_sequence_idx";
/// Số dòng điền mỗi lượt đọc.
const BATCH: i64 = 500;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0004_add_hash_chain"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chỉ thêm được một cột mỗi câu `ALTER TABLE`.
        for column in [
            schema::big_integer_null("sequence"),
            schema::string_len_null("payload_hash", 64),
            schema::string_len_null("chain_hash", 64),
        ] {
            plan.alter_table(Alter::table("audit_entry").add_column(column));
        }
        plan.create_table(
            Table::new("audit_chain")
                .column(schema::string_len("name", 32).primary_key())
                .column(schema::big_integer("sequence"))
                .column(schema::string_len("hash", 64)),
        );
        plan.data(FillChain);
        // Unique: hai dòng không thể cùng một vị trí trong chuỗi.
        plan.create_index(Index::unique(INDEX).on("audit_entry", ["sequence"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(INDEX, "audit_entry");
        plan.drop_table("audit_chain");
        for column in ["chain_hash", "payload_hash", "sequence"] {
            plan.alter_table(Alter::table("audit_entry").drop_column(column));
        }
    }
}

/// Một dòng `audit_entry` theo schema của thời migration này (đọc theo vị trí cột trong câu `SELECT`).
type Row = (
    Uuid,
    String,
    String,
    Option<Uuid>,
    Option<Uuid>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Timestamp,
    Timestamp,
);

const COLUMNS: &str = "id, module, action, actor_user_id, actor_api_key_id, actor_kind, subject, before, after, \
                       details, occurred_at, recorded_at";

/// Điền chuỗi `v1` cho các dòng có sẵn theo thứ tự ID (UUIDv7 = thứ tự xảy ra), từng lượt [`BATCH`] dòng, rồi ghi
/// đầu chuỗi.
struct FillChain;

#[autoxide_kernel::async_trait]
impl DataStep for FillChain {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let (mut sequence, mut previous) = (0i64, String::new());
        let mut after: Option<Uuid> = None;
        loop {
            // Bảng chưa có `tenant_id` ở thời migration này: một chuỗi cho cả bảng.
            let query = match after {
                None => db.sql(&format!("SELECT {COLUMNS} FROM audit_entry ORDER BY id ASC LIMIT :batch")),
                Some(last) => db
                    .sql(&format!(
                        "SELECT {COLUMNS} FROM audit_entry WHERE id > :after ORDER BY id ASC LIMIT :batch"
                    ))
                    .bind("after", last),
            };
            let rows = query.bind("batch", BATCH).all::<Row>().await?;
            let count = rows.len();
            for row in rows {
                let (
                    id,
                    module,
                    action,
                    actor_user_id,
                    actor_api_key_id,
                    actor_kind,
                    subject,
                    before,
                    data_after,
                    details,
                    occurred_at,
                    recorded_at,
                ) = row;
                let payload_hash = chain::payload_hash(
                    before.as_deref(),
                    data_after.as_deref(),
                    details.as_deref(),
                );
                sequence += 1;
                let hash = chain::chain_hash(
                    &previous,
                    &Link {
                        sequence,
                        id,
                        module: &module,
                        action: &action,
                        actor_user_id,
                        actor_api_key_id,
                        actor_kind: actor_kind.as_deref(),
                        subject: subject.as_deref(),
                        occurred_at,
                        recorded_at,
                        payload_hash: &payload_hash,
                    },
                );
                db.sql(
                    "UPDATE audit_entry SET sequence = :sequence, payload_hash = :payload_hash, \
                     chain_hash = :chain_hash WHERE id = :id",
                )
                .bind("sequence", sequence)
                .bind("payload_hash", payload_hash)
                .bind("chain_hash", hash.clone())
                .bind("id", id)
                .execute()
                .await?;
                previous = hash;
                after = Some(id);
            }
            if i64::try_from(count).unwrap_or(i64::MAX) < BATCH {
                break;
            }
        }
        db.sql("INSERT INTO audit_chain (name, sequence, hash) VALUES (:name, :sequence, :hash)")
            .bind("name", chain::HEAD.to_owned())
            .bind("sequence", sequence)
            .bind("hash", previous)
            .execute()
            .await?;
        Ok(())
    }
}
