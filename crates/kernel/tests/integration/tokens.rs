//! Token dùng một lần: chỉ dùng được một lần, đúng mục đích, còn hạn; dùng đồng thời thì đúng
//! một bên thắng; thu hồi, liệt kê gần đây, dọn dẹp. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::module::Manifest;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use jiff::SignedDuration;
use std::sync::Arc;

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::module::Module;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};
use autoxide_kernel::unstable::tokens::OneTimeTokens;
use autoxide_testkit::TestDatabase;

struct Demo;

impl Module for Demo {
    fn manifest(&self) -> Manifest {
        Manifest::new("demo", "").migrations(|| {
            vec![autoxide_testkit::migration(
                "m0001_create_tokens",
                |plan| {
                    autoxide_kernel::unstable::tokens::create_table(plan, "demo");
                },
                |plan| {
                    autoxide_kernel::unstable::tokens::drop_table(plan, "demo");
                },
            )]
        })
    }
}

async fn database(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    let database = Database::connect(&reader.finish(config).unwrap().0).await.unwrap();
    Modules::new(vec![Box::new(Demo)]).unwrap().migrator().unwrap().up(&database).await.unwrap();
    database
}

#[tokio::test]
async fn dung_mot_lan_dung_muc_dich_con_han() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let tokens = OneTimeTokens::new("demo");
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let issued = tokens
            .issue(
                &write,
                &tenant,
                "confirm",
                "sub-1",
                Some("a@example.com"),
                SignedDuration::from_hours(1),
            )
            .await
            .unwrap();
        assert_eq!(issued.token.len(), 43);
        assert!(
            tokens.consume(&write, &tenant, "other", &issued.token).await.unwrap().is_none(),
            "wrong purpose"
        );
        let used =
            tokens.consume(&write, &tenant, "confirm", &issued.token).await.unwrap().unwrap();
        assert_eq!(
            (used.id, used.subject.as_str(), used.data.as_deref()),
            (issued.id, "sub-1", Some("a@example.com"))
        );
        assert!(
            tokens.consume(&write, &tenant, "confirm", &issued.token).await.unwrap().is_none(),
            "used once"
        );
        assert!(tokens.consume(&write, &tenant, "confirm", "nonsense").await.unwrap().is_none());

        let expired = tokens
            .issue(&write, &tenant, "confirm", "sub-1", None, SignedDuration::from_secs(-1))
            .await
            .unwrap();
        assert!(
            tokens.consume(&write, &tenant, "confirm", &expired.token).await.unwrap().is_none(),
            "expired"
        );
        // Token không lưu nguyên văn.
        let rows: Vec<(i64,)> = write
            .sql("SELECT COUNT(*) FROM demo_tokens WHERE token_hash = :token")
            .bind("token", issued.token.clone())
            .all()
            .await
            .unwrap();
        assert_eq!(rows, vec![(0,)]);
        write.commit().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gan_day_thu_hoi_va_don_dep() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let tokens = OneTimeTokens::new("demo");
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let first = tokens
            .issue(
                &write,
                &tenant,
                "verify",
                "user-1",
                Some("a@example.com"),
                SignedDuration::from_hours(1),
            )
            .await
            .unwrap();
        tokens
            .issue(
                &write,
                &tenant,
                "verify",
                "user-1",
                Some("b@example.com"),
                SignedDuration::from_hours(1),
            )
            .await
            .unwrap();
        tokens
            .issue(&write, &tenant, "verify", "user-2", None, SignedDuration::from_hours(1))
            .await
            .unwrap();
        let recent = tokens
            .recent(
                &write,
                &tenant,
                "verify",
                "user-1",
                Timestamp::now() - SignedDuration::from_mins(1),
            )
            .await
            .unwrap();
        let data: Vec<_> = recent.iter().map(|token| token.data.as_deref()).collect();
        assert_eq!(data, [Some("b@example.com"), Some("a@example.com")]);
        assert!(
            tokens
                .recent(
                    &write,
                    &tenant,
                    "verify",
                    "user-1",
                    Timestamp::now() + SignedDuration::from_mins(1)
                )
                .await
                .unwrap()
                .is_empty()
        );

        assert_eq!(tokens.revoke(&write, &tenant, "verify", "user-1").await.unwrap(), 2);
        let other = tokens
            .issue(&write, &tenant, "other", "user-3", None, SignedDuration::from_hours(1))
            .await
            .unwrap();
        assert_eq!(tokens.forget(&write, &tenant, "user-3").await.unwrap(), 1);
        assert!(tokens.consume(&write, &tenant, "other", &other.token).await.unwrap().is_none());
        assert!(tokens.consume(&write, &tenant, "verify", &first.token).await.unwrap().is_none());
        // Dọn theo hạn (cột có index): chưa token nào hết hạn thì không xoá gì; qua hạn
        // thì xoá cả token đã dùng (thu hồi) lẫn token chưa dùng.
        assert_eq!(
            tokens.purge(&write, Timestamp::now() + SignedDuration::from_mins(1)).await.unwrap(),
            0
        );
        assert_eq!(
            tokens.purge(&write, Timestamp::now() + SignedDuration::from_hours(2)).await.unwrap(),
            3
        );
        write.commit().await.unwrap();
    })
    .await
    .unwrap();
}

/// Nhiều request cùng dùng một token: đúng một bên thắng.
#[tokio::test]
async fn dung_dong_thoi_mot_ben_thang() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let tokens = Arc::new(OneTimeTokens::new("demo"));
        let write_tx = tenant.db().begin_write().await.unwrap();
        let issued = tokens
            .issue(&write_tx, &tenant, "confirm", "s", None, SignedDuration::from_hours(1))
            .await
            .unwrap();
        write_tx.commit().await.unwrap();
        let tasks: Vec<_> = (0..12)
            .map(|_| {
                let (tokens, token, tenant) =
                    (tokens.clone(), issued.token.clone(), tenant.clone());
                tokio::spawn(async move {
                    let write_tx = tenant.db().begin_write().await?;
                    let consumed = tokens.consume(&write_tx, &tenant, "confirm", &token).await?;
                    write_tx.commit().await?;
                    Ok::<_, autoxide_kernel::error::Error>(consumed)
                })
            })
            .collect();
        let mut winners = 0;
        for task in tasks {
            if task.await.unwrap().unwrap().is_some() {
                winners += 1;
            }
        }
        assert_eq!(winners, 1);
    })
    .await
    .unwrap();
}

/// Token của khách này dùng ở khách khác: như token lạ (không tiêu, không lộ).
#[tokio::test]
async fn token_cua_khach_khac_nhu_token_la() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let ours = TenantContext::default_on(database.clone());
        let theirs = TenantContext::new(
            TenantId::from_uuid(uuid::Uuid::now_v7()),
            "other",
            "Other",
            TenantStatus::Active,
            MAIN_PLACEMENT,
            database.clone(),
        );
        let tokens = OneTimeTokens::new("demo");
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let issued = tokens
            .issue(&write, &ours, "confirm", "s", None, SignedDuration::from_hours(1))
            .await
            .unwrap();
        assert!(tokens.consume(&write, &theirs, "confirm", &issued.token).await.unwrap().is_none());
        assert_eq!(tokens.revoke(&write, &theirs, "confirm", "s").await.unwrap(), 0);
        assert!(tokens.consume(&write, &ours, "confirm", &issued.token).await.unwrap().is_some());
        write.commit().await.unwrap();
    })
    .await
    .unwrap();
}

/// Dọn theo lô: hơn một lô token hết hạn vẫn xoá hết, token còn hạn ở lại.
#[tokio::test]
async fn don_theo_lo() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let tokens = OneTimeTokens::new("demo");
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        for i in 0..1100 {
            let subject = format!("old-{i}");
            tokens
                .issue(&write, &tenant, "confirm", &subject, None, SignedDuration::from_hours(-2))
                .await
                .unwrap();
        }
        let kept = tokens
            .issue(&write, &tenant, "confirm", "new", None, SignedDuration::from_hours(1))
            .await
            .unwrap();
        let before = Timestamp::now() - SignedDuration::from_hours(1);
        assert_eq!(tokens.purge(&write, before).await.unwrap(), 1100);
        assert_eq!(tokens.purge(&write, before).await.unwrap(), 0);
        assert!(tokens.peek(&write, &tenant, "confirm", &kept.token).await.unwrap().is_some());
        write.commit().await.unwrap();
        // Handle của một khách không dọn được mọi khách: chốt chặn khách từ chối câu không lọc theo khách (bảng đăng ký là
        // bảng cấp khách như khi module khởi động).
        autoxide_testkit::register_tenant_tables(&["demo_tokens"]);
        let one = tenant.db().begin_write().await.unwrap();
        let refused = tokens.purge(&one, before).await.unwrap_err();
        assert!(format!("{refused:?}").contains("tenant guard"), "{refused:?}");
    })
    .await
    .unwrap();
}
