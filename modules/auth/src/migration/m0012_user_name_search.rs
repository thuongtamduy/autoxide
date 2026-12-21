//! `auth_user.name_folded`: the name passed through `search::fold` (lowercase, no diacritics), written with every name,
//! so the search by name alone (callers without `auth.read_personal`, who must not search by email) gives the same
//! result on SQLite and Postgres (the database's `LOWER` folds only ASCII on SQLite and follows the locale on
//! Postgres). A data step fills it for the users already stored. No index: a "contains" search reads the rows the other
//! filters left.

use autoxide_kernel::db::{MigrationDb, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::DataStep;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::unstable::search::fold;
use uuid::Uuid;

/// Dòng đọc mỗi lượt khi điền `name_folded` cho người dùng đã có.
const BATCH: u64 = 500;

pub(crate) struct Migration;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0012_user_name_search"
    }

    // Giá trị mặc định chỉ để thêm được cột NOT NULL vào bảng đã có dòng; bước dữ liệu ghi giá trị thật ngay sau đó, và
    // mọi chỗ ghi `name` ghi luôn cột này.
    fn up(&self, plan: &mut Plan) {
        plan.alter_table(
            Alter::table("auth_user").add_column(schema::string("name_folded").default("")),
        );
        plan.data(FillNameFolded);
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("auth_user").drop_column("name_folded"));
    }
}

/// `auth_user` như bước dữ liệu của migration này thấy nó: chỉ các cột bước cần, theo schema lúc đó. Không phải record
/// của module (`crate::user::entity`): record đó theo schema hiện tại, còn migration này chạy mãi trên schema của thời
/// nó. Không khai ở `Manifest::records`.
#[derive(Record)]
#[record(table = "auth_user", scope = tenant)]
struct User {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    name: String,
    name_folded: String,
}

/// Điền `name_folded` (từ `name`) cho mọi người dùng có sẵn của mọi khách (cột tính trong Rust nên không viết được bằng
/// một câu `UPDATE` thuần SQL), đọc từng lô theo `id` để không nạp cả bảng vào bộ nhớ; `update_by_key` ghi mỗi lô bằng
/// một câu, không một câu mỗi dòng. Giá trị tính từ chính dòng nên chạy lại cho cùng kết quả. Cả migration chạy trong
/// một transaction: bảng bị khoá ghi tới khi xong.
struct FillNameFolded;

#[autoxide_kernel::async_trait]
impl DataStep for FillNameFolded {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let mut after = Uuid::nil();
        loop {
            let users = db
                .find::<User>()
                .filter(User::ID.gt(after))
                .order_asc(User::ID)
                .limit(BATCH)
                .all()
                .await?;
            let Some(last) = users.last() else { return Ok(()) };
            after = last.id;
            let filled =
                users.into_iter().map(|user| User { name_folded: fold(&user.name), ..user });
            db.update_by_key(filled, [User::NAME_FOLDED.updated()]).await?;
        }
    }
}
