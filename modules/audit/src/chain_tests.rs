//! Test của `chain.rs`.

use super::*;
use crate::recorder::Recorder;
use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::doctor::Status;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::security::DataKeys;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::all_tenants;
use serde_json::json;
use std::sync::Arc;

/// Database đã migrate đủ (kernel + `audit`, kể cả data upgrade ký đầu chuỗi).
pub(crate) async fn database(test: &TestDatabase) -> Database {
    let (database, migrator) = connect(test).await;
    migrator.up(&database).await.unwrap();
    database
}

/// Database chưa migrate và bộ migrate của kernel + `audit` (khoá gốc sinh và lưu trong database).
async fn connect(test: &TestDatabase) -> (Database, Migrator) {
    let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let mut modules = Modules::new(vec![Box::new(crate::module())]).unwrap();
    let configured = modules.configure(&mut reader);
    let (config, _) = reader.finish(config.and_then(|config| configured.map(|_| config))).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    (database, modules.migrator().unwrap())
}

/// Cây khoá của chương trình trên `database` (khoá gốc lưu trong database, như migration dùng).
pub(crate) fn keys(database: &Database) -> DataKeys {
    DataKeys::new(SecretKey::new(database.clone(), None), None)
}

/// Bộ ghi audit trên `database`.
pub(crate) fn recorder(database: &Database) -> Recorder {
    Recorder { keys: keys(database) }
}

fn event(database: &Database, name: &str, subject: &str, payload: serde_json::Value) -> Delivered {
    Delivered::new(
        autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
            .default_tenant(),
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
    let recorder = recorder(database);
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

/// Xoá mọi dòng và đầu chuỗi của khách `tenant` — như người có quyền ghi database xoá trọn audit của một khách.
pub(crate) async fn erase_chain(tenant: &autoxide_kernel::tenancy::TenantContext) {
    let tx = all_tenants(tenant.database()).begin_write().await.unwrap();
    for table in ["audit_entry", "audit_chain"] {
        tx.sql(&format!("DELETE FROM {table} WHERE tenant_id = :tenant_id"))
            .bind("tenant_id", TenantKey::new(tenant.id()))
            .execute()
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
}

/// Xoá mọi dòng của khách `tenant` và lùi đầu chuỗi về 0 (giữ chữ ký cũ) — đầu chuỗi bị dời.
pub(crate) async fn empty_chain(tenant: &autoxide_kernel::tenancy::TenantContext) {
    let tx = all_tenants(tenant.database()).begin_write().await.unwrap();
    tx.sql("DELETE FROM audit_entry WHERE tenant_id = :tenant_id")
        .bind("tenant_id", TenantKey::new(tenant.id()))
        .execute()
        .await
        .unwrap();
    tx.sql("UPDATE audit_chain SET sequence = 0 WHERE tenant_id = :tenant_id")
        .bind("tenant_id", TenantKey::new(tenant.id()))
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Bước kiểm chuỗi của doctor trên mọi database của `databases` (dùng cả ở test HTTP).
pub(crate) fn probe(databases: autoxide_kernel::unstable::tenancy::DatabaseRegistry) -> ChainProbe {
    probe_with(databases, None)
}

/// Như [`probe`], kèm nơi lưu checkpoint `anchor`.
pub(crate) fn probe_with(
    databases: autoxide_kernel::unstable::tenancy::DatabaseRegistry,
    anchor: Option<Arc<crate::anchor::DirectoryAnchor>>,
) -> ChainProbe {
    let database = databases.default_tenant().database().clone();
    let control = autoxide_testkit::control_plane(&database, "audit");
    let anchors = crate::anchor::Anchors {
        connector: autoxide_kernel::module::Later::ready(None),
        directory: anchor,
    };
    ChainProbe { databases, control, keys: keys(&database), anchors, late: crate::anchor::LATE }
}

async fn verdict(database: &Database) -> Verdict {
    let tenant = TenantKey::new(autoxide_kernel::unstable::tenancy::DEFAULT_TENANT);
    let known = keys_of(&keys(database).on(database), tenant).await.unwrap();
    verify(&all_tenants(database).read(), tenant, &known).await.unwrap()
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
        let recorder = recorder(&database);
        let again = event(&database, "notes.note_created", "notes.note:1", json!({"after": {}}));
        recorder.handle(&again).await.unwrap();
        recorder.handle(&again).await.unwrap();
        assert_eq!(verdict(&database).await, Verdict::Intact(4));
        let finding =
            probe(autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone()))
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
        let finding =
            probe(autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone()))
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
        let recorder = recorder(&database);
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
        let recorder = Arc::new(recorder(&database));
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
        let (database, migrator) = connect(test).await;
        // Schema `audit` trước khi có chuỗi (ba migration đầu); kernel đủ.
        migrator
            .up_where(&database, &|module, name| {
                module != "audit" || (name.starts_with('m') && name < "m0004")
            })
            .await
            .unwrap();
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
        migrator.up(&database).await.unwrap();
        assert_eq!(verdict(&database).await, Verdict::Intact(7));
        record(&database, 2).await;
        assert_eq!(verdict(&database).await, Verdict::Intact(9));
    })
    .await
    .unwrap();
}

/// Chuỗi `v1` migration `m0004_add_hash_chain` điền cho dữ liệu cũ giống hệt chuỗi tính lại từ chính giá trị đã ghi
/// (không đọc lại qua database): hơn một lô (500 dòng), đủ mọi trường của mắt xích (người làm, API key, loại người
/// làm, đối tượng, trước / sau / chi tiết, có và không), đầu chuỗi ghi đúng số và mã cuối.
#[tokio::test]
async fn migration_dien_chuoi_giong_het_cach_bam_v1() {
    TestDatabase::run(async |test| {
        let (database, migrator) = connect(test).await;
        migrator
            .up_where(&database, &|module, name| {
                module != "audit" || (name.starts_with('m') && name < "m0004")
            })
            .await
            .unwrap();
        // Chuỗi mong đợi tính theo thứ tự id; dòng chèn theo thứ tự xáo trộn (503 nguyên tố, 211 nguyên tố cùng nhau
        // với nó: `n * 211 % 503` đi qua mọi chỉ số một lần), để migration phải duyệt theo id chứ không theo thứ tự ghi.
        let ids: Vec<Uuid> = (0..503).map(|_| Uuid::now_v7()).collect();
        let mut expected: Vec<(Uuid, String, String)> = Vec::new();
        let mut rows = Vec::new();
        let mut previous = String::new();
        for index in 0..503i64 {
            let id = ids[usize::try_from(index).unwrap()];
            let some = |every: i64, value: String| (index % every != 0).then_some(value);
            let user = (index % 3 == 0).then(Uuid::now_v7);
            let key = (index % 5 == 0).then(Uuid::now_v7);
            let kind = some(4, "user".to_owned());
            let subject = some(6, format!("notes.note:{index}"));
            let before = some(2, format!(r#"{{"title":"b{index}"}}"#));
            let after = some(7, format!(r#"{{"title":"a{index}"}}"#));
            let details = some(3, format!(r#"{{"n":{index}}}"#));
            let occurred_at = Timestamp::from_unix_micros(1_700_000_000_000_000 + index * 1_234).unwrap();
            let recorded_at = Timestamp::from_unix_micros(1_700_000_000_500_000 + index * 4_321).unwrap();
            let action = format!("notes.action_{}", index % 9);
            let payload = payload_hash(before.as_deref(), after.as_deref(), details.as_deref());
            let hash = chain_hash(
                &previous,
                &Link {
                    sequence: index + 1,
                    id,
                    module: "notes",
                    action: &action,
                    actor_user_id: user,
                    actor_api_key_id: key,
                    actor_kind: kind.as_deref(),
                    subject: subject.as_deref(),
                    occurred_at,
                    recorded_at,
                    payload_hash: &payload,
                },
            );
            expected.push((id, payload, hash.clone()));
            previous = hash;
            rows.push((id, action, user, key, kind, subject, before, after, details, occurred_at, recorded_at));
        }
        let tx = all_tenants(&database).begin_write().await.unwrap();
        for n in 0..rows.len() {
            let (id, action, user, key, kind, subject, before, after, details, occurred_at, recorded_at) =
                rows[n * 211 % rows.len()].clone();
            tx.sql(
                "INSERT INTO audit_entry (id, module, action, actor_user_id, actor_api_key_id, actor_kind, subject, \
                 before, after, details, occurred_at, recorded_at) VALUES (:id, 'notes', :action, :user, :key, \
                 :kind, :subject, :before, :after, :details, :occurred_at, :recorded_at)",
            )
            .bind("id", id)
            .bind("action", action)
            .bind("user", user)
            .bind("key", key)
            .bind("kind", kind)
            .bind("subject", subject)
            .bind("before", before)
            .bind("after", after)
            .bind("details", details)
            .bind("occurred_at", occurred_at)
            .bind("recorded_at", recorded_at)
            .execute()
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        migrator
            .up_where(&database, &|module, name| {
                module != "audit" || (name.starts_with('m') && name < "m0005")
            })
            .await
            .unwrap();
        let tx = all_tenants(&database).begin_write().await.unwrap();
        let stored: Vec<(Uuid, i64, String, String)> = tx
            .sql("SELECT id, sequence, payload_hash, chain_hash FROM audit_entry ORDER BY sequence")
            .all()
            .await
            .unwrap();
        let head: Vec<(String, i64, String)> =
            tx.sql("SELECT name, sequence, hash FROM audit_chain").all().await.unwrap();
        tx.rollback().await.unwrap();
        let stored: Vec<(Uuid, String, String)> = stored
            .into_iter()
            .enumerate()
            .map(|(at, (id, sequence, payload, hash))| {
                assert_eq!(sequence, i64::try_from(at).unwrap() + 1);
                (id, payload, hash)
            })
            .collect();
        assert_eq!(stored, expected);
        assert_eq!(head, [(HEAD.to_owned(), 503, previous)]);
        migrator.up(&database).await.unwrap();
        assert_eq!(verdict(&database).await, Verdict::Intact(503));
    })
    .await
    .unwrap();
}

/// Bỏ id khoá của dòng `id`.
async fn clear_key(database: &Database, id: Uuid) {
    let tx = all_tenants(database).begin_write().await.unwrap();
    tx.sql("UPDATE audit_entry SET chain_key_id = NULL WHERE id = :id")
        .bind("id", id)
        .execute()
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Sửa thẳng đầu chuỗi của khách mặc định — như người có quyền ghi database.
async fn set_head(database: &Database, assignments: &str) {
    let tx = all_tenants(database).begin_write().await.unwrap();
    tx.sql(&format!("UPDATE audit_chain SET {assignments}")).execute().await.unwrap();
    tx.commit().await.unwrap();
}

/// Kẻ có quyền ghi database tính lại chuỗi sau khi sửa: theo `v1` (không cần khoá) thì đầu chuỗi mất chữ ký; theo
/// `v2` với khoá tự chế thì khoá lạ. Cả hai đều bị báo.
#[tokio::test]
async fn chuoi_co_khoa_khong_tinh_lai_duoc() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let ids = record(&database, 3).await;
        let rows = all_tenants(&database)
            .read()
            .find::<AuditEntry>()
            .order_asc(AuditEntry::SEQUENCE)
            .all()
            .await
            .unwrap();
        assert!(rows.iter().all(|row| row.chain_key_id.is_some()), "dòng mới ký bằng khoá");

        // Hạ cả chuỗi về `v1` sau khi sửa dòng 2.
        set(&database, ids[1], "after", Some(r#"{"name":"forged"}"#)).await;
        let mut previous = String::new();
        for row in &rows {
            let mut row = row.clone();
            if row.id == ids[1] {
                row.after = Some(r#"{"name":"forged"}"#.to_owned());
            }
            let payload = payload_hash(row.before.as_deref(), row.after.as_deref(), None);
            let hash = chain_hash(&previous, &Link::of(&row, row.sequence.unwrap(), &payload));
            set(&database, row.id, "payload_hash", Some(&payload)).await;
            set(&database, row.id, "chain_hash", Some(&hash)).await;
            clear_key(&database, row.id).await;
            previous = hash;
        }
        set_head(
            &database,
            &format!("hash = '{previous}', v2_from = NULL, key_id = NULL, mac = NULL"),
        )
        .await;
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken { sequence: 4, reason: "the head of the chain is not signed", .. }
        ));
        // Giữ đầu chuỗi đã ký cũ: dòng trong đoạn `v2` không có khoá.
        set_head(&database, "v2_from = 1").await;
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken {
                sequence: 1,
                reason: "the entry is not signed with a known audit chain key",
                ..
            }
        ));
    })
    .await
    .unwrap();
}

/// Hạ chuỗi về `v1` (tính lại, xoá chữ ký đầu chuỗi) rồi chờ event kế tiếp: bộ ghi không ký lại đầu chuỗi chưa ký —
/// nó từ chối ghi, chuỗi vẫn bị báo.
#[tokio::test]
async fn bo_ghi_khong_ky_lai_dau_chuoi_bi_ha_ve_v1() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 2).await;
        let rows = all_tenants(&database)
            .read()
            .find::<AuditEntry>()
            .order_asc(AuditEntry::SEQUENCE)
            .all()
            .await
            .unwrap();
        let mut previous = String::new();
        for row in &rows {
            let hash = chain_hash(
                &previous,
                &Link::of(row, row.sequence.unwrap(), row.payload_hash.as_deref().unwrap()),
            );
            set(&database, row.id, "chain_hash", Some(&hash)).await;
            clear_key(&database, row.id).await;
            previous = hash;
        }
        set_head(
            &database,
            &format!("hash = '{previous}', v2_from = NULL, key_id = NULL, mac = NULL"),
        )
        .await;
        let next = event(&database, "auth.user_updated", "auth.user:9", json!({}));
        assert!(
            recorder(&database).handle(&next).await.is_err(),
            "không nối vào đầu chuỗi chưa ký"
        );
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken { reason: "the head of the chain is not signed", .. }
        ));
        // Đầu chuỗi giả mang `v2_from` nhưng chữ ký cũ: cũng từ chối.
        set_head(&database, "v2_from = 3").await;
        assert!(recorder(&database).handle(&next).await.is_err());
    })
    .await
    .unwrap();
}

/// Xoá dòng cuối rồi lùi đầu chuỗi về dòng trước: chữ ký đầu chuỗi không khớp.
#[tokio::test]
async fn xoa_duoi_va_lui_dau_chuoi_bi_bao() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let ids = record(&database, 3).await;
        let second = all_tenants(&database)
            .read()
            .find::<AuditEntry>()
            .filter(AuditEntry::ID.eq(ids[1]))
            .one()
            .await
            .unwrap()
            .unwrap();
        delete(&database, ids[2]).await;
        set_head(
            &database,
            &format!("sequence = 2, hash = '{}'", second.chain_hash.as_deref().unwrap()),
        )
        .await;
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken { sequence: 3, reason: "the head of the chain was changed", .. }
        ));
    })
    .await
    .unwrap();
}

/// Xoay khoá chuỗi giữa chừng: dòng cũ kiểm bằng khoá cũ, dòng mới ký bằng khoá mới. Xoá dòng khoá trong
/// `kernel_data_keys`: không kiểm được nữa — bị báo, không bị coi là nguyên vẹn.
#[tokio::test]
async fn xoay_khoa_chuoi_giu_khoa_cu_de_kiem() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 2).await;
        let tenant = autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
        let fresh = keys(&database)
            .on(&database)
            .rotate(
                tenant,
                KEY_PURPOSE,
                autoxide_kernel::unstable::security::KeyKind::Chain,
                Some(2),
            )
            .await
            .unwrap();
        record(&database, 2).await;
        assert_eq!(verdict(&database).await, Verdict::Intact(4));
        let rows = all_tenants(&database)
            .read()
            .find::<AuditEntry>()
            .order_asc(AuditEntry::SEQUENCE)
            .all()
            .await
            .unwrap();
        assert_ne!(rows[0].chain_key_id, Some(fresh.id()));
        assert_eq!(rows[3].chain_key_id, Some(fresh.id()));

        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql("DELETE FROM kernel_data_keys WHERE retired_at IS NOT NULL")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken {
                sequence: 1,
                reason: "the entry is not signed with a known audit chain key",
                ..
            }
        ));
    })
    .await
    .unwrap();
}

/// Kẻ giữ được khoá chuỗi đã nghỉ (lộ từ bản sao cũ) ký lại đuôi chuỗi bằng nó: dòng và đầu chuỗi ký bằng khoá đã nghỉ
/// ở số thứ tự sau mốc nghỉ bị báo. Trước bản vá, khoá đã nghỉ kiểm được dòng ở mọi số thứ tự — chuỗi giả vẫn "nguyên vẹn".
#[tokio::test]
async fn khoa_chuoi_da_nghi_khong_ky_duoc_sau_moc_nghi() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 2).await;
        let tenant = autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
        let kind = autoxide_kernel::unstable::security::KeyKind::Chain;
        keys(&database).on(&database).rotate(tenant, KEY_PURPOSE, kind, Some(2)).await.unwrap();
        record(&database, 2).await;
        assert_eq!(verdict(&database).await, Verdict::Intact(4));
        let all = keys(&database).on(&database).all(tenant, KEY_PURPOSE, kind).await.unwrap();
        let old = all.iter().find(|key| key.is_retired()).unwrap().clone();
        assert_eq!(old.retired_sequence(), Some(2));

        let rows = all_tenants(&database)
            .read()
            .find::<AuditEntry>()
            .order_asc(AuditEntry::SEQUENCE)
            .all()
            .await
            .unwrap();
        let tenant_key = rows[3].tenant_id;
        let head = all_tenants(&database)
            .read()
            .find::<ChainHead>()
            .filter(ChainHead::NAME.eq(HEAD.to_owned()))
            .one()
            .await
            .unwrap()
            .unwrap();
        let link = Link::of(&rows[3], 4, rows[3].payload_hash.as_deref().unwrap());
        let forged = chain_hash_v2(&old, tenant_key, rows[2].chain_hash.as_deref().unwrap(), &link);
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.update::<AuditEntry>()
            .set(AuditEntry::CHAIN_KEY_ID, Some(old.id()))
            .set(AuditEntry::CHAIN_HASH, Some(forged.clone()))
            .filter(AuditEntry::ID.eq(rows[3].id))
            .exec()
            .await
            .unwrap();
        write_head(&tx, tenant_key, &old, 4, &forged, head.v2_from).await.unwrap();
        tx.commit().await.unwrap();
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken {
                sequence: 4,
                reason: "the entry is signed with an audit chain key after it was retired",
                ..
            }
        ));
        let known = keys_of(&keys(&database).on(&database), tenant_key).await.unwrap();
        let head = all_tenants(&database)
            .read()
            .find::<ChainHead>()
            .filter(ChainHead::NAME.eq(HEAD.to_owned()))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(head_state(&head, tenant_key, &known), HeadState::RetiredKey);
    })
    .await
    .unwrap();
}

/// Kẻ ghi được database dời mốc nghỉ của khoá cũ (để khoá đó ký tiếp): mốc nằm trong AAD của khoá đã bọc nên khoá không
/// mở được nữa — bước kiểm lỗi, không coi chuỗi là nguyên vẹn. Khoá nghỉ kiểu cũ (không mốc, bọc như khoá đang hoạt
/// động) vẫn mở được nhưng không ký được dòng `v2` nào.
#[tokio::test]
async fn sua_moc_nghi_cua_khoa_chuoi_bi_lo() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 2).await;
        let tenant = autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
        let kind = autoxide_kernel::unstable::security::KeyKind::Chain;
        keys(&database).on(&database).rotate(tenant, KEY_PURPOSE, kind, Some(2)).await.unwrap();
        record(&database, 1).await;
        let edit = async |statement: &str| {
            let tx = all_tenants(&database).begin_write().await.unwrap();
            tx.sql(statement).execute().await.unwrap();
            tx.commit().await.unwrap();
        };
        let tenant_key = TenantKey::new(tenant);
        edit("UPDATE kernel_data_keys SET retired_sequence = 999 WHERE retired_at IS NOT NULL")
            .await;
        assert!(keys_of(&keys(&database).on(&database), tenant_key).await.is_err());
        edit("UPDATE kernel_data_keys SET retired_sequence = NULL WHERE retired_at IS NOT NULL")
            .await;
        assert!(keys_of(&keys(&database).on(&database), tenant_key).await.is_err());
        edit("UPDATE kernel_data_keys SET retired_sequence = 2 WHERE retired_at IS NOT NULL").await;
        assert_eq!(verdict(&database).await, Verdict::Intact(3));

        // Khoá đang hoạt động bị cho nghỉ bằng tay (như bản cũ: không bọc lại, không mốc): mở được, nhưng dòng #3 nó ký
        // giờ là "ký sau khi nghỉ".
        edit("UPDATE kernel_data_keys SET retired_at = created_at WHERE retired_at IS NULL").await;
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken {
                sequence: 3,
                reason: "the entry is signed with an audit chain key after it was retired",
                ..
            }
        ));
    })
    .await
    .unwrap();
}

/// Lùi data upgrade: chuỗi nguyên vẹn được băm lại theo `v1` (mọi dòng khớp `v1`, đầu chuỗi hết chữ ký); chuỗi đã
/// bị sửa thì từ chối lùi.
#[tokio::test]
async fn lui_data_upgrade_bam_lai_v1_tu_choi_chuoi_bi_sua() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let ids = record(&database, 3).await;
        let context = autoxide_kernel::migration::UpgradeContext::new(
            database.clone(),
            SecretKey::new(database.clone(), None),
        );
        let upgrade = crate::migration::upgrades().remove(0);

        set(&database, ids[0], "after", Some(r#"{"name":"forged"}"#)).await;
        let refused = upgrade.down(&context).await.unwrap_err();
        assert!(refused.to_string().contains("tampered"), "{refused}");
        set(&database, ids[0], "after", Some(r#"{"name":"b0"}"#)).await;

        upgrade.down(&context).await.unwrap();
        // Lượt lùi bị ngắt trước khi xoá dòng lịch sử: chạy lại lùi vẫn qua (dấu "đã lùi" có chữ ký).
        upgrade.down(&context).await.unwrap();
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken { sequence: 4, reason: "the head of the chain is not signed", .. }
        ));
        // Đã lùi xong mà dòng bị sửa sau đó: `up` không ký lại.
        set(&database, ids[1], "after", Some(r#"{"name":"forged"}"#)).await;
        assert!(upgrade.up(&context).await.unwrap_err().to_string().contains("tampered"));
        set(&database, ids[1], "after", Some(r#"{"name":"b1"}"#)).await;
        // Chạy lại `up`: đầu chuỗi được ký lại, chuỗi nguyên vẹn (cả ba dòng giờ là `v1`).
        upgrade.up(&context).await.unwrap();
        assert_eq!(verdict(&database).await, Verdict::Intact(3));
        record(&database, 1).await;
        assert_eq!(verdict(&database).await, Verdict::Intact(4));

        // Đầu chuỗi mất chữ ký (kẻ xấu hạ chuỗi về `v1` rồi xoá chữ ký): lùi từ chối, ký lại (`up` chạy lại sau khi
        // kẻ xấu xoá dòng lịch sử) cũng từ chối vì khách đã có khoá chuỗi.
        set_head(&database, "v2_from = NULL, key_id = NULL, mac = NULL").await;
        assert!(upgrade.down(&context).await.unwrap_err().to_string().contains("tampered"));
        assert!(upgrade.up(&context).await.unwrap_err().to_string().contains("tampered"));
    })
    .await
    .unwrap();
}
