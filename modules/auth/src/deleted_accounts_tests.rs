//! Lần xoá tài khoản nào tính cho dữ liệu của khách nào (`deleted_accounts.rs`): nhân sự của khách cha, nền tảng; người dùng cuối; người chưa
//! từng có tài khoản; khách mới tách từ khách cũ; sau một lượt tách, gộp; và người xin xoá ở khách không giữ tài khoản của họ. Cả SQLite và Postgres.

use autoxide_kernel::access::Realm;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::accounts::AccountPresence;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{NewTenant, TenantAdmin, TenantChanges};
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

use crate::delegation_tests::{call, chain, person};
use crate::deleted_accounts::{DeletedAccountRow, Deletion, after_merge};
use crate::user::entity::{UserRow, realm_str};

mod searching_tests;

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

/// Tài khoản nhân sự `id` của `tenant`, cái cuối cùng của người đó, bị xoá lúc này: chỉ dấu của nó.
async fn deleted(tenant: &TenantContext, id: Uuid) {
    deleted_one(tenant, id, true).await;
}

/// Như [`deleted`]; `last`: người đó không còn tài khoản ở khách nào khác.
async fn deleted_one(tenant: &TenantContext, id: Uuid, last: bool) {
    let write = tenant.db().begin_write().await.unwrap();
    let deletion = Deletion { staff: true, last_account: last };
    crate::deleted_accounts::record(&write, tenant, id, deletion).await.unwrap();
    write.commit().await.unwrap();
}

/// Tài khoản mất mà không ai xoá nó (bản sao cũ, khách bị xoá hẳn).
async fn drop_account(tenant: &TenantContext, id: Uuid) {
    let write = tenant.db().begin_write().await.unwrap();
    assert_eq!(write.delete::<UserRow>().filter(UserRow::ID.eq(id)).exec().await.unwrap(), 1);
    write.commit().await.unwrap();
}

async fn independent(app: &TestApp, slug: &str) -> TenantContext {
    let new = NewTenant::new(slug, slug);
    app.api::<TenantAdmin>().unwrap().create(Actor::system(), new).await.unwrap();
    app.tenant(slug).await.unwrap()
}

/// Các event xoá ghi ở `tenant`: (ai, do ai).
async fn told(tenant: &TenantContext) -> Vec<(String, Option<Uuid>)> {
    let sql = "SELECT subject, actor_user_id FROM auth_events \
               WHERE tenant_id = :tenant AND name = 'auth.user_deleted' ORDER BY id";
    tenant.db().read_latest().sql(sql).all().await.unwrap()
}

/// Một lượt `kind` (`split`, `merge`) đã xong lúc này, đưa dữ liệu của `from` sang `to`, ghi thẳng vào sổ của kernel.
async fn moved(app: &TestApp, kind: &str, from: Uuid, to: Uuid) {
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

/// Module này tắt lúc gộp thì không ai gọi `after_merge`: sổ của kernel vẫn nói lần xoá, lời xin nào có từ trước.
#[tokio::test]
async fn gop_luc_module_tat_thi_lan_xoa_cu_cung_het_tinh() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let parent = &chain.parent;
        let (before, after) = (account_made_now(), account_made_now());
        let asked = Uuid::now_v7();
        deleted(parent, before).await;
        assert!(presence.forget_on_request(parent, Actor::system(), asked).await.unwrap());
        let all = [before, after, asked];
        assert_eq!(presence.gone(parent, &all).await.unwrap(), [before, asked]);
        assert_eq!(presence.gone(&chain.child, &all).await.unwrap(), [before]);
        test.clock().advance(Duration::from_hours(1));
        moved(&chain.app, "merge", Uuid::now_v7(), uuid(parent)).await;
        test.clock().advance(Duration::from_hours(1));
        deleted(parent, after).await;
        // Ở khách con cũng vậy: ai vào được nó từ khách cha đã đổi cùng lượt gộp.
        for tenant in [parent, &chain.child] {
            assert_eq!(presence.gone(tenant, &all).await.unwrap(), [after]);
        }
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
        after_merge(&chain.app.tenant("stranger").await.unwrap().db().read_latest(), &write)
            .await
            .unwrap();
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

/// Xoá hẳn khách `tenant`.
async fn erase(app: &TestApp, tenant: &TenantContext) {
    let admin = app.api::<TenantAdmin>().unwrap();
    let mut change = TenantChanges::default();
    change.status = Some("suspended".to_owned());
    admin.update(Actor::system(), uuid(tenant), change, None).await.unwrap();
    admin.erase(Actor::system(), tenant.slug(), "The company closed.").await.unwrap();
}

/// Khách cha tách ra một khách con; người có tài khoản ở cả hai bị gỡ tài khoản ở khách cha, rồi vào làm ở khách con của khách con. Khách giữa bị
/// xoá hẳn: tài khoản còn lại của họ mất theo, mà họ chưa từng xin xoá nó. Chính họ xoá nó thì mới là rời đi.
#[tokio::test]
async fn khach_giu_tai_khoan_con_lai_bi_xoa_han_thi_khong_ai_roi_di() {
    for erased in [true, false] {
        TestDatabase::run(async |test| {
            let (chain, services) = chain(test).await;
            let app = &chain.app;
            let presence = app.api::<dyn AccountPresence>().unwrap();
            let (parent, middle) = (&chain.parent, &chain.child);
            moved(app, "split", uuid(parent), uuid(middle)).await;
            test.clock().advance(Duration::from_hours(1));
            let mover = person(&services, middle, "mover@parent.example").await;
            deleted_one(parent, mover, false).await;
            let shop = NewTenant::new("shop", "Shop").parent_id(Some(uuid(middle)));
            app.api::<TenantAdmin>().unwrap().create(Actor::system(), shop).await.unwrap();
            let shop = app.tenant("shop").await.unwrap();
            assert!(presence.gone(&shop, &[mover]).await.unwrap().is_empty());
            if erased {
                erase(app, middle).await;
                for tenant in [parent, &shop] {
                    assert!(presence.gone(tenant, &[mover]).await.unwrap().is_empty());
                }
            } else {
                services.users.delete(middle, Actor::system(), mover).await.unwrap();
                for tenant in [parent, middle, &shop] {
                    assert_eq!(presence.gone(tenant, &[mover]).await.unwrap(), [mover]);
                }
            }
        })
        .await
        .unwrap();
    }
}

/// Dấu ở chính khách này nói một tài khoản bị xoá khi người đó còn tài khoản ở khách cha; khách cha bị xoá hẳn sau đó.
#[tokio::test]
async fn khach_cha_bi_xoa_han_khong_lam_dau_cu_o_day_co_gia_tri() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let staff = person(&services, &chain.parent, "back@parent.example").await;
        deleted_one(&chain.child, staff, false).await;
        assert!(presence.gone(&chain.child, &[staff]).await.unwrap().is_empty());
        erase(&chain.app, &chain.parent).await;
        assert!(presence.gone(&chain.child, &[staff]).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// Khách cũ nhận gộp thêm khách khác SAU khi đã tách khách này đi: khách này không nhận gì, nên lần xoá ở đây vẫn tính. Gộp TRƯỚC khi tách thì khác.
#[tokio::test]
async fn khach_cu_gop_them_sau_khi_tach_khong_dung_toi_khach_moi() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (old, new) = (&chain.parent, &chain.child);
        // Dấu chép theo lượt tách, có từ trước khi khách cũ nhận gộp: khách này có cả phần đã gộp, nên dấu hết tính.
        let copied = account_made_now();
        deleted(new, copied).await;
        for (kind, from, to) in
            [("merge", Uuid::now_v7(), uuid(old)), ("split", uuid(old), uuid(new))]
        {
            test.clock().advance(Duration::from_hours(1));
            moved(&chain.app, kind, from, to).await;
        }
        test.clock().advance(Duration::from_hours(1));
        let left = account_made_now();
        deleted(new, left).await;
        test.clock().advance(Duration::from_hours(1));
        moved(&chain.app, "merge", Uuid::now_v7(), uuid(old)).await;
        assert_eq!(presence.gone(new, &[copied, left]).await.unwrap(), [left]);
    })
    .await
    .unwrap();
}

/// Nhân sự của khách gốc vào sandbox của nó: xoá tài khoản ở khách gốc thì tính ở sandbox.
#[tokio::test]
async fn nhan_su_khach_goc_da_xoa_thi_tinh_o_sandbox() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let sandbox = chain.app.tenant("stranger").await.unwrap();
        let staff = person(&services, &chain.parent, "staff@parent.example").await;
        services.users.delete(&chain.parent, Actor::system(), staff).await.unwrap();
        assert!(presence.gone(&sandbox, &[staff]).await.unwrap().is_empty());
        let sandbox = sandbox.with_sandbox_of(chain.parent.id(), None);
        assert_eq!(presence.gone(&sandbox, &[staff]).await.unwrap(), [staff]);
    })
    .await
    .unwrap();
}

/// ID gõ tay hay nhập từ file, không mang giờ tạo: không suy ra họ vào làm sau lượt tách.
#[tokio::test]
async fn id_khong_mang_gio_tao_thi_khong_suy_doan() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        moved(&chain.app, "split", uuid(&chain.parent), uuid(&chain.child)).await;
        test.clock().advance(Duration::from_hours(48));
        let ids = [Uuid::from_u128(7), Uuid::from_bytes([0x89; 16]), Uuid::max(), Uuid::nil()];
        for id in ids {
            deleted(&chain.parent, id).await;
        }
        assert!(presence.gone(&chain.child, &ids).await.unwrap().is_empty());
        assert_eq!(presence.gone(&chain.parent, &ids).await.unwrap(), ids);
    })
    .await
    .unwrap();
}

/// Biên 24 giờ giữa giờ của lượt tách và giờ trong ID tài khoản.
#[tokio::test]
async fn tai_khoan_tao_ngay_sau_luot_tach_thi_chua_chac() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        moved(&chain.app, "split", uuid(&chain.parent), uuid(&chain.child)).await;
        test.clock().advance(Duration::from_hours(23));
        let near = account_made_now();
        test.clock().advance(Duration::from_hours(2));
        let clear = account_made_now();
        for id in [near, clear] {
            deleted(&chain.parent, id).await;
        }
        assert_eq!(presence.gone(&chain.child, &[near, clear]).await.unwrap(), [clear]);
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá cùng lúc với hai lời xin xoá: xong cả ba, một dấu, vẫn là dấu của lần bỏ tài khoản cuối cùng.
#[tokio::test]
async fn xoa_tai_khoan_va_xin_xoa_cung_luc() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let child = &chain.child;
        for round in 0..6 {
            let id = person(&services, child, &format!("p{round}@child.example")).await;
            let (one, two, three) = tokio::join!(
                services.users.delete(child, Actor::system(), id),
                presence.forget_on_request(child, Actor::system(), id),
                presence.forget_on_request(child, Actor::system(), id),
            );
            one.unwrap();
            two.unwrap();
            three.unwrap();
            assert_eq!(presence.gone(child, &[id]).await.unwrap(), [id]);
        }
    })
    .await
    .unwrap();
}

/// Lượt tách / gộp của khách khác đang dở: lượt quét chờ, lời xin xoá thì không. Lượt mới lập kế hoạch chưa chép gì nên không ai phải chờ.
#[tokio::test]
async fn luot_dang_do_cua_khach_khac() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let staff = person(&services, parent, "staff@parent.example").await;
        services.users.delete(parent, Actor::system(), staff).await.unwrap();
        moved(&chain.app, "merge", Uuid::now_v7(), Uuid::now_v7()).await;
        let state = async |state: &str| {
            let write =
                autoxide_testkit::all_tenants(chain.app.database()).begin_write().await.unwrap();
            let sql = "UPDATE kernel_relocations SET state = :state";
            write.sql(sql).bind("state", state.to_owned()).execute().await.unwrap();
            write.commit().await.unwrap();
        };
        for unfinished in ["frozen", "copied", "verified", "switched", "cleaned"] {
            state(unfinished).await;
            let refused = presence.forget_gone(child, &[staff]).await.unwrap_err();
            assert_eq!(refused.code(), "kernel.tenants_moving", "{unfinished}");
        }
        let asked = Uuid::now_v7();
        assert!(presence.forget_on_request(child, Actor::system(), asked).await.unwrap());
        for still in ["planned", "done"] {
            state(still).await;
            assert_eq!(presence.gone(child, &[staff, asked]).await.unwrap(), [staff], "{still}");
        }
    })
    .await
    .unwrap();
}

/// Hai khách cùng có dấu của một người thì sau lượt gộp dòng ở lại nói đủ điều cả hai nói.
#[tokio::test]
async fn gop_hai_dau_cua_mot_nguoi() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let (receiving, merged) = (&chain.parent, &chain.child);
        let ids = [Uuid::now_v7(), Uuid::now_v7()];
        for id in ids {
            let write = receiving.db().begin_write().await.unwrap();
            crate::deleted_accounts::record_request(&write, receiving, id).await.unwrap();
            let buyer = Deletion { staff: false, last_account: false };
            crate::deleted_accounts::record(&write, receiving, id, buyer).await.unwrap();
            write.commit().await.unwrap();
        }
        test.clock().advance(Duration::from_hours(1));
        deleted(merged, ids[0]).await;
        let later = Timestamp::now();
        let write = receiving.db().begin_write().await.unwrap();
        after_merge(&merged.db().read_latest(), &write).await.unwrap();
        write.commit().await.unwrap();
        let rows = receiving.db().read_latest().find::<DeletedAccountRow>().all().await.unwrap();
        for row in rows {
            let both = row.user_id == ids[0];
            assert_eq!((row.applies_here, row.staff, row.last_account), (false, both, both));
            assert_eq!(row.account_deleted_at.unwrap() + Duration::from_mins(1) > later, both);
            assert_eq!(row.erasure_requested_at, None);
        }
    })
    .await
    .unwrap();
}

/// Đặt trạng thái cho lượt tách / gộp `kind` đã ghi bằng [`moved`].
async fn state(app: &TestApp, kind: &str, state: &str) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    let sql = "UPDATE kernel_relocations SET state = :state WHERE kind = :kind";
    let update = write.sql(sql).bind("state", state.to_owned()).bind("kind", kind.to_owned());
    update.execute().await.unwrap();
    write.commit().await.unwrap();
}

async fn last_confirmed(tenant: &TenantContext, id: Uuid) -> bool {
    let read = tenant.db().read_latest();
    let row = read.find::<DeletedAccountRow>().filter(DeletedAccountRow::USER_ID.eq(id));
    row.one().await.unwrap().unwrap().last_account
}

/// Sau lượt tách, một người có tài khoản ở cả khách cha lẫn khách con. Bỏ cái ở khách con rồi họ vẫn vào đó làm bằng cái kia; nghỉ việc ở khách cha thì
/// khách con không dọn: không ai xin nó xoá thứ họ làm sau đó. Bỏ theo thứ tự ngược lại thì lần cuối là ở khách con, và cả hai dọn.
#[tokio::test]
async fn bo_ban_tai_khoan_thua_roi_van_vao_lam() {
    for child_first in [true, false] {
        TestDatabase::run(async |test| {
            let (chain, services) = chain(test).await;
            let presence = chain.app.api::<dyn AccountPresence>().unwrap();
            let (parent, child) = (&chain.parent, &chain.child);
            let other = person(&services, child, "staff@child.example").await;
            moved(&chain.app, "split", uuid(parent), uuid(child)).await;
            test.clock().advance(Duration::from_hours(1));
            let (first, second) = if child_first { (child, parent) } else { (parent, child) };
            deleted_one(first, other, false).await;
            test.clock().advance(Duration::from_hours(24 * 30));
            deleted_one(second, other, true).await;
            drop_account(child, other).await;
            assert_eq!(presence.gone(parent, &[other]).await.unwrap(), [other]);
            let here = presence.gone(child, &[other]).await.unwrap();
            assert_eq!(here.is_empty(), child_first, "{here:?}");
        })
        .await
        .unwrap();
    }
}

/// Một khách không liên quan đang dời lúc tài khoản bị xoá: chưa hỏi được các khách, nên không ai xác nhận đó là tài khoản cuối cùng. Về sau không thấy
/// tài khoản nào khác cũng không nói được họ đã bỏ nó, nên giữ tới khi họ xin.
#[tokio::test]
async fn chua_hoi_duoc_luc_xoa_thi_giu() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let staff = person(&services, parent, "staff@parent.example").await;
        let relative = chain.app.tenant("stranger").await.unwrap();
        moved(&chain.app, "split", uuid(parent), uuid(&relative)).await;
        moved(&chain.app, "merge", Uuid::now_v7(), Uuid::now_v7()).await;
        state(&chain.app, "merge", "copied").await;
        test.clock().advance(Duration::from_hours(1));
        services.users.delete(parent, Actor::system(), staff).await.unwrap();
        assert!(!last_confirmed(parent, staff).await);
        state(&chain.app, "merge", "done").await;
        test.clock().advance(Duration::from_hours(12));
        for tenant in [parent, child] {
            assert!(presence.gone(tenant, &[staff]).await.unwrap().is_empty());
        }
        assert!(presence.forget_on_request(parent, Actor::system(), staff).await.unwrap());
        assert_eq!(presence.gone(parent, &[staff]).await.unwrap(), [staff]);
    })
    .await
    .unwrap();
}

/// Khách họ hàng tạm ngưng vẫn được hỏi, và nó bị xoá hẳn SAU khi lần xoá đã được xác nhận thì không đổi gì. Người bỏ tài khoản ở khách cha khi còn cái ở
/// đó, rồi cái ấy mất vì lượt xoá hẳn khách dở dang (khách mở lại được): họ chưa từng bỏ nó.
#[tokio::test]
async fn khach_ho_hang_bi_xoa_han() {
    TestDatabase::run(async |test| {
        let (chain, services) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let parent = &chain.parent;
        // Qua REST: service của app mở được mọi khách, service dựng riêng cho test chỉ biết khách mặc định.
        let delete = async |id: Uuid| {
            let path = format!("/users/{id}");
            let (status, body) = call(&chain, "DELETE", &path, &chain.admin, None, None).await;
            assert_eq!(status.as_u16(), 204, "{body}");
        };
        let relative = chain.app.tenant("stranger").await.unwrap();
        let kept = person(&services, &relative, "kept@stranger.example").await;
        let sure = person(&services, parent, "sure@parent.example").await;
        moved(&chain.app, "split", uuid(parent), uuid(&relative)).await;
        // Quá khoảng lệch giờ, chưa tới lúc phiên của quản trị hết hạn.
        test.clock().advance(Duration::from_mins(6));
        deleted_one(parent, kept, false).await;
        let admin = chain.app.api::<TenantAdmin>().unwrap();
        let set = async |status: &str| {
            let mut change = TenantChanges::default();
            change.status = Some(status.to_owned());
            admin.update(Actor::system(), uuid(&relative), change, None).await.unwrap();
        };
        set("suspended").await;
        delete(sure).await;
        assert!(last_confirmed(parent, sure).await);
        drop_account(&relative, kept).await;
        for status in ["active", "suspended"] {
            set(status).await;
            assert_eq!(presence.gone(parent, &[sure, kept]).await.unwrap(), [sure], "{status}");
        }
        admin.erase(Actor::system(), "stranger", "The company closed.").await.unwrap();
        assert_eq!(presence.gone(parent, &[sure, kept]).await.unwrap(), [sure]);
    })
    .await
    .unwrap();
}

/// Lần xoá sát một lượt tách, trong khoảng lệch giờ giữa hai máy: chưa biết phần đi theo có thứ họ làm sau đó không, trừ khi đó là tài khoản cuối cùng.
#[tokio::test]
async fn lan_xoa_sat_luot_tach_thi_phai_chac() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let parent = &chain.parent;
        let elsewhere = chain.app.tenant("stranger").await.unwrap();
        moved(&chain.app, "split", uuid(parent), Uuid::now_v7()).await;
        test.clock().advance(Duration::from_mins(4));
        let [near, sure, clear] = [Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7()];
        deleted_one(parent, near, false).await;
        deleted_one(parent, sure, true).await;
        test.clock().advance(Duration::from_mins(2));
        deleted_one(parent, clear, false).await;
        for id in [near, clear] {
            deleted_one(&elsewhere, id, true).await;
        }
        assert_eq!(presence.gone(parent, &[near, sure, clear]).await.unwrap(), [sure, clear]);
    })
    .await
    .unwrap();
}

/// Lời xin xoá gửi tới một khách không thành bằng chứng cho khách khác.
#[tokio::test]
async fn xin_mot_khach_xoa_khong_lan_sang_khach_khac() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let (parent, child) = (&chain.parent, &chain.child);
        let stranger = chain.app.tenant("stranger").await.unwrap();
        let other = independent(&chain.app, "other").await;
        moved(&chain.app, "split", uuid(parent), uuid(&other)).await;
        // Còn tài khoản ở `other` lúc bỏ cái ở khách cha; `other` bị xoá hẳn.
        let person = Uuid::now_v7();
        deleted_one(parent, person, false).await;
        erase(&chain.app, &other).await;
        test.clock().advance(Duration::from_hours(1));
        assert!(presence.forget_on_request(&stranger, Actor::system(), person).await.unwrap());
        assert_eq!(presence.gone(&stranger, &[person]).await.unwrap(), [person]);
        for tenant in [parent, child] {
            assert!(presence.gone(tenant, &[person]).await.unwrap().is_empty());
        }
        // Xin chính khách cha: nó dọn, khách con vẫn không.
        assert!(presence.forget_on_request(parent, Actor::system(), person).await.unwrap());
        assert_eq!(presence.gone(parent, &[person]).await.unwrap(), [person]);
        assert!(presence.gone(child, &[person]).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}

/// Dấu nằm ở một khách đã gộp đi (bản sao còn sót) không nói gì nữa.
#[tokio::test]
async fn dau_o_khach_khong_con_song_khong_tinh() {
    TestDatabase::run(async |test| {
        let (chain, _) = chain(test).await;
        let presence = chain.app.api::<dyn AccountPresence>().unwrap();
        let parent = &chain.parent;
        let (left, erased) =
            (chain.app.tenant("stranger").await.unwrap(), independent(&chain.app, "other").await);
        moved(&chain.app, "split", uuid(parent), uuid(&erased)).await;
        test.clock().advance(Duration::from_hours(1));
        let person = Uuid::now_v7();
        deleted_one(parent, person, false).await;
        erase(&chain.app, &erased).await;
        deleted_one(&left, person, true).await;
        assert_eq!(presence.gone(parent, &[person]).await.unwrap(), [person]);
        let write =
            autoxide_testkit::all_tenants(chain.app.database()).begin_write().await.unwrap();
        let sql = "UPDATE kernel_tenants SET status = 'merged' WHERE id = :id";
        write.sql(sql).bind("id", uuid(&left)).execute().await.unwrap();
        write.commit().await.unwrap();
        assert!(presence.gone(parent, &[person]).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}
