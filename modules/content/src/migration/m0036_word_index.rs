//! Chỉ mục từ của bản công khai (PT-15): bảng thường `content_published_words` —
//! mỗi từ của một bài đã đăng một dòng `(tenant_id, entry_id, word, locale)` — giống nhau trên hai database. Dòng của
//! bài đã đăng từ trước được tính ngay trong migration, theo lô.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{DataStep, Index, Plan, Table, schema};
use autoxide_kernel::unstable::db::SqlQueries as _;

pub(crate) struct Migration;

const TABLE: &str = "content_published_words";
const PUBLISHED: &str = "content_published";
const PUBLISHED_NEWEST: &str = "content_published_newest_idx";
/// Số bài mỗi lượt tính từ.
const BATCH: i64 = 200;

/// Cột `word`: so sánh theo byte trên cả hai database (Postgres `COLLATE "C"`; SQLite mặc định `BINARY`), để khoảng
/// tiền tố `word >= w AND word < w_next` khớp đúng thứ tự điểm mã Unicode.
fn word(backend: DatabaseBackend) -> schema::Column {
    let mut column = schema::string_len("word", 64);
    if backend == DatabaseBackend::Postgres {
        column = column.extra("COLLATE \"C\"");
    }
    column
}

/// Tính từ cho mọi bài đã đăng, từng lượt [`BATCH`] bài theo khoá chính.
struct Backfill;

#[autoxide_kernel::async_trait]
impl DataStep for Backfill {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let mut after: Option<(uuid::Uuid, uuid::Uuid)> = None;
        loop {
            // tenant-scope: migration dựng chỉ mục từ cho bài của mọi khách.
            let query = match after {
                None => db.sql(
                    "SELECT tenant_id, entry_id, locale, search_key FROM content_published \
                     ORDER BY tenant_id ASC, entry_id ASC LIMIT :batch",
                ),
                Some((tenant, entry)) => db
                    .sql(
                        "SELECT tenant_id, entry_id, locale, search_key FROM content_published \
                         WHERE tenant_id > :after_tenant OR (tenant_id = :after_tenant AND entry_id > :after_entry) \
                         ORDER BY tenant_id ASC, entry_id ASC LIMIT :batch",
                    )
                    .bind("after_tenant", tenant)
                    .bind("after_entry", entry),
            };
            let rows = query
                .bind("batch", BATCH)
                .all::<(uuid::Uuid, uuid::Uuid, String, String)>()
                .await?;
            if rows.is_empty() {
                return Ok(());
            }
            let mut pending: Vec<(uuid::Uuid, uuid::Uuid, String, String)> = Vec::new();
            for (tenant, entry, locale, key) in rows {
                for word in crate::publishing::words::words(&key) {
                    pending.push((tenant, entry, word, locale.clone()));
                    if pending.len() == crate::publishing::words::INSERT_ROWS {
                        insert(db, &mut pending).await?;
                    }
                }
                after = Some((tenant, entry));
            }
            insert(db, &mut pending).await?;
        }
    }
}

/// Chèn `rows` bằng một câu rồi làm rỗng; số dòng mỗi câu do bên gọi giữ dưới
/// [`INSERT_ROWS`](crate::publishing::words::INSERT_ROWS) (trần số tham số bind của SQLite và Postgres).
async fn insert(
    db: &MigrationDb<'_>,
    rows: &mut Vec<(uuid::Uuid, uuid::Uuid, String, String)>,
) -> Result<(), Error> {
    if rows.is_empty() {
        return Ok(());
    }
    let values: Vec<String> =
        (0..rows.len()).map(|n| format!("(:t{n}, :e{n}, :w{n}, :l{n})")).collect();
    let sql = format!(
        "INSERT INTO {TABLE} (tenant_id, entry_id, word, locale) VALUES {}",
        values.join(", ")
    );
    let mut query = db.sql(&sql);
    for (n, (tenant, entry, word, locale)) in rows.drain(..).enumerate() {
        query = query
            .bind(&format!("t{n}"), tenant)
            .bind(&format!("e{n}"), entry)
            .bind(&format!("w{n}"), word)
            .bind(&format!("l{n}"), locale);
    }
    query.execute().await?;
    Ok(())
}

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0036_word_index"
    }

    fn up(&self, plan: &mut Plan) {
        let backend = plan.backend();
        // Chạy lại được: một bản cũ của bộ chạy migration hỏng giữa chừng có thể để lại bảng thiếu dòng. Bảng chỉ
        // chứa dữ liệu dẫn xuất, dựng lại từ đầu. `DROP TABLE IF EXISTS` chạy như nhau trên hai database.
        plan.sql("DROP TABLE IF EXISTS content_published_words");
        plan.create_table(
            Table::new(TABLE)
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("entry_id"))
                .column(word(backend))
                .column(schema::string_len("locale", 35))
                .primary_key(["tenant_id", "entry_id", "word"]),
        );
        plan.data(Backfill);
        // Tìm: khách, ngôn ngữ, rồi khoảng từ; `entry_id` ở cuối để câu chỉ đọc index.
        plan.create_index(
            Index::new("content_published_words_word_idx")
                .on(TABLE, ["tenant_id", "locale", "word", "entry_id"]),
        );
        // Duyệt bài mới nhất của một ngôn ngữ, mọi loại (bước 3 của `publishing::words::matching_ids`, gợi ý tìm): index
        // sẵn có bắt đầu bằng `kind`, không có `kind` thì mỗi trang phải sắp mọi bài.
        plan.create_index(
            Index::new(PUBLISHED_NEWEST)
                .on(PUBLISHED, ["tenant_id", "locale", "published_at", "entry_id"])
                .if_not_exists(),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.sql("DROP INDEX IF EXISTS content_published_newest_idx");
        plan.drop_table(TABLE);
    }
}
