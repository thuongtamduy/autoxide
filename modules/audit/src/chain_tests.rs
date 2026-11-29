//! Test của `chain.rs`.

use super::*;
use crate::recorder::Recorder;
use autoxide_kernel::config::{Config, ConfigReader, ConfigSource};
use autoxide_kernel::database::Database;
use autoxide_kernel::doctor::Status;
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::migration::{Migrator, ModuleMigrations};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::all_tenants;
use serde_json::json;
use std::sync::Arc;

async fn database(test: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    migrate(&database, crate::migration::all()).await;
    database
}

async fn migrate(
    database: &Database,
    migrations: Vec<Box<dyn autoxide_kernel::migration::prelude::MigrationTrait>>,
) {
    Migrator::new(vec![ModuleMigrations::new("audit", migrations)])
        .unwrap()
        .up(database)
        .await
        .unwrap();
}

fn event(database: &Database, name: &str, subject: &str, payload: serde_json::Value) -> Delivered {
    Delivered::new(
        autoxide_kernel::tenancy::DatabaseRegistry::single(database.clone()).default_tenant(),
        "auth",
        name.to_owned(),
        payload,
    )
    .actor(Actor::user(Uuid::now_v7()))
    .subject(Some(subject.to_owned()))
    .occurred_at(Timestamp::now())
}

/// Ghi `count` event; trả ID theo thứ tự ghi.
async fn record(database: &Database, count: usize) -> Vec<Uuid> {
    let recorder = Recorder;
    let mut ids = Vec::new();
    for index in 0..count {
        let event = event(
            database,
            "auth.user_updated",
            &format!("auth.user:{index}"),
            json!({"before": {"name": "a"}, "after": {"name": format!("b{index}")}}),
        );
        recorder.handle(&event).await.unwrap();
        ids.push(event.id);
    }
    ids
}

/// Sửa thẳng một cột của dòng `id` — như người có quyền ghi database sửa audit log.
async fn set(database: &Database, id: Uuid, column: &'static str, value: Option<&str>) {
    let tx = all_tenants(database).begin_write().await.unwrap();
    tx.sql(&format!("UPDATE audit_entry SET {column} = :value WHERE id = :id"))
        .bind("value", value.map(str::to_owned))
        .bind("id", id)
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Xoá thẳng dòng `id`.
async fn delete(database: &Database, id: Uuid) {
    let tx = all_tenants(database).begin_write().await.unwrap();
    tx.sql("DELETE FROM audit_entry WHERE id = :id").bind("id", id).execute().await.unwrap();
    tx.commit().await.unwrap();
}

/// Đổi `action` của mọi dòng của khách `tenant` — như người có quyền ghi database sửa audit log (dùng cả ở test HTTP).
pub(crate) async fn forge_actions(tenant: &autoxide_kernel::tenancy::TenantContext) {
    let tx = all_tenants(tenant.database()).begin_write().await.unwrap();
    tx.sql("UPDATE audit_entry SET action = 'auth.forged' WHERE tenant_id = :tenant_id")
        .bind("tenant_id", TenantKey::new(tenant.id()))
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Bước kiểm chuỗi của doctor trên mọi database của `databases` (dùng cả ở test HTTP).
pub(crate) fn probe(databases: autoxide_kernel::tenancy::DatabaseRegistry) -> ChainProbe {
    let control = autoxide_testkit::control_plane(databases.default_tenant().database(), "audit");
    ChainProbe { databases, control }
}

async fn verdict(database: &Database) -> Verdict {
    let tenant = TenantKey::new(autoxide_kernel::tenancy::DEFAULT_TENANT);
    verify(&all_tenants(database).read(), tenant).await.unwrap()
}

#[test]
fn bam_doi_khi_doi_bat_ky_phan_nao() {
    let at = Timestamp::now();
    let link = |module| Link {
        sequence: 1,
        id: Uuid::nil(),
        module,
        action: "a",
        actor_user_id: None,
        actor_api_key_id: None,
        actor_kind: None,
        subject: None,
        occurred_at: at,
        recorded_at: at,
        payload_hash: "p",
    };
    assert_ne!(chain_hash("", &link("ab")), chain_hash("", &link("a")));
    assert_ne!(chain_hash("x", &link("a")), chain_hash("", &link("a")));
    // Ranh giới giữa các phần không dời được: ("ab", None) khác ("a", "b").
    assert_ne!(payload_hash(Some("ab"), None, None), payload_hash(Some("a"), Some("b"), None));
    assert_ne!(payload_hash(None, None, None), payload_hash(Some(""), None, None));
}

#[tokio::test]
async fn chuoi_nguyen_ven_ke_ca_khi_giao_lai() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        assert_eq!(verdict(&database).await, Verdict::Intact(0));
        record(&database, 3).await;
        let recorder = Recorder;
        let again = event(&database, "notes.note_created", "notes.note:1", json!({"after": {}}));
        recorder.handle(&again).await.unwrap();
        recorder.handle(&again).await.unwrap();
        assert_eq!(verdict(&database).await, Verdict::Intact(4));
        let finding = ChainProbe {
            databases: autoxide_kernel::tenancy::DatabaseRegistry::single(database.clone()),
            control: autoxide_testkit::control_plane(&database, "audit"),
        }
        .probe()
        .await;
        assert_eq!(finding.status, Status::Ok, "{finding:?}");
    })
    .await
    .unwrap();
}

/// Sửa dữ liệu, sửa cột khác, xoá dòng giữa, xoá dòng cuối, chèn dòng ngoài chuỗi: đều bị báo
/// ở đúng dòng đầu tiên hỏng.
#[tokio::test]
async fn bao_dong_dau_tien_bi_sua() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let ids = record(&database, 5).await;

        set(&database, ids[2], "after", Some(r#"{"name":"forged"}"#)).await;
        let broken = verdict(&database).await;
        assert_eq!(
            broken,
            Verdict::Broken { sequence: 3, id: Some(ids[2]), reason: "its data was changed" }
        );
        let finding = ChainProbe {
            databases: autoxide_kernel::tenancy::DatabaseRegistry::single(database.clone()),
            control: autoxide_testkit::control_plane(&database, "audit"),
        }
        .probe()
        .await;
        assert_eq!(finding.status, Status::Failed);
        assert!(finding.message.contains("entry #3"), "{}", finding.message);
        set(&database, ids[2], "after", Some(r#"{"name":"b2"}"#)).await;
        assert_eq!(verdict(&database).await, Verdict::Intact(5));

        set(&database, ids[1], "action", Some("auth.user_created")).await;
        assert!(matches!(verdict(&database).await, Verdict::Broken { sequence: 2, .. }));
        set(&database, ids[1], "action", Some("auth.user_updated")).await;

        // Bỏ dữ liệu mà không có event xoá tài khoản.
        for column in ["before", "after"] {
            set(&database, ids[0], column, None).await;
        }
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken {
                sequence: 1,
                reason: "its data was removed without an account deletion",
                ..
            }
        ));
        set(&database, ids[0], "before", Some(r#"{"name":"a"}"#)).await;
        set(&database, ids[0], "after", Some(r#"{"name":"b0"}"#)).await;

        delete(&database, ids[4]).await;
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken {
                sequence: 5,
                reason: "entries at the end of the log are missing (deleted)",
                ..
            }
        ));
        delete(&database, ids[1]).await;
        assert!(matches!(verdict(&database).await, Verdict::Broken { sequence: 2, id: None, .. }));
    })
    .await
    .unwrap();
}

/// Xoá tài khoản bỏ dữ liệu cá nhân của các dòng về nó mà chuỗi vẫn nguyên.
#[tokio::test]
async fn xoa_du_lieu_ca_nhan_van_giu_chuoi() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let recorder = Recorder;
        let user = Uuid::now_v7();
        let subject = format!("auth.user:{user}");
        let created = event(
            &database,
            "auth.user_created",
            &subject,
            json!({"after": {"email": "ada@example.com"}}),
        );
        let deleted = event(&database, USER_DELETED, &subject, json!({"before": {"id": user}}));
        recorder.handle(&created).await.unwrap();
        record(&database, 1).await;
        recorder.handle(&deleted).await.unwrap();

        let row = all_tenants(&database)
            .read()
            .find::<AuditEntry>()
            .filter(AuditEntry::ID.eq(created.id))
            .one()
            .await
            .unwrap();
        assert_eq!(row.unwrap().after, None);
        assert_eq!(verdict(&database).await, Verdict::Intact(3));
    })
    .await
    .unwrap();
}

/// Nhiều event ghi cùng lúc: các dòng nối đuôi nhau, chuỗi không hở, không trùng vị trí.
#[tokio::test(flavor = "multi_thread")]
async fn ghi_dong_thoi_van_mot_chuoi() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let recorder = Arc::new(Recorder);
        let mut tasks = tokio::task::JoinSet::new();
        for index in 0..24 {
            let (recorder, database) = (recorder.clone(), database.clone());
            tasks.spawn(async move {
                let event =
                    event(&database, "auth.user_updated", &format!("auth.user:{index}"), json!({}));
                recorder.handle(&event).await.unwrap();
                // Giao lại ngay: không thêm dòng.
                recorder.handle(&event).await.unwrap();
            });
        }
        tasks.join_all().await;
        assert_eq!(verdict(&database).await, Verdict::Intact(24));
    })
    .await
    .unwrap();
}

/// Dòng ghi trước khi có chuỗi được migration điền chuỗi, theo thứ tự xảy ra.
#[tokio::test]
async fn migration_dien_chuoi_cho_du_lieu_cu() {
    TestDatabase::run(async |test| {
        let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);
        let (config, _) = reader.finish(config).unwrap();
        let database = Database::connect(&config.database).await.unwrap();
        let mut migrations = crate::migration::all();
        migrations.truncate(3);
        migrate(&database, migrations).await;
        for index in 0..7 {
            // Dòng theo schema cũ (chưa có chuỗi, chưa có khách): chèn thẳng bằng SQL.
            let tx = all_tenants(&database).begin_write().await.unwrap();
            tx.sql(
                "INSERT INTO audit_entry (id, module, action, subject, after, occurred_at, recorded_at) \
                 VALUES (:id, 'notes', 'notes.note_created', :subject, :after, :occurred_at, :recorded_at)",
            )
            .bind("id", Uuid::now_v7())
            .bind("subject", format!("notes.note:{index}"))
            .bind("after", (index != 3).then(|| r#"{"title":"x"}"#.to_owned()))
            .bind("occurred_at", Timestamp::now())
            .bind("recorded_at", Timestamp::now())
            .execute()
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        migrate(&database, crate::migration::all()).await;
        assert_eq!(verdict(&database).await, Verdict::Intact(7));
        record(&database, 2).await;
        assert_eq!(verdict(&database).await, Verdict::Intact(9));
    })
    .await
    .unwrap();
}
