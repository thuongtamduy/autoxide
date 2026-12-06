//! Hỏi đáp trên `comments`:
//!
//! - `comments_comments.badges`: mã nhãn của tác giả lúc viết (`seller,verified_buyer`), tính
//!   một lần lúc ghi để đường đọc không gọi sang module khác; rỗng là không nhãn.
//! - `comments_comments.match_key`: chữ và tên dạng `search::exact_key` — tầng "khớp đúng dấu"
//!   khi tìm, xếp trước tầng không dấu (`search_key`).
//! - `comments_targets.published_thread_count` / `pending_thread_count`: số bình luận GỐC (câu
//!   hỏi) đang hiện / chờ duyệt, tách khỏi số đếm mọi bình luận.
//!
//! Dòng có sẵn được tính lại trong Rust (khoá tìm) và bằng câu đếm theo nhóm (số đếm).

use std::collections::HashMap;

use autoxide_kernel::db::MigrationDb;
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{Alter, DataStep, Plan, schema};
use autoxide_kernel::unstable::db::SqlQueries as _;
use uuid::Uuid;

pub(crate) struct Migration;

/// Số dòng điền mỗi lượt đọc.
const BATCH: i64 = 500;

impl autoxide_kernel::migration::Migration for Migration {
    fn name(&self) -> &'static str {
        "m0009_questions"
    }

    fn up(&self, plan: &mut Plan) {
        // SQLite chỉ thêm được một cột mỗi câu `ALTER TABLE`.
        for column in [schema::text("badges").default(""), schema::text("match_key").default("")] {
            plan.alter_table(Alter::table("comments_comments").add_column(column));
        }
        for column in [
            schema::integer("published_thread_count").default(0),
            schema::integer("pending_thread_count").default(0),
        ] {
            plan.alter_table(Alter::table("comments_targets").add_column(column));
        }
        plan.data(FillMatchKeys);
        plan.data(FillThreadCounts);
    }

    fn down(&self, plan: &mut Plan) {
        for column in ["badges", "match_key"] {
            plan.alter_table(Alter::table("comments_comments").drop_column(column));
        }
        for column in ["published_thread_count", "pending_thread_count"] {
            plan.alter_table(Alter::table("comments_targets").drop_column(column));
        }
    }
}

/// `match_key` của bình luận có sẵn, cùng công thức với lúc viết (`posting.rs`): chữ và tên
/// khách. Bình luận đã xoá giữ khoá rỗng như `search_key`.
struct FillMatchKeys;

#[autoxide_kernel::async_trait]
impl DataStep for FillMatchKeys {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let mut after: Option<Uuid> = None;
        loop {
            // tenant-scope: migration điền cột mới cho mọi dòng của mọi khách.
            let query = match after {
                None => db.sql(
                    "SELECT id, body, author_name, status FROM comments_comments \
                     ORDER BY id ASC LIMIT :batch",
                ),
                Some(id) => db
                    .sql(
                        "SELECT id, body, author_name, status FROM comments_comments \
                         WHERE id > :after ORDER BY id ASC LIMIT :batch",
                    )
                    .bind("after", id),
            };
            let rows =
                query.bind("batch", BATCH).all::<(Uuid, String, Option<String>, String)>().await?;
            let Some((last, ..)) = rows.last() else {
                return Ok(());
            };
            after = Some(*last);
            for (id, body, name, status) in rows {
                if status == "deleted" {
                    continue;
                }
                let key = autoxide_kernel::unstable::search::exact_key(&format!(
                    "{body} {}",
                    name.as_deref().unwrap_or_default()
                ));
                db.sql("UPDATE comments_comments SET match_key = :key WHERE id = :id")
                    .bind("key", key)
                    .bind("id", id)
                    .execute()
                    .await?;
            }
        }
    }
}

/// Số câu hỏi đang hiện / chờ duyệt của mỗi đích có sẵn: một câu đếm theo nhóm, rồi ghi từng đích.
struct FillThreadCounts;

#[autoxide_kernel::async_trait]
impl DataStep for FillThreadCounts {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        // tenant-scope: migration điền cột mới cho mọi dòng của mọi khách.
        let rows = db
            .sql(
                "SELECT target_type, target_id, status, COUNT(id) AS found FROM comments_comments \
                 WHERE depth = 0 AND status IN ('published', 'pending') \
                 GROUP BY target_type, target_id, status",
            )
            .all::<(String, String, String, i64)>()
            .await?;
        let mut counts: HashMap<(String, String), (i64, i64)> = HashMap::new();
        for (kind, id, status, found) in rows {
            let entry = counts.entry((kind, id)).or_default();
            if status == "published" {
                entry.0 = found;
            } else {
                entry.1 = found;
            }
        }
        for ((kind, id), (published, pending)) in counts {
            db.sql(
                "UPDATE comments_targets SET published_thread_count = :published, \
                 pending_thread_count = :pending WHERE target_type = :kind AND target_id = :id",
            )
            .bind("published", published)
            .bind("pending", pending)
            .bind("kind", kind)
            .bind("id", id)
            .execute()
            .await?;
        }
        Ok(())
    }
}
