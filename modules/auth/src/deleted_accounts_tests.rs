//! Lần xoá tài khoản nào tính cho dữ liệu của khách nào (`deleted_accounts.rs`): nhân sự nền tảng; người dùng cuối; người chưa
//! từng có tài khoản; hai khách từng có dữ liệu ở chung một chỗ (bản 0.9 tách, gộp được khách); và người xin xoá ở khách không giữ tài khoản của họ. Cả SQLite và Postgres.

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

use crate::deleted_accounts::{DeletedAccountRow, Deletion};
use crate::testing::{installation, person};
use crate::user::entity::{UserRow, realm_str};

mod restored_tests;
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

/// Các khách `tenants` có dữ liệu ở chung một chỗ tới lúc này, ghi thẳng vào sổ khách như bản nâng cấp từ 0.9 ghi (bản đó tách và gộp được khách).
async fn shared(app: &TestApp, tenants: &[&TenantContext]) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    for tenant in tenants {
        let sql = "UPDATE kernel_tenants SET data_shared_until = :now WHERE id = :id";
        let update = write.sql(sql).bind("now", Timestamp::now()).bind("id", uuid(tenant));
        assert_eq!(update.execute().await.unwrap(), 1);
    }
    write.commit().await.unwrap();
}

#[tokio::test]
async fn lan_xoa_tinh_cho_khach_nao() {
    TestDatabase::run(async |test| {
        let (site, services) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        let (platform, shop) = (&site.platform, &site.shop);
        let stranger = site.app.tenant("stranger").await.unwrap();
        let staff = person(&services, platform, "staff@platform.example").await;
        let buyer = person(&services, platform, "buyer@platform.example").await;
        make_end_user(platform, buyer).await;
        let local = person(&services, shop, "local@shop.example").await;
        let far = person(&services, &stranger, "far@stranger.example").await;
        let typed = Uuid::now_v7();
        let all = [staff, buyer, local, far, typed];
        for tenant in [platform, shop, &stranger] {
            assert!(presence.gone(tenant, &all).await.unwrap().is_empty());
        }
        for (tenant, id) in [(platform, staff), (platform, buyer), (shop, local), (&stranger, far)] {
            services.users.delete(tenant, Actor::system(), id).await.unwrap();
        }
        // Khách nhận lệnh xoá: mọi người của nó. Khách khác: chỉ thêm nhân sự nền tảng, không phải người mua của nền tảng, không phải
        // người của khách không liên quan. ID gõ vào không bao giờ.
        assert_eq!(presence.gone(platform, &all).await.unwrap(), [staff, buyer]);
        assert_eq!(presence.gone(shop, &all).await.unwrap(), [staff, local]);
        assert_eq!(presence.gone(&stranger, &all).await.unwrap(), [staff, far]);
        test.freeze_reads(site.app.database()).await.unwrap();
        assert_eq!(presence.gone(shop, &all).await.unwrap(), [staff, local]);
    })
    .await
    .unwrap();
}

/// Khách `shop` mà bản 0.9 tách ra từ khách nền tảng: hai bên là hai bên kiểm soát. Tài khoản có từ trước lượt đó thì không biết dữ liệu ở khách
/// con là do họ vào làm hay sang cùng lượt tách; tài khoản tạo sau thì chỉ có thể là vào làm.
#[tokio::test]
async fn khach_tung_tach_khong_theo_khach_cu() {
    TestDatabase::run(async |test| {
        let (site, services) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        let (platform, shop) = (&site.platform, &site.shop);
        let old = person(&services, platform, "old@platform.example").await;
        shared(&site.app, &[platform, shop]).await;
        // Trong biên 24 giờ: hai máy ghi giờ, chưa chắc cái nào trước.
        let near = person(&services, platform, "near@platform.example").await;
        test.clock().advance(Duration::from_hours(25));
        let new = account_made_now();
        for id in [old, near] {
            services.users.delete(platform, Actor::system(), id).await.unwrap();
        }
        deleted(platform, new).await;
        let all = [old, near, new];
        assert_eq!(presence.gone(platform, &all).await.unwrap(), all);
        assert_eq!(presence.gone(shop, &all).await.unwrap(), [new]);
    })
    .await
    .unwrap();
}

/// Hai khách có mặt ở những lượt khác nhau: lượt sau cùng quyết. Chỉ một bên từng chia sẻ dữ liệu (với khách khác) thì hai bên không chung gì.
#[tokio::test]
async fn luot_sau_cung_quyet_va_phai_co_ca_hai_ben() {
    TestDatabase::run(async |test| {
        let (site, _) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        let (platform, shop) = (&site.platform, &site.shop);
        let native = account_made_now();
        shared(&site.app, &[shop]).await;
        test.clock().advance(Duration::from_hours(48));
        let later = account_made_now();
        test.clock().advance(Duration::from_hours(48));
        deleted(platform, native).await;
        assert_eq!(presence.gone(shop, &[native]).await.unwrap(), [native]);
        shared(&site.app, &[platform]).await;
        test.clock().advance(Duration::from_hours(48));
        let visitor = account_made_now();
        for id in [later, visitor] {
            deleted(platform, id).await;
        }
        let all = [native, later, visitor];
        assert_eq!(presence.gone(shop, &all).await.unwrap(), [visitor]);
        assert_eq!(presence.gone(platform, &all).await.unwrap(), all);
    })
    .await
    .unwrap();
}

/// Người xin khách không giữ tài khoản của họ xoá dữ liệu: event ghi ở đúng khách đó, mang tên nhân sự làm; tài khoản ở khách khác còn nguyên.
/// Người thuộc về khách thì không đi đường này. Hai nhân sự bấm cùng lúc: cả hai xong.
#[tokio::test]
async fn xoa_theo_yeu_cau_o_khach_khong_giu_tai_khoan() {
    TestDatabase::run(async |test| {
        let (site, services) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        let (platform, shop) = (&site.platform, &site.shop);
        let far = person(&services, platform, "far@platform.example").await;
        // Người mua: lần xoá ở khách nền tảng không tính ở đây.
        make_end_user(platform, far).await;
        let local = person(&services, shop, "local@shop.example").await;
        let clerk = Uuid::now_v7();
        assert!(!presence.forget_on_request(shop, Actor::user(clerk), local).await.unwrap());
        assert!(told(shop).await.is_empty());
        let (one, two) = tokio::join!(
            presence.forget_on_request(shop, Actor::user(clerk), far),
            presence.forget_on_request(shop, Actor::user(clerk), far),
        );
        assert!(one.unwrap() && two.unwrap());
        let event = (format!("auth.user:{far}"), Some(clerk));
        assert_eq!(told(shop).await, [event.clone(), event]);
        assert!(told(platform).await.is_empty());
        // Còn tài khoản: không lượt quét nào dọn thêm, ở khách nào cũng vậy.
        assert!(presence.gone(shop, &[far]).await.unwrap().is_empty());
        assert!(services.users.get(platform, far).await.unwrap().is_some());
        // Mai kia họ trở lại đây rồi mới xoá tài khoản ở khách kia: khách này có xin lần đó đâu.
        services.users.delete(platform, Actor::system(), far).await.unwrap();
        assert!(presence.gone(shop, &[far]).await.unwrap().is_empty());
        // Nay không còn tài khoản ở đâu: xin xoá thì thứ ghi muộn cũng được dọn.
        assert!(presence.forget_on_request(shop, Actor::user(clerk), far).await.unwrap());
        assert_eq!(presence.gone(shop, &[far]).await.unwrap(), [far]);
    })
    .await
    .unwrap();
}

/// Nhân sự đã xoá tài khoản mà còn thứ sót lại, xin xoá thêm lần nữa: dấu vẫn nói đó là tài khoản nhân sự, nên các khách họ từng vào làm vẫn
/// dọn được.
#[tokio::test]
async fn xin_xoa_them_khong_lam_mat_dau_nhan_su() {
    TestDatabase::run(async |test| {
        let (site, services) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        let (platform, shop) = (&site.platform, &site.shop);
        let staff = person(&services, platform, "staff@platform.example").await;
        services.users.delete(platform, Actor::system(), staff).await.unwrap();
        assert!(presence.forget_on_request(platform, Actor::system(), staff).await.unwrap());
        for tenant in [platform, shop] {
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

/// Bản 0.9 tách hay gộp khách để một người có tài khoản ở hai khách, và gỡ tài khoản của họ ở một bên. Bên kia bị xoá hẳn: tài khoản còn lại của
/// họ mất theo, mà họ chưa từng xin xoá nó. Chính họ xoá nó thì mới là rời đi, và chỉ tính ở bên đó.
#[tokio::test]
async fn khach_giu_tai_khoan_con_lai_bi_xoa_han_thi_khong_ai_roi_di() {
    for erased in [true, false] {
        TestDatabase::run(async |test| {
            let (site, services) = installation(test).await;
            let app = &site.app;
            let presence = app.api::<dyn AccountPresence>().unwrap();
            let shop = &site.shop;
            let other = app.tenant("stranger").await.unwrap();
            shared(app, &[shop, &other]).await;
            test.clock().advance(Duration::from_hours(1));
            let mover = person(&services, &other, "mover@stranger.example").await;
            deleted_one(shop, mover, false).await;
            assert!(presence.gone(shop, &[mover]).await.unwrap().is_empty());
            if erased {
                erase(app, &other).await;
            } else {
                services.users.delete(&other, Actor::system(), mover).await.unwrap();
                assert_eq!(presence.gone(&other, &[mover]).await.unwrap(), [mover]);
            }
            assert!(presence.gone(shop, &[mover]).await.unwrap().is_empty());
        })
        .await
        .unwrap();
    }
}

/// ID gõ tay hay nhập từ file, không mang giờ tạo: không suy ra họ vào làm sau lượt tách.
#[tokio::test]
async fn id_khong_mang_gio_tao_thi_khong_suy_doan() {
    TestDatabase::run(async |test| {
        let (site, _) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        shared(&site.app, &[&site.platform, &site.shop]).await;
        test.clock().advance(Duration::from_hours(48));
        let ids = [Uuid::from_u128(7), Uuid::from_bytes([0x89; 16]), Uuid::max(), Uuid::nil()];
        for id in ids {
            deleted(&site.platform, id).await;
        }
        assert!(presence.gone(&site.shop, &ids).await.unwrap().is_empty());
        assert_eq!(presence.gone(&site.platform, &ids).await.unwrap(), ids);
    })
    .await
    .unwrap();
}

/// Biên 24 giờ giữa giờ của lượt tách và giờ trong ID tài khoản.
#[tokio::test]
async fn tai_khoan_tao_ngay_sau_luot_tach_thi_chua_chac() {
    TestDatabase::run(async |test| {
        let (site, _) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        shared(&site.app, &[&site.platform, &site.shop]).await;
        test.clock().advance(Duration::from_hours(23));
        let near = account_made_now();
        test.clock().advance(Duration::from_hours(2));
        let clear = account_made_now();
        for id in [near, clear] {
            deleted(&site.platform, id).await;
        }
        assert_eq!(presence.gone(&site.shop, &[near, clear]).await.unwrap(), [clear]);
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá cùng lúc với hai lời xin xoá: xong cả ba, một dấu, vẫn là dấu của lần bỏ tài khoản cuối cùng.
#[tokio::test]
async fn xoa_tai_khoan_va_xin_xoa_cung_luc() {
    TestDatabase::run(async |test| {
        let (site, services) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        let shop = &site.shop;
        for round in 0..6 {
            let id = person(&services, shop, &format!("p{round}@shop.example")).await;
            let (one, two, three) = tokio::join!(
                services.users.delete(shop, Actor::system(), id),
                presence.forget_on_request(shop, Actor::system(), id),
                presence.forget_on_request(shop, Actor::system(), id),
            );
            one.unwrap();
            two.unwrap();
            three.unwrap();
            assert_eq!(presence.gone(shop, &[id]).await.unwrap(), [id]);
        }
    })
    .await
    .unwrap();
}

async fn last_confirmed(tenant: &TenantContext, id: Uuid) -> bool {
    let read = tenant.db().read_latest();
    let row = read.find::<DeletedAccountRow>().filter(DeletedAccountRow::USER_ID.eq(id));
    row.one().await.unwrap().unwrap().last_account
}

/// Sau một lượt tách của bản 0.9, một người có tài khoản ở cả khách nền tảng lẫn khách `shop`. Bỏ cái ở khách `shop` rồi họ vẫn vào đó làm bằng cái kia; nghỉ việc ở khách nền tảng thì
/// khách `shop` không dọn: không ai xin nó xoá thứ họ làm sau đó. Bỏ theo
/// thứ tự ngược lại thì lần cuối là ở khách `shop`: khách `shop` dọn. Khách của lần bỏ đầu không bao giờ dọn.
#[tokio::test]
async fn bo_ban_tai_khoan_thua_roi_van_vao_lam() {
    for shop_first in [true, false] {
        TestDatabase::run(async |test| {
            let (site, services) = installation(test).await;
            let presence = site.app.api::<dyn AccountPresence>().unwrap();
            let (platform, shop) = (&site.platform, &site.shop);
            let other = person(&services, shop, "staff@shop.example").await;
            shared(&site.app, &[platform, shop]).await;
            test.clock().advance(Duration::from_hours(1));
            let (first, second) = if shop_first { (shop, platform) } else { (platform, shop) };
            deleted_one(first, other, false).await;
            test.clock().advance(Duration::from_hours(24 * 30));
            deleted_one(second, other, true).await;
            drop_account(shop, other).await;
            assert!(presence.gone(first, &[other]).await.unwrap().is_empty());
            assert_eq!(presence.gone(second, &[other]).await.unwrap(), [other]);
        })
        .await
        .unwrap();
    }
}

/// Database của một khách không mở được lúc tài khoản bị xoá: chưa hỏi được các khách, nên không ai xác nhận đó là tài khoản cuối cùng. Về sau không thấy
/// tài khoản nào khác cũng không nói được họ đã bỏ nó, nên giữ tới khi họ xin.
#[tokio::test]
async fn chua_hoi_duoc_luc_xoa_thi_giu() {
    TestDatabase::run(async |test| {
        let (site, services) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        let (platform, shop) = (&site.platform, &site.shop);
        let staff = person(&services, platform, "staff@platform.example").await;
        let relative = site.app.tenant("stranger").await.unwrap();
        shared(&site.app, &[platform, &relative]).await;
        // `other` trỏ tới một placement không có trong sổ.
        let other = independent(&site.app, "other").await;
        let place = async |id: Uuid| {
            let write =
                autoxide_testkit::all_tenants(site.app.database()).begin_write().await.unwrap();
            let sql = "UPDATE kernel_tenants SET placement_id = :place WHERE id = :id";
            write.sql(sql).bind("place", id).bind("id", uuid(&other)).execute().await.unwrap();
            write.commit().await.unwrap();
        };
        place(Uuid::now_v7()).await;
        test.clock().advance(Duration::from_hours(1));
        services.users.delete(platform, Actor::system(), staff).await.unwrap();
        assert!(!last_confirmed(platform, staff).await);
        place(other.placement().as_uuid()).await;
        test.clock().advance(Duration::from_hours(12));
        for tenant in [platform, shop] {
            assert!(presence.gone(tenant, &[staff]).await.unwrap().is_empty());
        }
        assert!(presence.forget_on_request(platform, Actor::system(), staff).await.unwrap());
        assert_eq!(presence.gone(platform, &[staff]).await.unwrap(), [staff]);
    })
    .await
    .unwrap();
}

/// Khách họ hàng tạm ngưng vẫn được hỏi, và nó bị xoá hẳn SAU khi lần xoá đã được xác nhận thì không đổi gì. Người bỏ tài khoản ở khách nền tảng khi còn cái ở
/// đó, rồi cái ấy mất vì lượt xoá hẳn khách dở dang (khách mở lại được): họ chưa từng bỏ nó.
#[tokio::test]
async fn khach_ho_hang_bi_xoa_han() {
    TestDatabase::run(async |test| {
        let (site, services) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        let platform = &site.platform;
        // Qua REST: service của app mở được mọi khách, service dựng riêng cho test chỉ biết khách mặc định.
        let delete = async |id: Uuid| {
            let path = format!("/api/v1/auth/users/{id}");
            let answer = site.app.delete(&path).token(&site.admin).send().await.unwrap();
            assert_eq!(answer.status_code(), 204, "{}", answer.text());
        };
        let relative = site.app.tenant("stranger").await.unwrap();
        let kept = person(&services, &relative, "kept@stranger.example").await;
        let sure = person(&services, platform, "sure@platform.example").await;
        shared(&site.app, &[platform, &relative]).await;
        // Quá khoảng lệch giờ, chưa tới lúc phiên của quản trị hết hạn.
        test.clock().advance(Duration::from_mins(6));
        deleted_one(platform, kept, false).await;
        let admin = site.app.api::<TenantAdmin>().unwrap();
        let set = async |status: &str| {
            let mut change = TenantChanges::default();
            change.status = Some(status.to_owned());
            admin.update(Actor::system(), uuid(&relative), change, None).await.unwrap();
        };
        set("suspended").await;
        delete(sure).await;
        assert!(last_confirmed(platform, sure).await);
        drop_account(&relative, kept).await;
        for status in ["active", "suspended"] {
            set(status).await;
            assert_eq!(presence.gone(platform, &[sure, kept]).await.unwrap(), [sure], "{status}");
        }
        admin.erase(Actor::system(), "stranger", "The company closed.").await.unwrap();
        assert_eq!(presence.gone(platform, &[sure, kept]).await.unwrap(), [sure]);
    })
    .await
    .unwrap();
}

/// Chỉ lần xoá đã xác nhận là bỏ tài khoản cuối cùng mới tính, ở chính khách đó lẫn khách kia, dù về sau người đó bỏ nốt cái kia: giữa hai lần, họ
/// có thể đã làm tiếp ở đó bằng cái kia.
#[tokio::test]
async fn chi_lan_bo_tai_khoan_cuoi_cung_moi_tinh() {
    TestDatabase::run(async |test| {
        let (site, _) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        let platform = &site.platform;
        let elsewhere = site.app.tenant("stranger").await.unwrap();
        shared(&site.app, &[platform, &elsewhere]).await;
        test.clock().advance(Duration::from_mins(4));
        let (spare, last) = (Uuid::now_v7(), Uuid::now_v7());
        deleted_one(platform, last, true).await;
        test.clock().advance(Duration::from_hours(1));
        deleted_one(platform, spare, false).await;
        test.clock().advance(Duration::from_hours(1));
        deleted_one(&elsewhere, spare, true).await;
        assert_eq!(presence.gone(platform, &[spare, last]).await.unwrap(), [last]);
        assert_eq!(presence.gone(&elsewhere, &[spare]).await.unwrap(), [spare]);
    })
    .await
    .unwrap();
}

/// Lời xin xoá gửi tới một khách không thành bằng chứng cho khách khác.
#[tokio::test]
async fn xin_mot_khach_xoa_khong_lan_sang_khach_khac() {
    TestDatabase::run(async |test| {
        let (site, _) = installation(test).await;
        let presence = site.app.api::<dyn AccountPresence>().unwrap();
        let (platform, shop) = (&site.platform, &site.shop);
        let stranger = site.app.tenant("stranger").await.unwrap();
        let other = independent(&site.app, "other").await;
        shared(&site.app, &[platform, &other]).await;
        // Còn tài khoản ở `other` lúc bỏ cái ở khách nền tảng; `other` bị xoá hẳn.
        let person = Uuid::now_v7();
        deleted_one(platform, person, false).await;
        erase(&site.app, &other).await;
        test.clock().advance(Duration::from_hours(1));
        assert!(presence.forget_on_request(&stranger, Actor::system(), person).await.unwrap());
        assert_eq!(presence.gone(&stranger, &[person]).await.unwrap(), [person]);
        for tenant in [platform, shop] {
            assert!(presence.gone(tenant, &[person]).await.unwrap().is_empty());
        }
        // Xin chính khách nền tảng: nó dọn, khách `shop` vẫn không.
        assert!(presence.forget_on_request(platform, Actor::system(), person).await.unwrap());
        assert_eq!(presence.gone(platform, &[person]).await.unwrap(), [person]);
        assert!(presence.gone(shop, &[person]).await.unwrap().is_empty());
    })
    .await
    .unwrap();
}
