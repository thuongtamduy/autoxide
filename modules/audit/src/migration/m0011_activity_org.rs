//! Cột `audit_entry.org_id`: nút tổ chức của bản ghi mà event nói tới (lấy từ `org_id` của payload; không có thì nút
//! gốc của khách). "Hoạt động gần đây" lọc theo cột này bằng đúng quy tắc phạm vi của permission đọc, nên người làm ở
//! một nhánh chỉ thấy hoạt động về bản ghi của nhánh mình. Index `(tenant_id, org_id, id)` cho bộ lọc đó; dòng có sẵn
//! được điền từ dữ liệu đã lưu (`details` / `after` / `before`).

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{Alter, DataStep, Index, Plan, schema};
use autoxide_kernel::unstable::db::SqlQueries as _;
use uuid::Uuid;

pub(crate) struct Migration;

const INDEX: &str = "audit_entry_org_idx";
/// Số dòng điền mỗi lượt đọc.
const BATCH: i64 = 500;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0011_activity_org"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("audit_entry").add_column(schema::uuid_null("org_id")));
        plan.data(FillOrg);
        plan.create_index(Index::new(INDEX).on("audit_entry", ["tenant_id", "org_id", "id"]));
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_index(INDEX, "audit_entry");
        plan.alter_table(Alter::table("audit_entry").drop_column("org_id"));
    }
}

/// (id, tenant_id, before, after, details) của một dòng.
type Row = (Uuid, Uuid, Option<String>, Option<String>, Option<String>);

/// Điền `org_id` cho các dòng có sẵn theo thứ tự id, từng lượt [`BATCH`] dòng.
struct FillOrg;

#[autoxide_kernel::async_trait]
impl DataStep for FillOrg {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let mut after: Option<Uuid> = None;
        loop {
            // tenant-scope: migration điền cột suy ra cho mọi dòng của mọi khách.
            let query = match after {
                None => db.sql(
                    "SELECT id, tenant_id, before, after, details FROM audit_entry ORDER BY id ASC LIMIT :batch",
                ),
                Some(last) => db
                    .sql(
                        "SELECT id, tenant_id, before, after, details FROM audit_entry WHERE id > :after \
                         ORDER BY id ASC LIMIT :batch",
                    )
                    .bind("after", last),
            };
            let rows = query.bind("batch", BATCH).all::<Row>().await?;
            let count = rows.len();
            for (id, tenant, before, data_after, details) in rows {
                let org = org_of([details.as_deref(), data_after.as_deref(), before.as_deref()])
                    .unwrap_or(tenant);
                // tenant-scope: cập nhật đúng một dòng theo khoá chính.
                db.sql("UPDATE audit_entry SET org_id = :org WHERE id = :id")
                    .bind("org", org)
                    .bind("id", id)
                    .execute()
                    .await?;
                after = Some(id);
            }
            if i64::try_from(count).unwrap_or(i64::MAX) < BATCH {
                break;
            }
        }
        Ok(())
    }
}

/// `org_id` đầu tiên ghi được trong các phần dữ liệu `parts` (theo thứ tự: phần còn lại của payload, `after`,
/// `before` — cùng thứ tự `Delivered::org_id` đọc payload lúc ghi). Nút gốc của khách có id bằng id khách, nên bên
/// gọi lấy id khách khi không có.
fn org_of(parts: [Option<&str>; 3]) -> Option<Uuid> {
    parts.into_iter().flatten().find_map(|text| {
        serde_json::from_str::<serde_json::Value>(text)
            .ok()?
            .get("org_id")?
            .as_str()?
            .parse::<Uuid>()
            .ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lay_org_id_theo_thu_tu_payload() {
        let org = Uuid::now_v7();
        let other = Uuid::now_v7();
        let after = format!(r#"{{"org_id":"{org}"}}"#);
        let before = format!(r#"{{"org_id":"{other}"}}"#);
        assert_eq!(org_of([None, Some(&after), Some(&before)]), Some(org));
        assert_eq!(org_of([Some(r#"{"org_id":null}"#), None, Some(&before)]), Some(other));
        assert_eq!(org_of([Some("not json"), Some("{}"), None]), None);
    }
}
