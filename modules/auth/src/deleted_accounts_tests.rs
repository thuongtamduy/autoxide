//! Lần xoá tài khoản nào tính cho dữ liệu của khách nào (`deleted_accounts.rs`): nhân sự của khách cha, nền tảng; người dùng cuối; người chưa
//! từng có tài khoản; khách mới tách từ khách cũ; sau một lượt gộp; và người xin xoá ở khách không giữ tài khoản của họ. Cả SQLite và Postgres.

use autoxide_kernel::access::Realm;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::accounts::AccountPresence;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use crate::delegation_tests::{chain, person};
use crate::deleted_accounts::DeletedAccountRow;
use crate::user::entity::{UserRow, realm_str};

async fn make_end_user(tenant: &TenantContext, id: Uuid) {
    let write = tenant.db().begin_write().await.unwrap();
    let update =
        write.update::<UserRow>().set(UserRow::REALM, realm_str(Realm::EndUser).to_owned());
    assert_eq!(update.filter(UserRow::ID.eq(id)).exec().await.unwrap(), 1);
    write.commit().await.unwrap();
}

/// Các event xoá ghi ở `tenant`: (ai, do ai).
async fn told(tenant: &TenantContext) -> Vec<(String, Option<Uuid>)> {
    let sql = "SELECT subject, actor_user_id FROM auth_events \
               WHERE tenant_id = :tenant AND name = 'auth.user_deleted' ORDER BY id";
    tenant.db().read_latest().sql(sql).all().await.unwrap()
}

/// Một lượt tách đã xong đưa dữ liệu của `from` sang `to`, ghi thẳng vào sổ của kernel.
async fn split_before(app: &autoxide_testkit::TestApp, from: &TenantContext, to: &TenantContext) {
    let now = Timestamp::now();
    let sql = "INSERT INTO kernel_relocations (id, kind, state, source_tenant_id, target_tenant_id, org_id, options, tables, \
               created_at, updated_at, finished_at) \
               VALUES (:id, 'split', 'done', :source, :target, :target, '{}', '[]', :now, :now, :now)";
    let everyone = autoxide_testkit::all_tenants(app.database());
    let write = everyone.begin_write().await.unwrap();
    write
        .sql(sql)
        .bind("id", Uuid::now_v7())
        .bind("source", from.id().as_uuid())
        .bind("target", to.id().as_uuid())
        .bind("now", now)
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

#[tokio::test]
async fn lan_xoa_tinh_cho_khach_nao() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let platform = chain.app.default_tenant();
        let stranger = chain.app.tenant("stranger").await.unwrap();
        let staff = person(&services, parent, "staff@parent.example").await;
        let buyer = person(&services, parent, "buyer@parent.example").await;
        make_end_user(parent, buyer).await;
        let local = person(&services, child, "local@child.example").await;
        let support = person(&services, &platform, "support@platform.example").await;
        let typed = Uuid::now_v7();
        let all = [staff, buyer, local, support, typed];
        for tenant in [parent, child, &stranger, &platform] {
            assert!(presence.gone(tenant, &all).await.unwrap().is_empty());
        }
        for (tenant, id) in [(parent, staff), (parent, buyer), (child, local), (&platform, support)]
        {
            services.users.delete(tenant, Actor::system(), id).await.unwrap();
        }
        // Khách nhận lệnh xoá: mọi người của nó. Khách con: thêm nhân sự của khách cha, không phải người mua của khách cha. Mọi khách: nhân sự
        // nền tảng. Khách cha không theo khách con. ID gõ vào không bao giờ.
        assert_eq!(presence.gone(parent, &all).await.unwrap(), [staff, buyer, support]);
        assert_eq!(presence.gone(child, &all).await.unwrap(), [staff, local, support]);
        assert_eq!(presence.gone(&stranger, &all).await.unwrap(), [support]);
        assert_eq!(presence.gone(&platform, &all).await.unwrap(), [support]);
        test.freeze_reads(chain.app.database()).await.unwrap();
        assert_eq!(presence.gone(child, &all).await.unwrap(), [staff, local, support]);
    })
    .await
    .unwrap();
}

/// Khách con sinh ra từ một lượt tách của khách cha: hai bên là hai bên kiểm soát. Tài khoản có từ trước lượt đó thì không biết dữ liệu ở khách
/// con là do họ vào làm hay sang cùng lượt tách; tài khoản tạo sau thì chỉ có thể là vào làm.
#[tokio::test]
async fn khach_moi_tach_khong_theo_khach_cu() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let old = person(&services, parent, "old@parent.example").await;
        split_before(&chain.app, parent, child).await;
        // Trong biên 24 giờ: hai máy ghi giờ, chưa chắc cái nào trước.
        let near = person(&services, parent, "near@parent.example").await;
        test.clock().advance(autoxide_kernel::time::Duration::from_hours(25));
        let new = Uuid::new_v7(uuid::Timestamp::from_unix(
            uuid::NoContext,
            u64::try_from(Timestamp::now().as_unix_seconds()).unwrap(),
            0,
        ));
        for id in [old, near] {
            services.users.delete(parent, Actor::system(), id).await.unwrap();
        }
        let write = parent.db().begin_write().await.unwrap();
        crate::deleted_accounts::record(&write, parent, new, true).await.unwrap();
        write.commit().await.unwrap();
        let all = [old, near, new];
        assert_eq!(presence.gone(parent, &all).await.unwrap(), all);
        assert_eq!(presence.gone(child, &all).await.unwrap(), [new]);
    })
    .await
    .unwrap();
}

/// Sau một lượt gộp vào khách này, lần xoá có từ trước không nói gì về dữ liệu vừa sang; vẫn tính cho khách mà nhân sự của nó vào làm. Xoá lần
/// nữa sau đó thì lại tính.
#[tokio::test]
async fn gop_xong_thi_lan_xoa_cu_het_tinh_o_day() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let staff = person(&services, parent, "staff@parent.example").await;
        services.users.delete(parent, Actor::system(), staff).await.unwrap();
        let write = parent.db().begin_write().await.unwrap();
        crate::deleted_accounts::after_merge(&write).await.unwrap();
        write.commit().await.unwrap();
        assert!(presence.gone(parent, &[staff]).await.unwrap().is_empty());
        assert!(presence.forget_gone(parent, &[staff]).await.unwrap().is_empty());
        assert_eq!(presence.gone(child, &[staff]).await.unwrap(), [staff]);
        let write = parent.db().begin_write().await.unwrap();
        crate::deleted_accounts::record(&write, parent, staff, true).await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(presence.gone(parent, &[staff]).await.unwrap(), [staff]);
        let rows = parent.db().read_latest().find::<DeletedAccountRow>().count().await.unwrap();
        assert_eq!(rows, 1);
    })
    .await
    .unwrap();
}

/// Người xin khách không giữ tài khoản của họ xoá dữ liệu: event ghi ở đúng khách đó, mang tên nhân sự làm; tài khoản ở khách khác còn nguyên.
/// Người thuộc về khách thì không đi đường này. Hai nhân sự bấm cùng lúc: cả hai xong.
#[tokio::test]
async fn xoa_theo_yeu_cau_o_khach_khong_giu_tai_khoan() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let far = person(&services, parent, "far@parent.example").await;
        let local = person(&services, child, "local@child.example").await;
        let clerk = Uuid::now_v7();
        assert!(!presence.forget_on_request(child, Actor::user(clerk), local).await.unwrap());
        assert!(told(child).await.is_empty());
        let (one, two) = tokio::join!(
            presence.forget_on_request(child, Actor::user(clerk), far),
            presence.forget_on_request(child, Actor::user(clerk), far),
        );
        assert!(one.unwrap() && two.unwrap());
        let event = (format!("auth.user:{far}"), Some(clerk));
        assert_eq!(told(child).await, [event.clone(), event]);
        assert!(told(parent).await.is_empty());
        // Còn tài khoản: không lượt quét nào dọn thêm, ở khách nào cũng vậy.
        assert!(presence.gone(child, &[far]).await.unwrap().is_empty());
        assert!(services.users.get(parent, far).await.unwrap().is_some());
        // Về sau họ xoá tài khoản ở khách kia: ở đây đã có lần xoá của chính khách này.
        services.users.delete(parent, Actor::system(), far).await.unwrap();
        assert_eq!(presence.gone(child, &[far]).await.unwrap(), [far]);
    })
    .await
    .unwrap();
}
