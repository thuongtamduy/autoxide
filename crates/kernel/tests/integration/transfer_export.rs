//! Bản xuất dữ liệu của khách (`TenantTables::export`): mỗi kiểu cột ra JSON đúng dạng — thời điểm RFC
//! 3339, ngày `YYYY-MM-DD`, NULL là `null` — chỉ dòng của khách được xuất, cột bí mật bị bỏ, giá trị đã niêm phong
//! (`sealed:`) ra `null` dù cột tên gì.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::host::transfer::{CopiedTable, TenantTables};
use autoxide_kernel::migration::ModuleMigrations;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait;
use sea_orm::sea_query::{Alias, Query};
use serde_json::{Value, json};
use uuid::Uuid;

struct CreateTable;

impl autoxide_kernel::migration::Migration for CreateTable {
    fn name(&self) -> &'static str {
        "m0001_create_entry"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("keep_entry")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("name", 50))
                .column(schema::timestamp_with_time_zone("at"))
                .column(schema::date("day"))
                .column(schema::date_null("maybe_day"))
                .column(schema::string_len_null("token_hash", 100))
                // Tên không khớp luật tên của cột bí mật, như `notifications_device_tokens.token`.
                .column(schema::text_null("token")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("keep_entry");
    }
}

async fn connect(url: &str) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", url)]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    Migrator::new(vec![ModuleMigrations::new("keep", vec![Box::new(CreateTable)])])
        .unwrap()
        .up(&database)
        .await
        .unwrap();
    database
}

async fn insert(
    database: &Database,
    tenant: Uuid,
    id: Uuid,
    maybe_day: Option<Date>,
    token: Option<&str>,
) {
    let at: Timestamp = "2026-11-21T10:00:00.123456Z".parse().unwrap();
    let day: Date = "2026-11-21".parse().unwrap();
    let statement = Query::insert()
        .into_table(Alias::new("keep_entry"))
        .columns(
            ["id", "tenant_id", "name", "at", "day", "maybe_day", "token_hash", "token"]
                .map(Alias::new),
        )
        .values_panic([
            id.into(),
            tenant.into(),
            "Ada".into(),
            at.into(),
            day.into(),
            maybe_day.into(),
            "secret".into(),
            token.into(),
        ])
        .to_owned();
    database.write().execute(&statement).await.unwrap();
}

#[tokio::test]
async fn ban_xuat_giu_ngay_thoi_diem_va_null() {
    TestDatabase::run(async |test| {
        let database = connect(test.url()).await;
        let tenant = Uuid::now_v7();
        let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
        let sealed = "sealed:v1:0011aabb:bm90LWEtcmVhbC1jaXBoZXJ0ZXh0";
        insert(&database, tenant, first, Some("2026-12-01".parse().unwrap()), Some(sealed)).await;
        insert(&database, tenant, second, None, Some("visible")).await;
        insert(&database, Uuid::now_v7(), Uuid::now_v7(), None, None).await;

        let tables = TenantTables::read(&database, &database, &["keep"], &[]).await.unwrap();
        let (sink, mut receiver) = tokio::sync::mpsc::channel(8);
        let counted =
            tables.export(&database, TenantId::from_uuid(tenant), &sink, &[], &[]).await.unwrap();
        drop(sink);
        assert_eq!(counted, [CopiedTable::new("keep_entry", 2)]);

        let mut text = Vec::new();
        while let Some(chunk) = receiver.recv().await {
            text.extend_from_slice(&chunk.unwrap());
        }
        let mut lines: Vec<Value> = String::from_utf8(text)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        lines.sort_by_key(|line| line["row"]["id"].as_str().unwrap().to_owned());
        let row = |id: Uuid, maybe_day: Value, token: Value| {
            json!({"table": "keep_entry", "row": {
                "id": id.to_string(),
                "tenant_id": tenant.to_string(),
                "name": "Ada",
                "at": "2026-11-21T10:00:00.123456+00:00",
                "day": "2026-11-21",
                "maybe_day": maybe_day,
                "token": token,
            }})
        };
        // `token_hash` là cột bí mật: không có trong bản xuất. `token` giữ cột, nhưng giá trị đã niêm phong ra `null`.
        assert_eq!(
            lines,
            [
                row(first, json!("2026-12-01"), Value::Null),
                row(second, Value::Null, json!("visible")),
            ]
        );
    })
    .await
    .unwrap();
}

/// Cột module khai secret (`Manifest::secret_columns`) không vào bản xuất; giá trị niêm phong lồng trong văn bản JSON
/// thành `null`, phần còn lại giữ nguyên.
#[tokio::test]
async fn ban_xuat_bo_cot_khai_secret_va_gia_tri_niem_phong_long() {
    TestDatabase::run(async |test| {
        let database = connect(test.url()).await;
        let tenant = Uuid::now_v7();
        let nested = r#"{"key":"sealed:v1:0011aabb:bm90LWEtcmVhbC1jaXBoZXJ0ZXh0","plain":["x"]}"#;
        insert(&database, tenant, Uuid::now_v7(), None, Some(nested)).await;
        let tables = TenantTables::read(&database, &database, &["keep"], &[]).await.unwrap();
        let (sink, mut receiver) = tokio::sync::mpsc::channel(8);
        tables
            .export(&database, TenantId::from_uuid(tenant), &sink, &[("keep_entry", "name")], &[])
            .await
            .unwrap();
        drop(sink);
        let mut text = Vec::new();
        while let Some(chunk) = receiver.recv().await {
            text.extend_from_slice(&chunk.unwrap());
        }
        let line: Value = serde_json::from_slice(&text).unwrap();
        assert!(line["row"].get("name").is_none(), "{line}");
        let token: Value = serde_json::from_str(line["row"]["token"].as_str().unwrap()).unwrap();
        assert_eq!(token, json!({"key": null, "plain": ["x"]}));
    })
    .await
    .unwrap();
}

/// Bảng module khai không xuất (`Manifest::unexported_tables`): không dòng nào, không cả số dòng.
#[tokio::test]
async fn ban_xuat_bo_bang_khai_khong_xuat() {
    TestDatabase::run(async |test| {
        let database = connect(test.url()).await;
        let tenant = Uuid::now_v7();
        insert(&database, tenant, Uuid::now_v7(), None, Some("visible")).await;
        let tables = TenantTables::read(&database, &database, &["keep"], &[]).await.unwrap();
        let (sink, mut receiver) = tokio::sync::mpsc::channel(8);
        let counted = tables
            .export(&database, TenantId::from_uuid(tenant), &sink, &[], &["keep_entry"])
            .await
            .unwrap();
        drop(sink);
        assert!(counted.is_empty(), "{counted:?}");
        assert!(receiver.recv().await.is_none(), "nothing written");
    })
    .await
    .unwrap();
}
