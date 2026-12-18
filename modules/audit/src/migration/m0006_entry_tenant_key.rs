//! Khoá chính `audit_entry` thành (`tenant_id`, `id`) thay vì chỉ `id`. Tách khách ghi lại dòng audit về nhánh vào chuỗi
//! của khách mới với CÙNG `id` (bản gốc ở lại khách nguồn); gộp nhánh đó sau này vào một khách khác nằm cùng database với
//! khách nguồn cũ thì dòng không ghi lại được nếu khoá chỉ là `id` — khách nhận sẽ thiếu nhật ký luật bắt giữ. Hai khách
//! giữ hai bản của cùng một sự kiện là đúng: mỗi chuỗi của một khách.
//!
//! Postgres: đổi khoá chính tại chỗ — dựng index unique mới, rồi một câu `ALTER` bỏ khoá chính cũ, nhận index mới làm
//! khoá chính (chỉ đổi metadata). Không chép dòng, không dựng lại 10 index: 1 triệu dòng 0,55 s thay vì 13 s khi dựng lại
//! bảng (số đo ở `changelog.d/audit-entry-tenant-key.upgrade.md`). SQLite không đổi được khoá chính bằng `ALTER`: dựng lại bảng —
//! tạo bảng mới, chép mọi dòng (một câu `INSERT … SELECT`), bỏ bảng cũ (cùng index của nó), đổi tên, tạo lại index;
//! transaction của migration giữ quyền ghi duy nhất từ câu đầu. `down` từ chối khi đã có hai dòng cùng `id`.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;

pub(crate) struct Migration;

/// Bảng tạm trong lúc dựng lại.
const REKEYED: &str = "audit_entry_rekeyed";

/// Mọi cột của `audit_entry` (m0001 + m0005), theo thứ tự.
const COLUMNS: &str = "tenant_id, id, module, action, actor_user_id, actor_api_key_id, subject, before, after, \
     details, occurred_at, recorded_at, actor_kind, sequence, payload_hash, chain_hash, chain_key_id, org_id, \
     request_id, client_ip, client_port, origin_mac";

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0006_entry_tenant_key"
    }

    fn up(&self, plan: &mut Plan) {
        match plan.backend() {
            DatabaseBackend::Postgres => {
                plan.sql(LOCK);
                rekey(plan, "audit_entry_tenant_key", &["tenant_id", "id"]);
            }
            DatabaseBackend::Sqlite => rebuild(plan, schema::uuid("id"), true),
        }
    }

    fn down(&self, plan: &mut Plan) {
        match plan.backend() {
            // Khoá trước khi kiểm: không lượt tách / gộp nào chép thêm `id` trùng giữa lần kiểm và lúc tạo index.
            DatabaseBackend::Postgres => {
                plan.sql(LOCK);
                plan.data(NoSharedIds);
                rekey(plan, "audit_entry_id_key", &["id"]);
            }
            // SQLite chỉ một kết nối ghi: transaction của migration đã giữ nó từ đầu.
            DatabaseBackend::Sqlite => {
                plan.data(NoSharedIds);
                rebuild(plan, schema::pk_uuid("id"), false);
            }
        }
    }
}

/// Postgres: khoá cả bảng ngay câu đầu của migration, tới hết transaction (xem [`rekey`]). `LOCK` chờ mọi transaction
/// đang chạm bảng (vd. một lần xuất audit dài) xong; trong lúc chờ, đọc / ghi mới cũng xếp hàng sau nó.
const LOCK: &str = "LOCK TABLE audit_entry IN ACCESS EXCLUSIVE MODE";

/// Postgres: khoá chính `audit_entry_pkey` thành `columns`, sau [`LOCK`]. Khoá ACCESS EXCLUSIVE ngay câu đầu:
/// `CREATE UNIQUE INDEX` (không `CONCURRENTLY`: migration chạy trong transaction) chỉ cần SHARE, nhưng `ALTER` cần
/// ACCESS EXCLUSIVE; nâng khoá giữa chừng thì một transaction của máy chủ đang chạy vừa đọc rồi ghi bảng (bộ ghi audit)
/// chờ migration trong khi migration chờ nó — deadlock, Postgres huỷ migration. Lấy đủ khoá từ đầu thì mọi lần đọc / ghi
/// bảng chỉ chờ (cỡ 0,55 s / 1 triệu dòng) rồi chạy tiếp. `ADD CONSTRAINT … USING INDEX` đổi tên index thành
/// `audit_entry_pkey`, như bản cài mới.
fn rekey(plan: &mut Plan, index: &str, columns: &[&str]) {
    plan.sql(format!("CREATE UNIQUE INDEX {index} ON audit_entry ({})", columns.join(", ")));
    plan.sql(format!(
        "ALTER TABLE audit_entry DROP CONSTRAINT audit_entry_pkey, \
         ADD CONSTRAINT audit_entry_pkey PRIMARY KEY USING INDEX {index}"
    ));
}

/// SQLite: dựng lại `audit_entry` với cột `id` là `id`; `tenant_key`: khoá chính (`tenant_id`, `id`).
fn rebuild(plan: &mut Plan, id: schema::Column, tenant_key: bool) {
    let table = Table::new(REKEYED)
        .column(schema::uuid("tenant_id"))
        .column(id)
        .column(schema::string_len("module", 64))
        .column(schema::string_len("action", 128))
        .column(schema::uuid_null("actor_user_id"))
        .column(schema::uuid_null("actor_api_key_id"))
        .column(schema::string_len_null("subject", 200))
        .column(schema::text_null("before"))
        .column(schema::text_null("after"))
        .column(schema::text_null("details"))
        .column(schema::timestamp_with_time_zone("occurred_at"))
        .column(schema::timestamp_with_time_zone("recorded_at"))
        .column(schema::string_len_null("actor_kind", 16))
        .column(schema::big_integer_null("sequence"))
        .column(schema::string_len_null("payload_hash", 64))
        .column(schema::string_len_null("chain_hash", 64))
        .column(schema::uuid_null("chain_key_id"))
        .column(schema::uuid("org_id"))
        .column(schema::string_len_null("request_id", 64))
        .column(schema::string_len_null("client_ip", 45))
        .column(schema::integer_null("client_port"))
        .column(schema::string_len_null("origin_mac", 64));
    plan.create_table(if tenant_key { table.primary_key(["tenant_id", "id"]) } else { table });
    plan.sql(format!("INSERT INTO {REKEYED} ({COLUMNS}) SELECT {COLUMNS} FROM audit_entry"));
    plan.drop_table("audit_entry");
    plan.rename_table(REKEYED, "audit_entry");
    for (name, columns) in [
        ("audit_entry_action_idx", &["tenant_id", "action", "id"][..]),
        ("audit_entry_actor_idx", &["tenant_id", "actor_user_id", "id"]),
        ("audit_entry_actor_kind_idx", &["tenant_id", "actor_kind", "id"]),
        ("audit_entry_module_idx", &["tenant_id", "module", "id"]),
        ("audit_entry_org_idx", &["tenant_id", "org_id", "id"]),
        ("audit_entry_subject_idx", &["tenant_id", "subject", "id"]),
        ("audit_entry_subject_action_idx", &["tenant_id", "subject", "action"]),
        // Trùng cột với khoá chính sau `up`; giữ theo quy ước `<bảng>_tenant_list_idx` (testkit kiểm), như các bảng khác.
        ("audit_entry_tenant_list_idx", &["tenant_id", "id"]),
        ("audit_entry_request_idx", &["tenant_id", "request_id", "id"]),
    ] {
        plan.create_index(Index::new(name).on("audit_entry", columns.iter().copied()));
    }
    plan.create_index(
        Index::unique("audit_entry_sequence_idx").on("audit_entry", ["tenant_id", "sequence"]),
    );
}

/// `down`: khoá chính chỉ `id` không giữ được hai dòng cùng `id` (cùng sự kiện ở hai khách sau tách / gộp) — dừng, nói rõ.
struct NoSharedIds;

#[autoxide_kernel::async_trait]
impl DataStep for NoSharedIds {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        use autoxide_kernel::unstable::db::SqlQueries as _;
        let shared = db
            .sql("SELECT id FROM audit_entry GROUP BY id HAVING COUNT(id) > 1 LIMIT 1")
            .all::<(uuid::Uuid,)>()
            .await?;
        if let Some((id,)) = shared.first() {
            return Err(Error::internal(format!(
                "audit entry {id} is kept by two tenants (a split or merge recorded it again): the older schema keys \
                 entries by id alone and cannot hold both; roll back to a version from before this migration only \
                 from a backup taken before it"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "m0006_entry_tenant_key_tests.rs"]
mod tests;
