//! Bước dữ liệu của migration (m0008 khoá tên, m0009 khoá khớp và số câu hỏi, m0012 ID đích): dữ liệu mẫu ghi
//! theo schema của thời đó, chạy migration, xem kết quả. Chạy trên database test đang chọn (gate chạy cả SQLite
//! và Postgres).

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::{TestDatabase, all_tenants};
use uuid::Uuid;

async fn connect(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    Database::connect(&reader.finish(config).unwrap().0.database).await.unwrap()
}

/// Chạy migration của module tới ngay trước `name` (`after`: tới ngay sau).
async fn up_to(database: &Database, name: &str, after: bool) {
    let mut migrations = super::all();
    let at = migrations.iter().position(|migration| migration.name() == name).unwrap();
    migrations.truncate(at + usize::from(after));
    Migrator::new(vec![ModuleMigrations::new("comments", migrations)])
        .unwrap()
        .up(database)
        .await
        .unwrap();
}

async fn write(database: &Database, sql: &str, binds: Vec<(&str, Bind)>) {
    let transaction = all_tenants(database).begin_write().await.unwrap();
    let mut query = transaction.sql(sql);
    for (name, value) in binds {
        query = match value {
            Bind::Text(text) => query.bind(name, text),
            Bind::Id(id) => query.bind(name, id),
            Bind::Int(number) => query.bind(name, number),
        };
    }
    query.bind("at", Timestamp::now()).execute().await.unwrap();
    transaction.commit().await.unwrap();
}

enum Bind {
    Text(String),
    Id(Uuid),
    Int(i32),
}

fn text(value: &str) -> Bind {
    Bind::Text(value.to_owned())
}

async fn read<T: autoxide_kernel::unstable::db::FromRow + Send>(
    database: &Database,
    sql: &str,
) -> Vec<T> {
    let transaction = all_tenants(database).begin_write().await.unwrap();
    let rows = transaction.sql(sql).all::<T>().await.unwrap();
    transaction.rollback().await.unwrap();
    rows
}

const PROFILE: &str = "INSERT INTO comments_profiles (user_id, display_name, name_key, created_at, updated_at) \
    VALUES (:id, :name, :key, :at, :at)";

const COMMENT: &str = "INSERT INTO comments_comments (id, target_type, target_id, root_id, depth, author_kind, \
    author_name, email_verified, body, status, content_hash, search_key, reply_count, report_count, created_at, \
    updated_at) VALUES (:id, 'post', :target, :id, :depth, 'guest', :name, FALSE, :body, :status, 'h', '', 0, 0, \
    :at, :at)";

const TARGET: &str = "INSERT INTO comments_targets (target_type, target_id, state, hidden, published_count, \
    pending_count, created_at, updated_at) VALUES ('post', :target, 'open', FALSE, 0, 0, :at, :at)";

#[tokio::test]
async fn buoc_du_lieu_cua_migration_dien_dung_cot_moi() {
    TestDatabase::run(async |test| {
        let database = connect(test).await;
        up_to(&database, "m0008_name_key_lookalikes", false).await;

        // m0008: khoá tên tính lại bằng `name_key`; hai hồ sơ ra cùng khoá thì hồ sơ đến trước giữ khoá.
        let first = Uuid::now_v7();
        let second = Uuid::now_v7();
        for (id, name, key) in [(first, "Lan Anh", "old-1"), (second, "LAN  ANH", "old-2")] {
            write(
                &database,
                PROFILE,
                vec![("id", Bind::Id(id)), ("name", text(name)), ("key", text(key))],
            )
            .await;
        }
        // m0009: câu hỏi gốc (depth 0) đếm theo trạng thái; trả lời và câu đã xoá không đếm.
        for (target, depth, status, body) in [
            ("a", 0, "published", "Hỏi một"),
            ("a", 0, "published", "Hỏi hai"),
            ("a", 0, "pending", "Hỏi ba"),
            ("a", 1, "published", "Trả lời"),
            ("b", 0, "deleted", "Đã xoá"),
        ] {
            write(
                &database,
                COMMENT,
                vec![
                    ("id", Bind::Id(Uuid::now_v7())),
                    ("target", text(target)),
                    ("depth", Bind::Int(depth)),
                    ("name", text("Khách")),
                    ("body", text(body)),
                    ("status", text(status)),
                ],
            )
            .await;
        }
        for target in ["a", "b"] {
            write(&database, TARGET, vec![("target", text(target))]).await;
        }

        up_to(&database, "m0012_target_ids", false).await;
        let keys: Vec<(Uuid, String)> =
            read(&database, "SELECT user_id, name_key FROM comments_profiles").await;
        let key_of = |id: Uuid| keys.iter().find(|(user, _)| *user == id).unwrap().1.clone();
        assert_eq!(key_of(first), crate::text::name_key("Lan Anh"));
        if crate::text::name_key("LAN  ANH") == crate::text::name_key("Lan Anh") {
            assert_eq!(key_of(second), "old-2", "a later profile keeps its key on a clash");
        } else {
            assert_eq!(key_of(second), crate::text::name_key("LAN  ANH"));
        }
        let matches: Vec<(String, String, String)> =
            read(&database, "SELECT body, status, match_key FROM comments_comments ORDER BY body").await;
        for (body, status, key) in matches {
            let expected = if status == "deleted" {
                String::new()
            } else {
                autoxide_kernel::unstable::search::exact_key(&format!("{body} Khách"))
            };
            assert_eq!(key, expected, "{body}");
        }
        let counts: Vec<(String, i64, i64)> = read(
            &database,
            "SELECT target_id, CAST(published_thread_count AS BIGINT), CAST(pending_thread_count AS BIGINT) \
             FROM comments_targets ORDER BY target_id",
        )
        .await;
        assert_eq!(counts, [("a".to_owned(), 2, 1), ("b".to_owned(), 0, 0)]);

        // m0012: mỗi đích một UUIDv7 riêng.
        up_to(&database, "m0012_target_ids", true).await;
        let uids: Vec<(Option<Uuid>,)> = read(&database, "SELECT uid FROM comments_targets").await;
        let uids: Vec<Uuid> = uids.into_iter().map(|(uid,)| uid.unwrap()).collect();
        assert_eq!(uids.len(), 2);
        assert_ne!(uids[0], uids[1]);
        assert!(uids.iter().all(|uid| uid.get_version_num() == 7));
    })
    .await
    .unwrap();
}
