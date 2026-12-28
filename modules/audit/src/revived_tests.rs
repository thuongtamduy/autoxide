//! Tài khoản đã bị xoá ở một khách rồi có lại ở đó (gộp với khách nơi người đó còn tài khoản): bằng chứng xoá chỉ nói về
//! event xảy ra trước lúc xoá. Event cũ tới muộn vẫn ghi như đã bỏ dữ liệu; event mới của tài khoản đang sống giữ đủ
//! `before` / `after`. Chạy trên cả SQLite và Postgres.

use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
use autoxide_kernel::privacy::USER_DELETED;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::security::DataKeys;
use autoxide_kernel::unstable::tenancy::DatabaseRegistry;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
use serde_json::json;
use uuid::Uuid;

use crate::chain::tests::{database, keys, recorder};
use crate::entity::{AuditEntry, ForgottenSubject};

/// Event `name` về tài khoản `user` ở khách `tenant`, xảy ra `ago` trước.
fn about(tenant: &TenantContext, name: &str, user: Uuid, ago: Duration) -> Delivered {
    let payload = if name == USER_DELETED {
        json!({"before": {"id": user}})
    } else {
        json!({"after": {"email": "ada@example.com", "name": "Ada"}})
    };
    Delivered::new(tenant.clone(), "auth", name.to_owned(), payload)
        .actor(Actor::user(user))
        .subject(Some(format!("auth.user:{user}")))
        .occurred_at(Timestamp::now() - ago)
}

/// Dòng `id` trên `database` còn giữ dữ liệu.
async fn keeps_data(database: &Database, id: Uuid) -> bool {
    // tenant-scope: test đọc đúng một dòng theo khoá chính.
    let row = all_tenants(database)
        .read()
        .find::<AuditEntry>()
        .filter(AuditEntry::ID.eq(id))
        .one()
        .await
        .unwrap()
        .unwrap();
    row.after.is_some()
}

#[tokio::test]
async fn bang_chung_xoa_chi_noi_ve_event_truoc_luc_xoa() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let recorder = recorder(&database);
        let tenant = DatabaseRegistry::single(database.clone()).default_tenant();
        // Tài khoản có dòng xoá trong chuỗi, và tài khoản mà dòng xoá đã bị dọn (chỉ còn bằng chứng).
        let (user, pruned) = (Uuid::now_v7(), Uuid::now_v7());
        let hour = Duration::from_hours(1);
        recorder.handle(&about(&tenant, USER_DELETED, user, hour)).await.unwrap();
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.insert(ForgottenSubject {
            tenant_id: TenantKey::new(tenant.id()),
            subject: format!("auth.user:{pruned}"),
            key_id: Uuid::now_v7(),
            mac: "0".repeat(64),
            created_at: Timestamp::now() - hour,
        })
        .exec()
        .await
        .unwrap();
        tx.commit().await.unwrap();
        for account in [user, pruned] {
            let late = about(&tenant, "auth.user_updated", account, hour + hour);
            recorder.handle(&late).await.unwrap();
            assert!(!keeps_data(&database, late.id).await, "an event from before the deletion");
            let new = about(&tenant, "auth.user_updated", account, Duration::ZERO);
            recorder.handle(&new).await.unwrap();
            assert!(keeps_data(&database, new.id).await, "an event of the account alive again");
        }
    })
    .await
    .unwrap();
}

/// Gộp khách nơi tài khoản đã bị xoá vào khách nơi nó còn sống: event về sau của tài khoản đó ở khách nhận giữ đủ dữ
/// liệu; dòng đã bỏ dữ liệu chép sang vẫn không có dữ liệu.
#[tokio::test]
async fn gop_khach_noi_tai_khoan_da_bi_xoa_khong_xoa_dau_tai_khoan_con_song() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
            .setting("AUTOXIDE_RELOCATION_DRAIN_SECONDS", "10")
            .tenant("a")
            .placement("spare")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        app.skip_relocation_wait().unwrap();
        let a = app.tenant("a").await.unwrap();
        let (root, north) = (root_of(a.id()), OrgId::from_uuid(Uuid::now_v7()));
        let write = all_tenants(a.database()).begin_write().await.unwrap();
        let _ = OrgTree::insert_root(&write, a.id()).await;
        OrgTree::insert(&write, a.id(), north, root, 8).await.unwrap();
        write.commit().await.unwrap();
        let split = app.split_tenant("a", north, "a-north", "spare").await.unwrap();
        let recorder = crate::recorder::Recorder::new((*app.api::<DataKeys>().unwrap()).clone());
        let (user, hour) = (Uuid::now_v7(), Duration::from_hours(1));
        let created = about(&split, "auth.user_created", user, hour + hour);
        recorder.handle(&created).await.unwrap();
        recorder.handle(&about(&split, USER_DELETED, user, hour)).await.unwrap();
        app.merge_tenant("a-north", "a", root).await.unwrap();
        let a = app.tenant("a").await.unwrap();
        assert!(!keeps_data(a.database(), created.id).await);
        let new = about(&a, "auth.user_updated", user, Duration::ZERO);
        recorder.handle(&new).await.unwrap();
        assert!(keeps_data(a.database(), new.id).await);
    })
    .await
    .unwrap();
}

/// Tài khoản có lại rồi bị xoá lần nữa, cả hai dòng xoá đã bị dọn: event của lần sống thứ hai tới muộn không ghi lại dữ
/// liệu, dù bằng chứng đã có từ lần xoá đầu.
#[tokio::test]
async fn bang_chung_theo_lan_xoa_sau_cung() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let recorder = recorder(&database);
        let tenant = DatabaseRegistry::single(database.clone()).default_tenant();
        let subject = format!("auth.user:{}", Uuid::now_v7());
        let user: Uuid = subject.rsplit(':').next().unwrap().parse().unwrap();
        let hour = Duration::from_hours(1);
        // Bằng chứng của lần xoá đầu, từ hai giờ trước.
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.insert(ForgottenSubject {
            tenant_id: TenantKey::new(tenant.id()),
            subject: subject.clone(),
            key_id: Uuid::now_v7(),
            mac: "0".repeat(64),
            created_at: Timestamp::now() - hour - hour,
        })
        .exec()
        .await
        .unwrap();
        tx.commit().await.unwrap();
        // Lần xoá thứ hai, rồi dòng của nó bị dọn.
        recorder
            .handle(&about(&tenant, USER_DELETED, user, Duration::from_mins(10)))
            .await
            .unwrap();
        let keys = keys(&database).for_tenant(&tenant);
        assert!(crate::retention::prune(&tenant, &keys, Timestamp::now(), 1000).await.unwrap() > 0);
        let late = about(&tenant, "auth.user_updated", user, hour);
        recorder.handle(&late).await.unwrap();
        assert!(!keeps_data(&database, late.id).await, "an event from before the second deletion");
        // Tài khoản lại có lại sau lần xoá đó: event xảy ra trước lúc dọn mà tới sau vẫn giữ dữ liệu.
        let alive = about(&tenant, "auth.user_updated", user, Duration::from_mins(2));
        recorder.handle(&alive).await.unwrap();
        assert!(keeps_data(&database, alive.id).await, "of the account alive after the deletion");
        // Bằng chứng cũ ký sai được thay bằng chữ ký đúng: chuỗi nhận các dòng đã bỏ dữ liệu.
        let known = crate::chain::keys_of(&keys).await.unwrap();
        let handle = all_tenants(&database).read_latest();
        let verdict = crate::chain::verify(&handle, TenantKey::new(tenant.id()), &known).await;
        assert!(matches!(verdict.unwrap(), crate::chain::Verdict::Intact(_)));
    })
    .await
    .unwrap();
}

/// Event xoá giao lại sau khi tài khoản có lại: chỉ bỏ dữ liệu của event tới lúc xoá.
#[tokio::test]
async fn event_xoa_giao_lai_khong_cham_tai_khoan_co_lai() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let recorder = recorder(&database);
        let tenant = DatabaseRegistry::single(database.clone()).default_tenant();
        let user = Uuid::now_v7();
        let hour = Duration::from_hours(1);
        let old = about(&tenant, "auth.user_updated", user, hour + hour);
        recorder.handle(&old).await.unwrap();
        let deleted = about(&tenant, USER_DELETED, user, hour);
        recorder.handle(&deleted).await.unwrap();
        let new = about(&tenant, "auth.user_updated", user, Duration::ZERO);
        recorder.handle(&new).await.unwrap();
        recorder.handle(&deleted).await.unwrap();
        assert!(!keeps_data(&database, old.id).await, "from before the deletion");
        assert!(keeps_data(&database, new.id).await, "of the account alive again");
    })
    .await
    .unwrap();
}
