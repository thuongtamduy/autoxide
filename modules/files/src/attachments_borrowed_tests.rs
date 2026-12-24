//! Test của file MƯỢN: gắn file đang công khai mà không có quyền xem (cả hai database). Bản ghi dùng được ảnh, nhưng không
//! thêm quyền nào trên file của người khác: đọc bản riêng tư, đóng, mở, giữ mãi.

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use super::tests::first_page;
use crate::api::{Attachments as _, RecordKey, Shown, Stopped, Which};
use crate::takedown::tests::{Fixture, article, owned_by, stopped, uploader};

/// Người viết bài: không có quyền gì ở `files`.
fn writer() -> Principal {
    Principal::new(Uuid::now_v7(), [])
}

fn product(id: &str) -> RecordKey {
    RecordKey::new("shop.product", id).unwrap()
}

async fn borrow(fx: &Fixture, record: &RecordKey, file: Uuid) -> Result<(), Error> {
    fx.files.attach(&fx.tenant, &writer(), record, file).await.map(drop)
}

/// Bản ghi đọc được file (liệt kê và mở phải nói cùng một điều).
async fn reads(fx: &Fixture, tenant: &TenantContext, record: &RecordKey, file: Uuid) -> bool {
    let listed = fx.attachments().list(tenant, record, &first_page()).await.unwrap();
    let listed = listed.data.iter().any(|one| one.id == file);
    let opened = fx.attachments().open(tenant, record, file).await;
    assert_eq!(opened.is_ok(), listed);
    listed
}

async fn delete_account(fx: &Fixture, user: Uuid) {
    let name = autoxide_kernel::privacy::USER_DELETED.to_owned();
    let event = Delivered::new(fx.tenant.clone(), "auth", name, json!({"before": {"id": user}}));
    fx.files.handle(&event).await.unwrap();
    fx.files.handle(&event).await.unwrap();
}

#[tokio::test]
async fn chi_gan_duoc_file_dang_cong_khai() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let mine = article("1");
        let private = fx.upload("private", &[]).await;
        let hidden = fx.public("hidden", &[&article("9")]).await;
        fx.hide(&article("9"), Which::All).await;
        let binned = fx.public("binned", &[]).await;
        fx.files.delete(&fx.tenant, &fx.ada, binned).await.unwrap();
        for file in [private, hidden, binned, Uuid::now_v7()] {
            // Người có `files.upload`: như không có file. Người không có quyền gì: thiếu quyền, dù file có hay không.
            let error = fx.files.attach(&fx.tenant, &uploader(), &mine, file).await.unwrap_err();
            assert_eq!(error.code(), "files.file_not_found");
            assert_eq!(borrow(&fx, &mine, file).await.unwrap_err().code(), "permission_denied");
        }
        // Có link chia sẻ chưa phải là công khai: chỉ người có link mới mở được.
        fx.share(private).await.unwrap();
        assert!(borrow(&fx, &mine, private).await.is_err());

        let file = fx.public("cover", &[]).await;
        let other = crate::testing::other_tenant(&fx.database);
        assert!(fx.files.attach(&other, &writer(), &mine, file).await.is_err());
        borrow(&fx, &mine, file).await.unwrap();
        assert!(reads(&fx, &fx.tenant, &mine, file).await);
        // Route của `files` không mở thêm: người viết vẫn không xem được file.
        assert!(fx.files.get(&fx.tenant, &uploader(), file).await.is_err());
    })
    .await
    .unwrap();
}

/// Chủ thôi công khai: hết mượn, bản ghi không đọc được bản riêng tư; công khai lại thì gắn lại được; chủ xoá được.
#[tokio::test]
async fn chu_file_rut_lai_duoc() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let mine = article("1");
        let file = fx.public("cover", &[]).await;
        borrow(&fx, &mine, file).await.unwrap();
        fx.files.unpublish(&fx.tenant, &fx.ada, file).await.unwrap();
        assert!(!reads(&fx, &fx.tenant, &mine, file).await);
        assert_eq!(fx.events(&["files.file_detached"]).await.len(), 1);
        fx.files.publish(&fx.tenant, &fx.ada, file).await.unwrap();
        assert!(!reads(&fx, &fx.tenant, &mine, file).await);
        borrow(&fx, &mine, file).await.unwrap();
        assert!(reads(&fx, &fx.tenant, &mine, file).await);
        // Bản ghi khác đang giữ file lại vì lệnh gỡ: không đi vòng qua bản ghi mượn được.
        fx.files.attach(&fx.tenant, &fx.ada, &product("1"), file).await.unwrap();
        let shops = owned_by(&fx.files, "shop");
        let only = Which::Only(&[file]);
        shops.hide(&fx.tenant, Actor::system(), &product("1"), only).await.unwrap();
        assert!(!reads(&fx, &fx.tenant, &mine, file).await);
        assert!(reads(&fx, &fx.tenant, &product("1"), file).await);
        fx.files.delete(&fx.tenant, &fx.ada, file).await.unwrap();
        fx.files.restore(&fx.tenant, &fx.ada, file).await.unwrap();
        assert!(!reads(&fx, &fx.tenant, &mine, file).await);

        // Người xem được file gắn lại: hết mượn, đọc như file gắn thường.
        fx.files.attach(&fx.tenant, &fx.ada, &mine, file).await.unwrap();
        assert!(reads(&fx, &fx.tenant, &mine, file).await);
        borrow(&fx, &mine, file).await.unwrap_err();
        assert!(reads(&fx, &fx.tenant, &mine, file).await);
    })
    .await
    .unwrap();
}

/// Ẩn, gỡ, xoá bài mượn ảnh không đóng ảnh của người khác; lệnh nêu đích danh thì đóng.
#[tokio::test]
async fn ban_ghi_muon_khong_dong_file_cua_nguoi_khac() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let mine = article("1");
        let file = fx.public("cover", &[]).await;
        let left = Stopped { still_public: vec![file], ..Stopped::default() };
        borrow(&fx, &mine, file).await.unwrap();
        assert_eq!(fx.hide(&mine, Which::All).await, left);
        assert!(fx.open(file).await);
        assert_eq!(fx.show(&mine, Which::All).await, Shown::default());
        fx.files.detach(&fx.tenant, &writer(), &mine, file).await.unwrap();
        assert!(fx.open(file).await);
        for hidden_first in [false, true] {
            borrow(&fx, &mine, file).await.unwrap();
            if hidden_first {
                fx.hide(&mine, Which::All).await;
            }
            assert_eq!(fx.withdraw(&mine, Which::All).await, left);
            assert!(fx.open(file).await);
        }
        assert!(fx.events(&["files.file_unpublished"]).await.is_empty());

        // Lệnh gỡ nêu chính tấm ảnh: đóng, mở lại được; bỏ bản ghi đang ẩn nó thì đóng hẳn, chủ công khai lại được.
        borrow(&fx, &mine, file).await.unwrap();
        assert_eq!(fx.hide(&mine, Which::Only(&[file])).await, stopped(&[file]));
        assert!(!fx.open(file).await);
        assert_eq!(fx.show(&mine, Which::All).await.reopened, [file]);
        fx.hide(&mine, Which::Only(&[file])).await;
        fx.withdraw(&mine, Which::All).await;
        assert!(!fx.open(file).await);
        fx.files.publish(&fx.tenant, &fx.ada, file).await.unwrap();
        assert!(fx.open(file).await);
    })
    .await
    .unwrap();
}

/// Nhiều bản ghi cùng dùng: bài đang hiện giữ cho ảnh khỏi bị đóng vì bản ghi khác; bài mượn đang ẩn thì không giữ được gì
/// và cũng không khoá ảnh.
#[tokio::test]
async fn anh_con_ban_ghi_dang_hien_thi_khong_bi_dong() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let shops = owned_by(&fx.files, "shop");
        let actor = Actor::system();
        let mine = article("1");

        // Sản phẩm bị xoá, bài còn hiện: ảnh ở lại. Bài cũng bỏ: ảnh vẫn của người tải lên, không đóng.
        let file = fx.public("a", &[&product("1")]).await;
        borrow(&fx, &mine, file).await.unwrap();
        let result = shops.withdraw(&fx.tenant, actor, &product("1"), Which::All).await.unwrap();
        assert_eq!(result.still_public, [file]);
        assert!(fx.open(file).await);

        // Sản phẩm bị xoá lúc bài đang ẩn: không ai đang hiện ảnh, đóng hẳn.
        let file = fx.public("b", &[&product("2")]).await;
        borrow(&fx, &mine, file).await.unwrap();
        fx.hide(&mine, Which::All).await;
        let result = shops.withdraw(&fx.tenant, actor, &product("2"), Which::All).await.unwrap();
        assert_eq!(result, stopped(&[file]));
        assert_eq!(fx.show(&mine, Which::All).await.reopened, Vec::<Uuid>::new());
        assert!(!fx.open(file).await);

        // Sản phẩm chỉ gỡ ảnh như một lần sửa, bài mượn đang ẩn: ảnh không bị giữ lại vì bài của người khác.
        let file = fx.public("c", &[&product("3")]).await;
        borrow(&fx, &mine, file).await.unwrap();
        fx.hide(&mine, Which::All).await;
        fx.files.detach(&fx.tenant, &fx.ada, &product("3"), file).await.unwrap();
        assert!(fx.open(file).await);

        // Sản phẩm đang bị ẩn: bài mượn hiện lại không mở được ảnh.
        let file = fx.public("d", &[&product("4")]).await;
        borrow(&fx, &mine, file).await.unwrap();
        fx.hide(&mine, Which::All).await;
        let result = shops.hide(&fx.tenant, actor, &product("4"), Which::All).await.unwrap();
        assert_eq!(result, stopped(&[file]));
        assert_eq!(fx.show(&mine, Which::Only(&[file])).await.still_hidden, [file]);
        assert!(!fx.open(file).await);
        let shown = shops.show(&fx.tenant, actor, &product("4"), Which::All).await.unwrap();
        assert_eq!(shown.reopened, [file]);
    })
    .await
    .unwrap();
}

/// Xoá tài khoản người tải lên: ảnh bài đang hiện ở lại; ảnh đã rút lại hay ảnh về chính người đó thì xoá.
#[tokio::test]
async fn xoa_tai_khoan_giu_anh_dang_dung_xoa_anh_rieng() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let mine = article("1");
        let about = RecordKey::new("auth.user", fx.ada.user_id()).unwrap();
        let cover = fx.public("cover", &[]).await;
        let taken_back = fx.public("taken back", &[]).await;
        let portrait = fx.public("portrait", &[&about]).await;
        for file in [cover, taken_back, portrait] {
            borrow(&fx, &mine, file).await.unwrap();
        }
        fx.files.unpublish(&fx.tenant, &fx.ada, taken_back).await.unwrap();
        // Ảnh về Ada mà người khác tải lên: thôi công khai, không vì có bài mượn mà mở tiếp.
        let staff = uploader();
        let taken =
            crate::testing::upload(&fx.files, &fx.tenant, &staff, "by staff", "text/plain", b"x")
                .await
                .id;
        fx.files.attach(&fx.tenant, &staff, &about, taken).await.unwrap();
        fx.files.publish(&fx.tenant, &staff, taken).await.unwrap();
        borrow(&fx, &mine, taken).await.unwrap();

        delete_account(&fx, fx.ada.user_id()).await;
        let boss = Principal::with_all_permissions(Uuid::now_v7());
        let row = fx.row(cover).await;
        assert_eq!(crate::service::owner_of(&row), None);
        assert!(fx.open(cover).await && reads(&fx, &fx.tenant, &mine, cover).await);
        for file in [taken_back, portrait] {
            assert!(fx.files.get(&fx.tenant, &boss, file).await.is_err());
            assert!(!fx.open(file).await);
        }
        assert!(!fx.open(taken).await);
        assert!(fx.files.get(&fx.tenant, &staff, taken).await.is_ok());

        // Không còn chủ: từ đây ảnh là của bài. Giữ được, và bài bị xoá thì ảnh vào thùng rác.
        let kept = fx.blog.keep(&fx.tenant, Actor::system(), &mine, Which::All).await.unwrap();
        assert_eq!(kept.kept, [cover]);
        assert_eq!(fx.hide(&mine, Which::All).await, stopped(&[cover]));
        fx.show(&mine, Which::All).await;
        assert_eq!(fx.withdraw(&mine, Which::All).await, stopped(&[cover]));
        assert!(fx.row(cover).await.deleted_at.is_some());
    })
    .await
    .unwrap();
}

/// Mượn đua với chủ thôi công khai, và với xoá tài khoản: không bao giờ đọc được bản riêng tư, không giữ lại file đã rút.
#[tokio::test]
async fn muon_dua_voi_rut_lai_va_xoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        for round in 0..20 {
            let record = article(&round.to_string());
            let file = fx.public("raced", &[]).await;
            let (_, taken_back) = tokio::join!(
                borrow(&fx, &record, file),
                fx.files.unpublish(&fx.tenant, &fx.ada, file),
            );
            taken_back.unwrap();
            assert!(!reads(&fx, &fx.tenant, &record, file).await, "round {round}");

            let binh = uploader();
            let photo =
                crate::testing::upload(&fx.files, &fx.tenant, &binh, "p", "text/plain", b"p");
            let photo = photo.await.id;
            fx.files.publish(&fx.tenant, &binh, photo).await.unwrap();
            let (borrowed, ()) =
                tokio::join!(borrow(&fx, &record, photo), delete_account(&fx, binh.user_id()),);
            // Mượn kịp thì ảnh ở lại, không còn chủ; không kịp thì ảnh mất, không để lại liên kết trỏ vào chỗ trống.
            assert_eq!(fx.open(photo).await, borrowed.is_ok(), "round {round}");
            assert_eq!(reads(&fx, &fx.tenant, &record, photo).await, borrowed.is_ok());
        }
    })
    .await
    .unwrap();
}
