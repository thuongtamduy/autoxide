//! Test của `chain.rs`.

use super::*;
use crate::recorder::Recorder;
use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::doctor::Status;
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_kernel::unstable::module::Modules;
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
    Recorder::new(keys(database))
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

/// Manifest thật của `audit`: cửa xuyên khách trong test chỉ nhận lý do module khai, như lúc chạy.
pub(crate) fn manifest() -> autoxide_kernel::module::Manifest {
    use autoxide_kernel::module::Module as _;
    crate::module().manifest()
}

/// Khoá của khách mặc định trên `database`, qua handle quét mọi khách (như bước kiểm và bản nâng cấp dùng).
pub(crate) fn tenant_keys(database: &Database) -> DataKeysOn {
    keys(database)
        .in_sweep(&all_tenants(database), autoxide_kernel::unstable::tenancy::DEFAULT_TENANT)
}

/// Bước kiểm chuỗi của doctor trên `database` (sổ một khách), kèm nơi lưu checkpoint `anchor` nếu có.
pub(crate) fn probe_with(
    database: &Database,
    anchor: Option<Arc<crate::anchor::DirectoryAnchor>>,
) -> ChainProbe {
    probe_through(autoxide_testkit::tenant_directory(database, &manifest()), keys(database), anchor)
}

/// Bước kiểm chuỗi qua cửa `tenants` (dựng từ manifest thật), với khoá `keys`.
pub(crate) fn probe_through(
    tenants: autoxide_kernel::unstable::tenancy::TenantDirectory,
    keys: DataKeys,
    anchor: Option<Arc<crate::anchor::DirectoryAnchor>>,
) -> ChainProbe {
    let anchors = crate::anchor::Anchors {
        store: anchor
            .map(|anchor| anchor as Arc<dyn autoxide_kernel::unstable::security::AuditAnchor>),
    };
    ChainProbe { tenants, keys, anchors, late: crate::anchor::LATE }
}

pub(crate) async fn verdict(database: &Database) -> Verdict {
    let tenant = TenantKey::new(autoxide_kernel::unstable::tenancy::DEFAULT_TENANT);
    let known = keys_of(&tenant_keys(database)).await.unwrap();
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
        origin_mac: None,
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
        let finding = probe_with(&database, None).probe().await;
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
        let finding = probe_with(&database, None).probe().await;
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
            let link = Link { origin_mac: None, ..Link::of(&row, row.sequence.unwrap(), &payload) };
            let hash = chain_hash(&previous, &link);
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
            let link = Link {
                origin_mac: None,
                ..Link::of(row, row.sequence.unwrap(), row.payload_hash.as_deref().unwrap())
            };
            let hash = chain_hash(&previous, &link);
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
        let fresh = tenant_keys(&database)
            .rotate(KEY_PURPOSE, autoxide_kernel::unstable::security::KeyKind::Chain, Some(2))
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
        let kind = autoxide_kernel::unstable::security::KeyKind::Chain;
        tenant_keys(&database).rotate(KEY_PURPOSE, kind, Some(2)).await.unwrap();
        record(&database, 2).await;
        assert_eq!(verdict(&database).await, Verdict::Intact(4));
        let all = tenant_keys(&database).all(KEY_PURPOSE, kind).await.unwrap();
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
        write_head(&tx, tenant_key, &old, 4, &forged, head.v2_from, None).await.unwrap();
        tx.commit().await.unwrap();
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken {
                sequence: 4,
                reason: "the entry is signed with an audit chain key after it was retired",
                ..
            }
        ));
        let known = keys_of(&tenant_keys(&database)).await.unwrap();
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
/// mở được nữa — bước kiểm lỗi, không coi chuỗi là nguyên vẹn. Cho khoá đang hoạt động nghỉ bằng tay (không bọc lại) cũng
/// làm khoá không mở được.
#[tokio::test]
async fn sua_tay_trang_thai_nghi_cua_khoa_chuoi_thi_khoa_khong_mo() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 2).await;
        let kind = autoxide_kernel::unstable::security::KeyKind::Chain;
        tenant_keys(&database).rotate(KEY_PURPOSE, kind, Some(2)).await.unwrap();
        record(&database, 1).await;
        let edit = async |statement: &str| {
            let tx = all_tenants(&database).begin_write().await.unwrap();
            tx.sql(statement).execute().await.unwrap();
            tx.commit().await.unwrap();
        };
        edit("UPDATE kernel_data_keys SET retired_sequence = 999 WHERE retired_at IS NOT NULL")
            .await;
        assert!(keys_of(&tenant_keys(&database)).await.is_err());
        edit("UPDATE kernel_data_keys SET retired_sequence = NULL WHERE retired_at IS NOT NULL")
            .await;
        assert!(keys_of(&tenant_keys(&database)).await.is_err());
        edit("UPDATE kernel_data_keys SET retired_sequence = 2 WHERE retired_at IS NOT NULL").await;
        assert_eq!(verdict(&database).await, Verdict::Intact(3));

        // Khoá đang hoạt động bị cho nghỉ bằng tay (không bọc lại theo trạng thái nghỉ): kernel không mở khoá đó nữa,
        // nên không ai ký hay kiểm được bằng nó — sửa trạng thái khoá bị lộ, không thành "khoá nghỉ hợp lệ".
        edit("UPDATE kernel_data_keys SET retired_at = created_at WHERE retired_at IS NULL").await;
        assert!(keys_of(&tenant_keys(&database)).await.is_err());
        // Bước kiểm của doctor báo chuỗi hỏng kèm lý do (khoá bị sửa), không thành lỗi "không mở được khoá".
        assert_eq!(
            crate::chain::keys_to_verify(&tenant_keys(&database)).await.unwrap().unwrap_err(),
            crate::chain::KEY_TAMPERED
        );
        let finding = probe_with(&database, None).probe().await;
        assert_eq!(finding.status, Status::Failed, "{finding:?}");
        assert!(finding.message.contains(crate::chain::KEY_TAMPERED), "{}", finding.message);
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
        )
        .declared_by(&manifest());
        let mut upgrades = crate::migration::upgrades();
        // Lùi theo đúng thứ tự: `u0002` (đưa chữ ký nguồn ra khỏi mã băm) trước `u0001`.
        let (origins, upgrade) = (upgrades.remove(1), upgrades.remove(0));

        set(&database, ids[0], "after", Some(r#"{"name":"forged"}"#)).await;
        let refused = origins.down(&context).await.unwrap_err();
        assert!(refused.to_string().contains("tampered"), "{refused}");
        set(&database, ids[0], "after", Some(r#"{"name":"b0"}"#)).await;
        origins.down(&context).await.unwrap();
        assert_eq!(
            verdict(&database).await,
            Verdict::Intact(3),
            "chuỗi vẫn nguyên sau khi bỏ chữ ký nguồn"
        );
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

/// Chỉ lỗi "khoá không mở được" thành lý do chuỗi hỏng; lỗi khác (database, kho khoá thiếu) vẫn là lỗi của bước kiểm.
#[test]
fn chi_khoa_khong_mo_duoc_moi_thanh_chuoi_hong() {
    use autoxide_kernel::error::Error;
    let unreadable = Error::unavailable(crate::chain::DATA_KEY_UNREADABLE, "x");
    assert_eq!(
        crate::chain::unless_tampered::<()>(Err(unreadable), crate::chain::KEY_TAMPERED).unwrap(),
        Err(crate::chain::KEY_TAMPERED)
    );
    // Mã viết qua biến: chuỗi mã viết thẳng trong lời gọi `Error::…` bị bộ sinh `docs/error-codes.md` đọc như mã thật.
    let code = "db.tenant_key_missing";
    let missing = Error::unavailable(code, "x");
    assert!(crate::chain::unless_tampered::<()>(Err(missing), crate::chain::KEY_TAMPERED).is_err());
    assert!(
        crate::chain::unless_tampered::<()>(Err(Error::internal("db")), crate::chain::KEY_TAMPERED)
            .is_err()
    );
    assert_eq!(crate::chain::unless_tampered(Ok(1), crate::chain::KEY_TAMPERED).unwrap(), Ok(1));
}

/// Giá trị bọc của khoá chuỗi ĐANG hoạt động bị sửa tay, máy chủ chưa giữ khoá đó trong bộ nhớ đệm: job kiểm không ký
/// được kết quả, nhưng vẫn lưu kết quả `broken` (không ký) thay vì lỗi và thử lại tới dead-letter; đọc kết quả báo
/// `broken` kèm lý do.
#[tokio::test]
async fn khoa_chuoi_dang_dung_bi_sua_thi_job_van_luu_ket_qua_hong() {
    use autoxide_kernel::db::Queries as _;

    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 2).await;
        // Thêm byte vào giá trị bọc: vẫn đúng dạng, nhưng không mở được (sai xác thực).
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql(
            "UPDATE kernel_data_keys SET sealed_key = sealed_key || 'AAAA' \
             WHERE kind = 'chain' AND retired_at IS NULL",
        )
        .execute()
        .await
        .unwrap();
        tx.commit().await.unwrap();

        // Bộ khoá mới: bộ nhớ đệm trống, như máy chủ vừa khởi động.
        let service = crate::service::AuditService::new(Default::default()).with_chain(
            crate::service::ChainAccess {
                keys: keys(&database),
                anchors: crate::anchor::Anchors { store: None },
            },
        );
        let tenant = autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
            .default_tenant();
        service.record_check(&tenant).await.unwrap();
        let stored = tenant
            .db()
            .read_latest()
            .find::<crate::entity::Verification>()
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.status.as_deref(), Some("broken"));
        assert_eq!(stored.reason.as_deref(), Some(KEY_TAMPERED));
        assert!(stored.mac.is_none() && stored.key_id.is_none(), "stored unsigned");
        let answer = service.answer(&tenant, stored.clone()).await.unwrap();
        assert_eq!(answer.status, "broken");
        assert_eq!(answer.reason.as_deref(), Some(KEY_TAMPERED));

        // Khoá khôi phục từ bản sao lưu: kết quả không ký đã lưu vẫn báo hỏng, lý do trung tính (chờ một lần kiểm mới).
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql(
            "UPDATE kernel_data_keys SET sealed_key = substr(sealed_key, 1, length(sealed_key) - 4) \
             WHERE kind = 'chain' AND retired_at IS NULL",
        )
        .execute()
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(keys_of(&tenant_keys(&database)).await.is_ok());
        let answer = service.answer(&tenant, stored).await.unwrap();
        assert_eq!(answer.status, "broken");
        assert_eq!(answer.reason.as_deref(), Some(UNSIGNED_RESULT));
    })
    .await
    .unwrap();
}

/// Cách bọc lạ trên dòng khoá chuỗi (chỉ sửa tay mới ra): khoá không mở, bước kiểm báo khoá bị sửa.
#[tokio::test]
async fn cach_boc_la_cua_khoa_chuoi_thi_bao_khoa_bi_sua() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 1).await;
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql("UPDATE kernel_data_keys SET wrapped_with = 'bogus' WHERE kind = 'chain'")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let found = crate::chain::keys_to_verify(&tenant_keys(&database)).await.unwrap();
        assert_eq!(found.unwrap_err(), KEY_TAMPERED);
    })
    .await
    .unwrap();
}
