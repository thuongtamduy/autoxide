//! Test của chứng cứ (cả hai database): file bị xoá thì biến khỏi mọi nơi mà bản giữ còn; chỉ module chủ đọc, bỏ giữ; hạn
//! giữ; không tính là bản ghi đang dùng file; xoá tài khoản; quét virus; nội dung không sót, không mất; chạy đua.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::entitlement::UsageCounter as _;
use autoxide_testkit::TestDatabase;
use serde_json::json;
use uuid::Uuid;

use crate::api::{Attachments as _, Held, RecordKey, Which};
use crate::entity::{EvidenceRow, SCAN_CLEAN, SCAN_FAILED, SCAN_INFECTED, SCAN_PENDING};
use crate::takedown::tests::{Fixture, article, owned_by, sorted, stopped};

fn case(id: &str) -> RecordKey {
    RecordKey::new("blog.case", id).unwrap()
}

async fn hold(
    fx: &Fixture,
    record: &RecordKey,
    which: Which<'_>,
    until: Option<Timestamp>,
) -> Held {
    let case = case("1");
    let held = fx.blog.hold_evidence(&fx.tenant, Actor::system(), record, which, &case, until);
    held.await.unwrap()
}

/// Nội dung chứng cứ của `file` cho hồ sơ `1`; hay mã lỗi.
async fn read(fx: &Fixture, file: Uuid) -> Result<Vec<u8>, String> {
    match fx.blog.open_evidence(&fx.tenant, &case("1"), file).await {
        Ok(opened) => Ok(crate::attachments::tests::read(opened).await),
        Err(error) => Err(error.code().to_owned()),
    }
}

async fn listed(fx: &Fixture) -> Vec<Uuid> {
    let page = PageRequest::first(50, Order::Asc);
    let page = fx.blog.evidence(&fx.tenant, &case("1"), &page).await.unwrap();
    sorted(&page.data.iter().map(|one| one.file.id).collect::<Vec<_>>())
}

async fn rows(fx: &Fixture) -> Vec<EvidenceRow> {
    fx.tenant.db().read_latest().find::<EvidenceRow>().all().await.unwrap()
}

/// Khoá nội dung chứng cứ đang có ở nơi lưu.
async fn stored(fx: &Fixture) -> Vec<String> {
    fx.files.storage().keys_with_prefix("files-evidence/").await.unwrap()
}

async fn release(fx: &Fixture, which: Which<'_>) {
    fx.blog.release_evidence(&fx.tenant, Actor::system(), &case("1"), which).await.unwrap();
}

async fn delete_account(fx: &Fixture, user: Uuid) {
    let name = autoxide_kernel::privacy::USER_DELETED.to_owned();
    let event = Delivered::new(fx.tenant.clone(), "auth", name, json!({"before": {"id": user}}));
    fx.files.handle(&event).await.unwrap();
}

#[tokio::test]
async fn nguoi_dung_xoa_file_ma_chung_cu_con() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let file = fx.public("reported", &[&post]).await;
        let private = fx.upload("private", &[&post]).await;
        let elsewhere = fx.upload("elsewhere", &[&article("2")]).await;
        let held = hold(&fx, &post, Which::Only(&[file, private, elsewhere]), None).await;
        assert_eq!(held.held, sorted(&[file, private]));
        assert_eq!(held.not_held, [elsewhere]);
        // Giữ không đổi gì ở file: vẫn mở, và không tính là bản ghi đang dùng — ẩn, gỡ bài vẫn đóng được.
        assert!(fx.open(file).await && !fx.open(private).await);
        assert_eq!(fx.hide(&post, Which::All).await, stopped(&[file]));
        fx.show(&post, Which::All).await;
        assert_eq!(fx.withdraw(&post, Which::All).await, stopped(&[file]));

        // Người tải lên xoá hẳn như thường: file không còn ở đâu, kể cả thùng rác và nơi lưu.
        fx.files.delete(&fx.tenant, &fx.ada, file).await.unwrap();
        fx.files.purge(&fx.tenant, &fx.ada, file).await.unwrap();
        let page = PageRequest::first(50, Order::Asc);
        let boss = Principal::with_all_permissions(Uuid::now_v7());
        assert!(fx.files.get(&fx.tenant, &boss, file).await.is_err());
        assert!(fx.files.list_trash(&fx.tenant, &boss, &page).await.unwrap().data.is_empty());
        assert!(!fx.open(file).await);
        let content = crate::entity::storage_key(file);
        assert!(fx.files.storage().get(&content).await.unwrap().is_none());
        let error = fx.attachments().open(&fx.tenant, &case("1"), file).await.err().unwrap();
        assert_eq!(error.code(), "files.file_not_found");

        assert_eq!(read(&fx, file).await.unwrap(), b"x");
        assert_eq!(listed(&fx).await, sorted(&[file, private]));
        // Hạn mức: nội dung chứng cứ vẫn tính.
        let counted = crate::service::StorageCounter.count(&fx.tenant).await.unwrap();
        assert_eq!(counted, 4, "private, elsewhere and two copies of one byte");

        // Module khác, khách khác: không đọc được, không bỏ giữ được.
        let shops = owned_by(&fx.files, "shop");
        assert!(shops.open_evidence(&fx.tenant, &case("1"), file).await.is_err());
        let system = Actor::system();
        assert!(shops.release_evidence(&fx.tenant, system, &case("1"), Which::All).await.is_err());
        let bill = RecordKey::new("shop.bill", "1").unwrap();
        for (record, for_case) in [(&bill, &case("1")), (&article("2"), &bill)] {
            let taken =
                fx.blog.hold_evidence(&fx.tenant, system, record, Which::All, for_case, None);
            assert!(taken.await.is_err());
        }
        let other = crate::testing::other_tenant(&fx.database);
        let error = fx.blog.open_evidence(&other, &case("1"), file).await.err().unwrap();
        assert_eq!(error.code(), "files.file_not_found");
        fx.blog.release_evidence(&other, system, &case("1"), Which::All).await.unwrap();

        // Bỏ giữ: xoá cả nội dung; file còn sống thì không sao.
        release(&fx, Which::Only(&[file])).await;
        assert_eq!(read(&fx, file).await.unwrap_err(), "files.file_not_found");
        assert_eq!((listed(&fx).await, stored(&fx).await.len()), (vec![private], 1));
        release(&fx, Which::All).await;
        release(&fx, Which::All).await;
        assert!(stored(&fx).await.is_empty());
        assert!(fx.files.get(&fx.tenant, &fx.ada, private).await.is_ok());
        assert_eq!(fx.events(&["files.evidence_held"]).await.len(), 2);
        assert_eq!(fx.events(&["files.evidence_released"]).await.len(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn giu_toi_mot_ngay_roi_tu_xoa() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let file = fx.upload("dated", &[&post]).await;
        let past = Some(Timestamp::now() - Duration::from_hours(1));
        let system = Actor::system();
        let first = case("1");
        let refused = fx.blog.hold_evidence(&fx.tenant, system, &post, Which::All, &first, past);
        assert_eq!(refused.await.unwrap_err().fields()[0].field, "until");

        let soon = Timestamp::now() + Duration::from_hours(1);
        hold(&fx, &post, Which::All, Some(soon)).await;
        // Giữ lại: cùng một bản, chỉ đổi ngày — kể cả khi file đã mất hẳn.
        fx.files.delete(&fx.tenant, &fx.ada, file).await.unwrap();
        fx.files.purge(&fx.tenant, &fx.ada, file).await.unwrap();
        let later = Timestamp::now() + Duration::from_hours(5);
        let held = hold(&fx, &post, Which::Only(&[file]), Some(later)).await;
        assert_eq!((held.held, rows(&fx).await.len()), (vec![file], 1));
        assert_eq!(stored(&fx).await.len(), 1);

        let sweep = async |now| {
            let tenants = crate::testing::tenants(&fx.database);
            let all = autoxide_testkit::all_tenants(&fx.database);
            fx.files.sweep_evidence(&tenants, &all, now).await.unwrap().done
        };
        assert_eq!(sweep(soon + Duration::from_hours(1)).await, 0);
        assert_eq!(read(&fx, file).await.unwrap(), b"x");
        // Tới ngày: đọc bị từ chối ngay, không đợi job.
        let all = autoxide_testkit::all_tenants(&fx.database);
        let write = all.begin_write().await.unwrap();
        let update = write.sql("UPDATE files_evidence SET held_until = :at");
        update.bind("at", Timestamp::now()).execute().await.unwrap();
        write.commit().await.unwrap();
        assert_eq!(read(&fx, file).await.unwrap_err(), "files.file_not_found");
        assert!(listed(&fx).await.is_empty());
        assert_eq!(sweep(Timestamp::now()).await, 1);
        assert!(rows(&fx).await.is_empty() && stored(&fx).await.is_empty());
        // Không ngày: job không bao giờ xoá.
        let forever = fx.upload("forever", &[&post]).await;
        hold(&fx, &post, Which::Only(&[forever]), None).await;
        assert_eq!(sweep(Timestamp::now() + Duration::from_days(36_500)).await, 0);
    })
    .await
    .unwrap();
}

/// Ảnh chỉ mượn: giữ được khi chủ còn để công khai (kể cả đang bị ẩn vì lệnh), không giữ được bản đã rút lại. File trong
/// thùng rác của bản ghi mình thì vẫn giữ được.
#[tokio::test]
async fn giu_duoc_gi_tu_ban_ghi() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let writer = Principal::new(Uuid::now_v7(), []);
        let lent = fx.public("lent", &[]).await;
        let taken_back = fx.public("taken back", &[]).await;
        for file in [lent, taken_back] {
            fx.files.attach(&fx.tenant, &writer, &post, file).await.unwrap();
        }
        fx.files.unpublish(&fx.tenant, &fx.ada, taken_back).await.unwrap();
        fx.hide(&post, Which::Only(&[lent])).await;
        let binned = fx.upload("binned", &[&post]).await;
        fx.files.delete(&fx.tenant, &fx.ada, binned).await.unwrap();
        let held = hold(&fx, &post, Which::Only(&[lent, taken_back, binned]), None).await;
        assert_eq!(held.held, sorted(&[lent, binned]));
        assert_eq!(held.not_held, [taken_back]);
        assert!(!fx.open(lent).await);
        // Chủ rút lại hay xoá sau đó: bản đã giữ còn nguyên.
        fx.files.delete(&fx.tenant, &fx.ada, lent).await.unwrap();
        assert_eq!(read(&fx, lent).await.unwrap(), b"x");
    })
    .await
    .unwrap();
}

/// Xoá tài khoản người tải lên: chứng cứ ở lại, không mang ID họ. Chứng cứ của bản ghi mang chính ID người đó thì xoá.
#[tokio::test]
async fn xoa_tai_khoan_nguoi_tai_len() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let id = fx.ada.user_id();
        let lent = fx.public("lent", &[]).await;
        let writer = Principal::new(Uuid::now_v7(), []);
        fx.files.attach(&fx.tenant, &writer, &post, lent).await.unwrap();
        hold(&fx, &post, Which::All, None).await;
        fx.files.unpublish(&fx.tenant, &fx.ada, lent).await.unwrap();
        let about = RecordKey::new("blog.author", id).unwrap();
        let portrait = fx.upload("portrait", &[&about]).await;
        let system = Actor::system();
        let kept = fx.blog.hold_evidence(&fx.tenant, system, &about, Which::All, &about, None);
        assert_eq!(kept.await.unwrap().held, [portrait]);

        delete_account(&fx, id).await;
        assert_eq!(read(&fx, lent).await.unwrap(), b"x");
        let left = rows(&fx).await;
        assert_eq!(left.len(), 1);
        assert!(!format!("{left:?}").contains(&id.to_string()));
        assert_eq!(stored(&fx).await, [left[0].storage_key()]);
        let files = fx.files.storage().keys_with_prefix("files/").await.unwrap();
        assert!(files.is_empty(), "{files:?}");
    })
    .await
    .unwrap();
}

/// Virus thấy ở file gốc: bản giữ cũng không mở được, kể cả sau khi file gốc bị xoá.
#[tokio::test]
async fn ban_giu_mang_ket_qua_quet_cua_file_goc() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let file = fx.upload("bad", &[&post]).await;
        hold(&fx, &post, Which::All, None).await;
        let (failed, infected) =
            (Err("files.scan_failed".to_owned()), Err("files.infected".to_owned()));
        // Quét hỏng không nói gì về bản đã sạch; quét lại ra sạch thì mở lại được, kể cả sau lần báo nhiễm hay quét hỏng.
        for (status, answer) in [
            (SCAN_FAILED, Ok(b"x".to_vec())),
            (SCAN_INFECTED, infected),
            (SCAN_CLEAN, Ok(b"x".to_vec())),
            (SCAN_PENDING, Err("files.scan_pending".to_owned())),
            (SCAN_FAILED, failed),
            (SCAN_CLEAN, Ok(b"x".to_vec())),
        ] {
            let transaction = fx.tenant.db().begin_write().await.unwrap();
            super::record_scan(&transaction, file, status).await.unwrap();
            transaction.commit().await.unwrap();
            assert_eq!(read(&fx, file).await, answer);
        }
    })
    .await
    .unwrap();
}

/// Job dọn mồ côi: nội dung còn dòng thì để yên, không còn dòng thì xoá.
#[tokio::test]
async fn job_don_mo_coi_chua_chung_cu() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let file = fx.upload("kept", &[&post]).await;
        hold(&fx, &post, Which::All, None).await;
        fx.files.delete(&fx.tenant, &fx.ada, file).await.unwrap();
        fx.files.purge(&fx.tenant, &fx.ada, file).await.unwrap();
        let orphan = crate::entity::evidence_key(Uuid::now_v7());
        let content = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"o"))]);
        fx.files.storage().put(&orphan, Box::pin(content)).await.unwrap();
        let tenants = crate::testing::tenants(&fx.database);
        let later = Timestamp::now() + Duration::from_hours(25);
        assert_eq!(fx.files.clean_orphans(&tenants, later).await.unwrap(), 1);
        assert_eq!(read(&fx, file).await.unwrap(), b"x");
        assert!(!stored(&fx).await.contains(&orphan));
    })
    .await
    .unwrap();
}

/// Hai lệnh giữ cùng lúc: một bản. Giữ đua với xoá hẳn: module được báo "đã giữ" thì đọc được, không thì không còn gì sót.
#[tokio::test]
async fn giu_dua_voi_giu_va_voi_xoa_han() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        for round in 0..15 {
            let post = article(&round.to_string());
            let file = fx.upload("raced", &[&post]).await;
            let (one, two) = tokio::join!(
                hold(&fx, &post, Which::All, None),
                hold(&fx, &post, Which::All, None),
            );
            assert_eq!((one.held, two.held), (vec![file], vec![file]), "round {round}");
            assert_eq!((rows(&fx).await.len(), stored(&fx).await.len()), (1, 1), "round {round}");
            release(&fx, Which::All).await;

            fx.files.delete(&fx.tenant, &fx.ada, file).await.unwrap();
            let only = [file];
            let (held, purged) = tokio::join!(
                hold(&fx, &post, Which::Only(&only), None),
                fx.files.purge(&fx.tenant, &fx.ada, file),
            );
            purged.unwrap();
            assert_eq!(read(&fx, file).await.is_ok(), held.held == [file], "round {round}");
            assert_eq!(stored(&fx).await.len(), held.held.len(), "round {round}");
            release(&fx, Which::All).await;
        }
        // Bỏ giữ hai lần cùng lúc, và gia hạn đua với bỏ giữ: không hỏng, không sót nội dung.
        let post = article("last");
        let file = fx.upload("last", &[&post]).await;
        let only = [file];
        for round in 0..10 {
            hold(&fx, &post, Which::All, None).await;
            let until = Some(Timestamp::now() + Duration::from_hours(1));
            let (extended, (), ()) = tokio::join!(
                hold(&fx, &post, Which::All, until),
                release(&fx, Which::All),
                release(&fx, Which::Only(&only)),
            );
            assert_eq!(extended.held, [file], "round {round}");
            assert_eq!(rows(&fx).await.len(), stored(&fx).await.len(), "round {round}");
            release(&fx, Which::All).await;
        }
        assert!(stored(&fx).await.is_empty());
    })
    .await
    .unwrap();
}

/// Nội dung một file mất khỏi nơi lưu: báo lỗi, nhưng file khác của bản ghi vẫn được giữ; `Which::All` cũng nêu file không
/// giữ được.
#[tokio::test]
async fn mot_file_hong_khong_chan_file_khac() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let lost = fx.upload("lost", &[&post]).await;
        let fine = fx.upload("fine", &[&post]).await;
        fx.files.storage().delete(&crate::entity::storage_key(lost)).await.unwrap();
        let first = case("1");
        let system = Actor::system();
        let held = fx.blog.hold_evidence(&fx.tenant, system, &post, Which::All, &first, None);
        assert!(held.await.is_err());
        assert_eq!(listed(&fx).await, [fine]);
        fx.files.detach(&fx.tenant, &fx.ada, &post, lost).await.unwrap();
        let writer = Principal::new(Uuid::now_v7(), []);
        let lent = fx.public("lent", &[]).await;
        fx.files.attach(&fx.tenant, &writer, &post, lent).await.unwrap();
        fx.files.unpublish(&fx.tenant, &fx.ada, lent).await.unwrap();
        let held = hold(&fx, &post, Which::All, None).await;
        assert_eq!((held.held, held.not_held), (vec![fine], vec![lent]));
    })
    .await
    .unwrap();
}

/// Bản sao đọc trễ: vừa giữ là đọc được, vừa bỏ giữ là hết.
#[tokio::test]
async fn khong_doc_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let post = article("1");
        let file = fx.upload("fresh", &[]).await;
        test.freeze_reads(&fx.database).await.unwrap();
        fx.files.attach(&fx.tenant, &fx.ada, &post, file).await.unwrap();
        assert_eq!(hold(&fx, &post, Which::All, None).await.held, [file]);
        assert_eq!(read(&fx, file).await.unwrap(), b"x");
        release(&fx, Which::All).await;
        assert!(read(&fx, file).await.is_err());
    })
    .await
    .unwrap();
}
