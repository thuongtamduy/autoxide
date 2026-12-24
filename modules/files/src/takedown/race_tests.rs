//! Test chạy đua của `api::RecordFiles` (cả hai database): bỏ, ẩn, mở, gắn, công khai, chia sẻ, thùng rác, xoá vĩnh viễn và
//! xoá tài khoản trên cùng các file không khoá chéo, và dấu `withheld_at` luôn khớp với liên kết.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Actor, EventHandler as _};
use autoxide_testkit::TestDatabase;

use super::tests::*;
use crate::api::{Attachments as _, RecordKey, Which};
use crate::entity::{AttachmentRow, FileRow, HIDDEN_BY_NAME};

/// Mọi file của khách: `withheld_at` đúng luật ở đầu `takedown.rs` theo các liên kết đang có.
async fn check_rule(fx: &Fixture, label: &str) {
    let read = fx.tenant.db().read_latest();
    let files = read.find::<FileRow>().with_deleted().all().await.unwrap();
    let links = read.find::<AttachmentRow>().all().await.unwrap();
    for file in files {
        // Liên kết mượn đang ẩn cùng bản ghi của nó không có tiếng nói (luật 5).
        let own: Vec<_> = links
            .iter()
            .filter(|link| link.file_id == file.id)
            .filter(|link| {
                !(link.borrowed_from(&file)
                    && link.hidden.as_deref() == Some(crate::entity::HIDDEN_WITH_RECORD))
            })
            .collect();
        let hidden = own.iter().filter(|link| link.hidden.is_some()).count();
        let named = own.iter().any(|link| link.hidden.as_deref() == Some(HIDDEN_BY_NAME));
        let withheld = file.withheld_at.is_some();
        if hidden == 0 {
            assert!(!withheld, "{label}: withheld without a hidden record: {own:?}");
        } else if named || hidden == own.len() {
            assert!(withheld, "{label}: hidden but not withheld: {own:?}");
        }
    }
}

/// Hai module cùng giữ một file, bỏ cùng lúc: đóng đúng một lần, không ai tưởng bên kia còn giữ.
#[tokio::test]
async fn hai_module_cung_bo_mot_luc() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let shops = owned_by(&fx.files, "shop");
        for round in 0..20 {
            let mine = article(&round.to_string());
            let theirs = RecordKey::new("shop.product", round).unwrap();
            let first = fx.public("a", &[&mine, &theirs]).await;
            let second = fx.public("b", &[&theirs, &mine]).await;
            let before = fx.events(&["files.file_unpublished"]).await.len();
            let actor = Actor::system();
            let (one, two) = tokio::join!(
                fx.blog.withdraw(&fx.tenant, actor, &mine, Which::All),
                shops.withdraw(&fx.tenant, actor, &theirs, Which::All),
            );
            let (one, two) = (one.unwrap(), two.unwrap());
            let closed = [one.stopped, two.stopped].concat();
            assert_eq!(sorted(&closed), sorted(&[first, second]), "round {round}");
            assert!(!fx.open(first).await && !fx.open(second).await);
            let after = fx.events(&["files.file_unpublished"]).await.len();
            assert_eq!(after - before, 2, "round {round}");
        }
    })
    .await
    .unwrap();
}

/// Gắn, ẩn, bỏ cùng lúc trên cùng các file (và một lệnh công khai lặp lại): không khoá chéo, và trạng thái cuối đúng luật của `withheld_at`.
#[tokio::test]
async fn gan_an_bo_cung_luc_giu_dung_luat() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let shops = owned_by(&fx.files, "shop");
        for round in 0..20 {
            let mine = article(&round.to_string());
            let theirs = RecordKey::new("shop.product", round).unwrap();
            let own = fx.public("own", &[&mine]).await;
            let shared = fx.public("shared", &[&theirs, &mine]).await;
            let actor = Actor::system();
            let (hidden, dropped, attached, published) = tokio::join!(
                fx.blog.hide(&fx.tenant, actor, &mine, Which::All),
                shops.withdraw(&fx.tenant, actor, &theirs, Which::All),
                fx.files.attach(&fx.tenant, &fx.ada, &theirs, own),
                fx.files.publish(&fx.tenant, &fx.ada, shared),
            );
            hidden.unwrap();
            dropped.unwrap();
            attached.unwrap();
            if let Err(error) = published {
                assert_eq!(error.code(), "files.file_withheld", "round {round}");
            }
            // `shared` chỉ còn bản ghi đang ẩn giữ, bất kể thứ tự.
            assert!(!fx.open(shared).await, "round {round}");
            // `own`: gắn trước lúc ẩn thì bản ghi kia giữ nó mở; gắn sau (hay bị bỏ ngay) thì đóng. Dấu trên file phải
            // khớp liên kết.
            let held = fx.attachments().list(&fx.tenant, &theirs, &page()).await.unwrap();
            let holders = held.data.len();
            assert!(!fx.open(own).await || holders == 1, "round {round}");
            check_rule(&fx, &format!("round {round}")).await;
            fx.show(&mine, Which::All).await;
            assert!(fx.open(own).await && fx.open(shared).await, "round {round}");
        }
    })
    .await
    .unwrap();
}

/// Công khai và tạo link chia sẻ (file chưa mở) đua với ẩn: ẩn xong thì không đường nào mở, lệnh tới sau bị từ chối.
#[tokio::test]
async fn cong_khai_va_chia_se_dua_voi_an() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        for round in 0..20 {
            let record = article(&round.to_string());
            let published = fx.upload("published", &[&record]).await;
            let shared = fx.upload("shared", &[&record]).await;
            let (hidden, made_public, link) = tokio::join!(
                fx.blog.hide(&fx.tenant, Actor::system(), &record, Which::All),
                fx.files.publish(&fx.tenant, &fx.ada, published),
                fx.share(shared),
            );
            hidden.unwrap();
            let made_public = match made_public {
                Ok(_) => true,
                Err(error) => {
                    assert_eq!(error.code(), "files.file_withheld", "round {round}");
                    false
                }
            };
            assert!(!fx.open(published).await, "round {round}");
            match link {
                Ok(link) => {
                    let refused = fx.shared(&link).await;
                    assert_eq!(refused.as_deref(), Some("files.share_link_not_found"));
                }
                Err(error) => assert_eq!(error.code(), "files.file_withheld", "round {round}"),
            }
            fx.show(&record, Which::All).await;
            assert_eq!(fx.open(published).await, made_public, "round {round}");
        }
    })
    .await
    .unwrap();
}

/// Hai bản ghi cùng giữ một file, ẩn cả hai cùng lúc: không bên nào tưởng bên kia còn để hiện.
#[tokio::test]
async fn hai_ban_ghi_an_cung_luc() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        for round in 0..20 {
            let (one, two) = (article(&format!("a{round}")), article(&format!("b{round}")));
            let first = fx.public("a", &[&one, &two]).await;
            let second = fx.public("b", &[&two, &one]).await;
            let actor = Actor::system();
            let (a, b) = tokio::join!(
                fx.blog.hide(&fx.tenant, actor, &one, Which::All),
                fx.blog.hide(&fx.tenant, actor, &two, Which::All),
            );
            let closed = [a.unwrap().stopped, b.unwrap().stopped].concat();
            assert_eq!(sorted(&closed), sorted(&[first, second]), "round {round}");
            assert!(!fx.open(first).await && !fx.open(second).await, "round {round}");
            check_rule(&fx, &format!("round {round}")).await;
            let (a, b) = tokio::join!(
                fx.blog.show(&fx.tenant, actor, &one, Which::All),
                fx.blog.show(&fx.tenant, actor, &two, Which::All),
            );
            a.unwrap();
            b.unwrap();
            assert!(fx.open(first).await && fx.open(second).await, "round {round}");
        }
    })
    .await
    .unwrap();
}

/// Ẩn, mở, bỏ đua với thùng rác, khôi phục, xoá vĩnh viễn và xoá tài khoản người tải: không khoá chéo, dấu trên file luôn
/// khớp liên kết, và file chỉ còn bản ghi đang ẩn giữ thì không mở.
#[tokio::test]
async fn an_mo_dua_voi_thung_rac_va_xoa_tai_khoan() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        for round in 0..20 {
            let leaver = uploader();
            let (one, two) = (article(&format!("a{round}")), article(&format!("b{round}")));
            let profile = RecordKey::new("hr.employee", leaver.user_id()).unwrap();
            let mut files = Vec::new();
            for (name, records) in [
                ("a", vec![&one, &two]),
                ("b", vec![&two, &profile]),
                ("c", vec![&profile, &one]),
                ("d", vec![&one]),
            ] {
                let content = b"x";
                let file = crate::testing::upload(
                    &fx.files,
                    &fx.tenant,
                    &leaver,
                    name,
                    "text/plain",
                    content,
                )
                .await;
                fx.files.publish(&fx.tenant, &leaver, file.id).await.unwrap();
                for record in records {
                    fx.files.attach(&fx.tenant, &leaver, record, file.id).await.unwrap();
                }
                files.push(file.id);
            }
            fx.files.delete(&fx.tenant, &leaver, files[3]).await.unwrap();
            let actor = Actor::system();
            let gone = user_deleted(&fx.tenant, leaver.user_id());
            let (hidden, shown, dropped, erased, _, _, _) = tokio::join!(
                fx.blog.hide(&fx.tenant, actor, &one, Which::All),
                fx.blog.show(&fx.tenant, actor, &two, Which::All),
                fx.blog.withdraw(&fx.tenant, actor, &two, Which::Only(&files[1..2])),
                fx.files.handle(&gone),
                // Ba lệnh này có thể tới sau khi file đã mất chủ hay đã xoá: chỉ cần không hỏng trạng thái.
                fx.files.delete(&fx.tenant, &leaver, files[0]),
                fx.files.restore(&fx.tenant, &leaver, files[3]),
                fx.files.purge(&fx.tenant, &leaver, files[3]),
            );
            hidden.unwrap();
            shown.unwrap();
            dropped.unwrap();
            erased.unwrap();
            check_rule(&fx, &format!("round {round}")).await;
            // `c` còn bài `one` (đang ẩn) giữ, `b` không còn ai: không file nào mở.
            assert!(!fx.open(files[2]).await && !fx.open(files[1]).await, "round {round}");
            fx.withdraw(&one, Which::All).await;
            fx.withdraw(&two, Which::All).await;
            for file in files {
                assert!(!fx.open(file).await, "round {round}");
            }
            check_rule(&fx, &format!("round {round}, withdrawn")).await;
        }
    })
    .await
    .unwrap();
}

/// Bản ghi mượn và bản ghi được giao cùng ẩn, hiện, gỡ, trong lúc chủ rút file lại và công khai lại: không khoá chéo, dấu
/// trên file luôn khớp liên kết, và mọi bản ghi hiện lại thì chủ công khai được — không file nào kẹt.
#[tokio::test]
async fn ban_ghi_muon_dua_voi_ban_ghi_duoc_giao() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let shops = owned_by(&fx.files, "shop");
        let writer = autoxide_kernel::access::Principal::new(uuid::Uuid::now_v7(), []);
        for round in 0..20 {
            let mine = article(&round.to_string());
            let theirs = RecordKey::new("shop.product", round).unwrap();
            let file = fx.public("shared", &[&theirs]).await;
            let lent = fx.public("lent", &[]).await;
            for one in [file, lent] {
                fx.files.attach(&fx.tenant, &writer, &mine, one).await.unwrap();
            }
            let actor = Actor::system();
            let named = [lent];
            let (a, b, c, d, e) = tokio::join!(
                fx.blog.hide(&fx.tenant, actor, &mine, Which::All),
                shops.hide(&fx.tenant, actor, &theirs, Which::All),
                fx.blog.hide(&fx.tenant, actor, &mine, Which::Only(&named)),
                fx.files.unpublish(&fx.tenant, &fx.ada, lent),
                fx.files.delete(&fx.tenant, &fx.ada, file),
            );
            a.unwrap();
            b.unwrap();
            c.unwrap();
            d.unwrap();
            e.unwrap();
            check_rule(&fx, &format!("round {round}, hidden")).await;
            fx.files.restore(&fx.tenant, &fx.ada, file).await.unwrap();
            let (a, b) = tokio::join!(
                fx.blog.show(&fx.tenant, actor, &mine, Which::All),
                shops.withdraw(&fx.tenant, actor, &theirs, Which::All),
            );
            a.unwrap();
            b.unwrap();
            check_rule(&fx, &format!("round {round}, shown")).await;
            for one in [file, lent] {
                fx.files.publish(&fx.tenant, &fx.ada, one).await.unwrap();
                assert!(fx.open(one).await, "round {round}");
            }
        }
    })
    .await
    .unwrap();
}
