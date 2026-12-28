//! Lần xoá tài khoản nào tính cho dữ liệu của khách nào (`deleted_accounts.rs`): nhân sự của khách cha, nền tảng; người dùng cuối; người chưa
//! từng có tài khoản; khách mới tách từ khách cũ; sau một lượt tách, gộp; và người xin xoá ở khách không giữ tài khoản của họ. Cả SQLite và Postgres.

use autoxide_kernel::access::Realm;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::accounts::AccountPresence;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{TenantAdmin, TenantChanges};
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

fn uuid(tenant: &TenantContext) -> Uuid {
    tenant.id().as_uuid()
}

/// ID của tài khoản tạo lúc này theo giờ của bài test (`Uuid::now_v7` theo giờ thật).
fn account_made_now() -> Uuid {
    let seconds = u64::try_from(Timestamp::now().as_unix_seconds()).unwrap();
    Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, seconds, 0))
}

/// Tài khoản nhân sự `id` của `tenant` bị xoá lúc này: chỉ dấu của nó.
async fn deleted(tenant: &TenantContext, id: Uuid) {
    let write = tenant.db().begin_write().await.unwrap();
    crate::deleted_accounts::record(&write, tenant, id, Some(true)).await.unwrap();
    write.commit().await.unwrap();
}

/// Các event xoá ghi ở `tenant`: (ai, do ai).
async fn told(tenant: &TenantContext) -> Vec<(String, Option<Uuid>)> {
    let sql = "SELECT subject, actor_user_id FROM auth_events \
               WHERE tenant_id = :tenant AND name = 'auth.user_deleted' ORDER BY id";
    tenant.db().read_latest().sql(sql).all().await.unwrap()
}

/// Một lượt `kind` (`split`, `merge`) đã xong lúc này, đưa dữ liệu của `from` sang `to`, ghi thẳng vào sổ của kernel.
async fn moved(app: &autoxide_testkit::TestApp, kind: &str, from: Uuid, to: Uuid) {
    let now = Timestamp::now();
    let sql = "INSERT INTO kernel_relocations (id, kind, state, source_tenant_id, target_tenant_id, org_id, options, tables, \
               created_at, updated_at, finished_at) \
               VALUES (:id, :kind, 'done', :source, :target, :target, '{}', '[]', :now, :now, :now)";
    let everyone = autoxide_testkit::all_tenants(app.database());
    let write = everyone.begin_write().await.unwrap();
    write
        .sql(sql)
        .bind("id", Uuid::now_v7())
        .bind("kind", kind.to_owned())
        .bind("source", from)
        .bind("target", to)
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
        moved(&chain.app, "split", uuid(parent), uuid(child)).await;
        // Trong biên 24 giờ: hai máy ghi giờ, chưa chắc cái nào trước.
        let near = person(&services, parent, "near@parent.example").await;
        test.clock().advance(Duration::from_hours(25));
        let new = account_made_now();
        for id in [old, near] {
            services.users.delete(parent, Actor::system(), id).await.unwrap();
        }
        deleted(parent, new).await;
        let all = [old, near, new];
        assert_eq!(presence.gone(parent, &all).await.unwrap(), all);
        assert_eq!(presence.gone(child, &all).await.unwrap(), [new]);
    })
    .await
    .unwrap();
}

/// Khách cũ tách ra khách con, rồi gộp vào một khách khác, nay là khách cha: tài khoản sang đó và bị xoá ở đó. Khách cha chưa từng đưa gì sang
/// khách con, nhưng dữ liệu hai bên từng ở chung một chỗ.
#[tokio::test]
async fn khach_cu_da_gop_di_van_la_nguon_chung() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let old = Uuid::now_v7();
        let person = person(&services, parent, "from-old@parent.example").await;
        moved(&chain.app, "split", old, uuid(child)).await;
        moved(&chain.app, "merge", old, uuid(parent)).await;
        test.clock().advance(Duration::from_hours(1));
        services.users.delete(parent, Actor::system(), person).await.unwrap();
        assert_eq!(presence.gone(parent, &[person]).await.unwrap(), [person]);
        assert!(presence.gone(child, &[person]).await.unwrap().is_empty());
        test.clock().advance(Duration::from_hours(25));
        let new = account_made_now();
        deleted(parent, new).await;
        assert_eq!(presence.gone(child, &[person, new]).await.unwrap(), [new]);
    })
    .await
    .unwrap();
}

/// Tài khoản của chính khách này đi sang khách nhà bây giờ bằng một lượt tách: thứ họ để lại ở đây là của người trong nhà, không do vào làm, dù
/// tài khoản tạo sau lượt cuối đưa dữ liệu tới đây.
#[tokio::test]
async fn tai_khoan_roi_khach_nay_sang_khach_nha() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let native = account_made_now();
        for arrived_before in [false, true] {
            if arrived_before {
                moved(&chain.app, "split", Uuid::now_v7(), uuid(child)).await;
            }
            test.clock().advance(Duration::from_hours(48));
            let later = account_made_now();
            test.clock().advance(Duration::from_hours(48));
            moved(&chain.app, "split", uuid(child), uuid(parent)).await;
            test.clock().advance(Duration::from_hours(48));
            let visitor = account_made_now();
            for id in [native, later, visitor] {
                deleted(parent, id).await;
            }
            let all = [native, later, visitor];
            assert_eq!(presence.gone(child, &all).await.unwrap(), [visitor], "{arrived_before}");
        }
    })
    .await
    .unwrap();
}

/// Module này tắt lúc gộp thì không ai gọi `after_merge`: sổ của kernel vẫn nói lần xoá nào có từ trước.
#[tokio::test]
async fn gop_luc_module_tat_thi_lan_xoa_cu_cung_het_tinh() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let parent = &chain.parent;
        let (before, after) = (account_made_now(), account_made_now());
        deleted(parent, before).await;
        test.clock().advance(Duration::from_hours(1));
        moved(&chain.app, "merge", Uuid::now_v7(), uuid(parent)).await;
        test.clock().advance(Duration::from_hours(1));
        deleted(parent, after).await;
        assert_eq!(presence.gone(parent, &[before, after]).await.unwrap(), [after]);
        // Vẫn là người của khách cha ở khách con, nơi chưa nhận gì của ai.
        assert_eq!(presence.gone(&chain.child, &[before, after]).await.unwrap(), [before, after]);
    })
    .await
    .unwrap();
}

/// Khách nhà đang bị ngưng: dấu của nó vẫn đọc được, lượt quét ở khách con không hỏng.
#[tokio::test]
async fn khach_nha_bi_ngung_van_tra_loi() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let left = person(&services, parent, "left@parent.example").await;
        let staying = person(&services, parent, "staying@parent.example").await;
        services.users.delete(parent, Actor::system(), left).await.unwrap();
        let admin = chain.app.api::<TenantAdmin>().unwrap();
        let mut change = TenantChanges::default();
        change.status = Some("suspended".to_owned());
        admin.update(Actor::system(), parent.id().as_uuid(), change, None).await.unwrap();
        assert_eq!(presence.gone(child, &[left, staying]).await.unwrap(), [left]);
        assert!(!presence.belongs(child, left).await.unwrap());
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
        deleted(parent, staff).await;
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
        // Người mua: lần xoá ở khách cha không tính ở đây.
        make_end_user(parent, far).await;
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
        // Mai kia họ trở lại đây rồi mới xoá tài khoản ở khách kia: khách này có xin lần đó đâu.
        services.users.delete(parent, Actor::system(), far).await.unwrap();
        assert!(presence.gone(child, &[far]).await.unwrap().is_empty());
        // Nay không còn tài khoản ở đâu: xin xoá thì thứ ghi muộn cũng được dọn.
        assert!(presence.forget_on_request(child, Actor::user(clerk), far).await.unwrap());
        assert_eq!(presence.gone(child, &[far]).await.unwrap(), [far]);
    })
    .await
    .unwrap();
}

/// Nhân sự đã xoá tài khoản mà còn thứ sót lại, xin xoá thêm lần nữa: dấu vẫn nói đó là tài khoản nhân sự, nên các khách họ từng vào làm vẫn
/// dọn được.
#[tokio::test]
async fn xin_xoa_them_khong_lam_mat_dau_nhan_su() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let staff = person(&services, parent, "staff@parent.example").await;
        services.users.delete(parent, Actor::system(), staff).await.unwrap();
        assert!(presence.forget_on_request(parent, Actor::system(), staff).await.unwrap());
        for tenant in [parent, child] {
            assert_eq!(presence.gone(tenant, &[staff]).await.unwrap(), [staff]);
        }
    })
    .await
    .unwrap();
}
