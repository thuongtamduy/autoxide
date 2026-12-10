// Test của `transfer`: tách khỏi file chính để file chính dưới 800 dòng.

use super::*;

// Bảng của module có tên kết thúc `_text` vẫn được chép, kể cả bảng ảo (SQLite): chỉ bỏ đúng chỉ mục "chứa"
// của kernel, không bỏ theo mẫu tên.
#[tokio::test]
async fn bang_module_ten_ket_thuc_text_van_duoc_chep() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = crate::config::ConfigReader::new(&source);
        let config = crate::config::DatabaseConfig::read(&mut reader);
        let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        let backend = database.write().get_database_backend();
        let notes = match backend {
            DatabaseBackend::Sqlite => "CREATE VIRTUAL TABLE tmod_notes_text USING fts5(body)",
            _ => "CREATE TABLE tmod_notes_text (body TEXT)",
        };
        for sql in ["CREATE TABLE tmod_plain (id INTEGER)", notes] {
            database
                .write()
                .execute_raw(crate::database::statement(backend, sql, []))
                .await
                .unwrap();
        }
        let tables = module_tables(database.write(), &["tmod"]).await.unwrap();
        assert!(tables.contains(&"tmod_plain".to_owned()), "{tables:?}");
        assert!(tables.contains(&"tmod_notes_text".to_owned()), "{tables:?}");
        // Bảng phụ của bảng ảo (`tmod_notes_text_data`, …) tự có khi bảng ảo được dựng: không chép riêng.
        assert!(tables.iter().all(|name| !name.starts_with("tmod_notes_text_")), "{tables:?}");
    })
    .await
    .unwrap();
}

// Unique index có cột biểu thức (`lower(email)`) bị bỏ cả index trên cả hai database, không thành "unique trên các
// cột còn lại" (SQLite từng giữ phần sau biểu thức: `(lower(email), tenant_id)` thành unique trên `tenant_id`).
#[tokio::test]
async fn unique_index_co_bieu_thuc_bi_bo_ca_index() {
    autoxide_testkit::TestDatabase::run(async |test| {
        let source = crate::config::ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = crate::config::ConfigReader::new(&source);
        let config = crate::config::DatabaseConfig::read(&mut reader);
        let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
        let backend = database.write().get_database_backend();
        for sql in [
            "CREATE TABLE tmod_people (id INTEGER PRIMARY KEY, tenant_id INTEGER, email TEXT, code TEXT, \
             nick TEXT, deleted_at TEXT)",
            "CREATE UNIQUE INDEX tmod_people_email ON tmod_people (lower(email), tenant_id)",
            "CREATE UNIQUE INDEX tmod_people_code ON tmod_people (tenant_id, code)",
            // Điều kiện "dòng sống" của thùng rác: nhận, đánh dấu `live_only`; điều kiện khác: bỏ.
            "CREATE UNIQUE INDEX tmod_people_nick ON tmod_people (tenant_id, nick) WHERE \"deleted_at\" IS NULL",
            "CREATE UNIQUE INDEX tmod_people_other ON tmod_people (tenant_id, email) WHERE code IS NOT NULL",
        ] {
            database
                .write()
                .execute_raw(crate::database::statement(backend, sql, []))
                .await
                .unwrap();
        }
        let indexes = unique_indexes(database.write(), "tmod_people").await.unwrap();
        let mut indexes: Vec<(Vec<String>, bool)> =
            indexes.into_iter().map(|index| (index.columns, index.live_only)).collect();
        indexes.sort();
        let columns = |names: [&str; 2]| names.map(str::to_owned).to_vec();
        assert_eq!(
            indexes,
            vec![(columns(["tenant_id", "code"]), false), (columns(["tenant_id", "nick"]), true)]
        );
    })
    .await
    .unwrap();
}

#[test]
fn nhan_kieu_cot_cua_hai_database() {
    assert_eq!(kind_of("uuid_text"), Some(Kind::Uuid));
    assert_eq!(kind_of("uuid"), Some(Kind::Uuid));
    assert_eq!(kind_of("timestamp_with_timezone_text"), Some(Kind::Timestamp));
    assert_eq!(kind_of("timestamp with time zone"), Some(Kind::Timestamp));
    assert_eq!(kind_of("date_text"), Some(Kind::Date));
    assert_eq!(kind_of("date"), Some(Kind::Date));
    assert_eq!(kind_of("varchar(255)"), Some(Kind::Text));
    assert_eq!(kind_of("character varying"), Some(Kind::Text));
    assert_eq!(kind_of("INTEGER"), Some(Kind::Int));
    assert_eq!(kind_of("bigint"), Some(Kind::BigInt));
    assert_eq!(kind_of("bytea"), Some(Kind::Bytes));
    assert_eq!(kind_of("point"), None);
}

#[test]
fn so_khong_vua_kieu_dich_thi_bao_loi() {
    let big = Value::BigInt(Some(i64::from(i32::MAX) + 1));
    assert!(convert(big, Kind::Int, "t", "c").is_err());
    let small = convert(Value::BigInt(Some(7)), Kind::Int, "t", "c").unwrap();
    assert_eq!(small, Value::Int(Some(7)));
    assert_eq!(convert(Value::Int(None), Kind::BigInt, "t", "c").unwrap(), Value::BigInt(None));
}
