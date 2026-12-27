//! Test của `api::RecordFiles` ở tầng service (cả hai database): bỏ hẳn, ẩn / mở lại, file dùng chung, người đã tự công
//! khai, gọi lại, module lạ, cách ly khách, xoá tài khoản, event `Removed`, và chạy đua.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
use autoxide_kernel::module::Later;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::resource::{ResourceChange, ResourceEvent};
use autoxide_testkit::TestDatabase;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Attachments, RecordFiles, RecordKey, RunningFiles, Shown, Stopped, Which};
use crate::attachments::RecordRemoved;
use crate::entity::FileRow;
use crate::range::RangeRequest;
use crate::service::FileService;
use crate::share::NewShareLink;
use crate::testing::{no_limits, other_tenant, service, upload};

/// Người tải lên, được công khai và chia sẻ file của mình.
pub(crate) fn uploader() -> Principal {
    let permissions = ["files.upload", "files.share", "files.share_permanent"];
    Principal::new(Uuid::now_v7(), permissions.map(str::to_owned))
}

/// Tay nắm của module `module`, như dựng từ context của nó khi `files` đang chạy.
pub(crate) fn owned_by(files: &Arc<FileService>, module: &'static str) -> RecordFiles {
    let running = RunningFiles {
        outbox: files.outbox.clone(),
        evidence: files.clone(),
        module_files: files.clone(),
    };
    RecordFiles { module, files: Later::ready(Some(Arc::new(running))) }
}

pub(crate) fn article(id: &str) -> RecordKey {
    RecordKey::new("blog.article", id).unwrap()
}

/// Một khách, một người tải lên, tay nắm của module `blog`.
pub(crate) struct Fixture {
    pub files: Arc<FileService>,
    pub database: Database,
    pub tenant: TenantContext,
    pub ada: Principal,
    pub blog: RecordFiles,
}

impl Fixture {
    pub async fn new(test: &TestDatabase) -> Self {
        let (files, database) = service(test, no_limits()).await;
        let tenant = TenantContext::default_on(database.clone());
        let blog = owned_by(&files, "blog");
        Fixture { files, database, tenant, ada: uploader(), blog }
    }

    /// File của Ada, đã công khai, gắn vào `records`.
    pub async fn public(&self, name: &str, records: &[&RecordKey]) -> Uuid {
        let file = self.upload(name, records).await;
        self.files.publish(&self.tenant, &self.ada, file).await.unwrap();
        file
    }

    pub async fn upload(&self, name: &str, records: &[&RecordKey]) -> Uuid {
        let file = upload(&self.files, &self.tenant, &self.ada, name, "text/plain", b"x").await;
        for record in records {
            self.files.attach(&self.tenant, &self.ada, record, file.id).await.unwrap();
        }
        file.id
    }

    pub fn attachments(&self) -> &dyn Attachments {
        &*self.files
    }

    pub async fn withdraw(&self, record: &RecordKey, which: Which<'_>) -> Stopped {
        self.blog.withdraw(&self.tenant, Actor::system(), record, which).await.unwrap()
    }

    pub async fn hide(&self, record: &RecordKey, which: Which<'_>) -> Stopped {
        self.blog.hide(&self.tenant, Actor::system(), record, which).await.unwrap()
    }

    pub async fn show(&self, record: &RecordKey, which: Which<'_>) -> Shown {
        self.blog.show(&self.tenant, Actor::system(), record, which).await.unwrap()
    }

    /// Người không đăng nhập mở được file ở địa chỉ công khai không; `Files::public_files` phải nói cùng điều đó.
    pub async fn open(&self, file: Uuid) -> bool {
        let whole = RangeRequest::default();
        let answer =
            self.files.download_public_id(&self.tenant, file, None, &whole, |_| false).await;
        let open = match answer {
            Ok(_) => true,
            Err(error) => {
                assert_eq!(error.code(), "files.public_file_not_found");
                false
            }
        };
        let public = self.files.public_files(&self.tenant, &[file]).await.unwrap();
        assert_eq!(public.contains_key(&file), open);
        open
    }

    pub async fn row(&self, file: Uuid) -> FileRow {
        let read = self.tenant.db().read_latest();
        let find = read.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(file));
        find.one().await.unwrap().unwrap()
    }

    /// `(tên, payload)` của event mà tên nằm trong `names` (rỗng: mọi event), theo thứ tự ghi.
    pub async fn events(&self, names: &[&str]) -> Vec<(String, Value)> {
        events(&self.database, names).await
    }

    /// Link chia sẻ mới của `file`; trả phần thô của token.
    pub async fn share(&self, file: Uuid) -> Result<String, Error> {
        let expires_at = Some(Timestamp::now() + Duration::from_hours(1));
        let input = NewShareLink { expires_at, permanent: false, max_downloads: None };
        let created = self.files.create_share_link(&self.tenant, &self.ada, file, input).await?;
        let token = created.url.rsplit('/').next().unwrap().to_owned();
        Ok(autoxide_kernel::tenancy::split_link_token(&token).unwrap().1.to_owned())
    }

    /// Mã lỗi khi mở link chia sẻ; `None`: mở được.
    pub async fn shared(&self, raw: &str) -> Option<String> {
        let link = self.files.shared_link(&self.tenant, raw).await.unwrap().unwrap();
        let whole = RangeRequest::default();
        let answer = self.files.download_shared(&self.tenant, link, &whole, |_| false).await;
        answer.err().map(|error| error.code().to_owned())
    }
}

pub(crate) async fn events(database: &Database, names: &[&str]) -> Vec<(String, Value)> {
    let sql = "SELECT name, payload FROM files_events ORDER BY id";
    let all = autoxide_testkit::all_tenants(database);
    let rows = all.read().sql(sql).all::<(String, String)>().await.unwrap();
    // Đọc dạng chữ rồi phân tích: cột `payload` là `TEXT` ở cả hai database.
    rows.into_iter()
        .map(|(name, payload)| (name, serde_json::from_str(&payload).unwrap()))
        .filter(|(name, _)| names.is_empty() || names.contains(&name.as_str()))
        .collect()
}

pub(crate) fn stopped(files: &[Uuid]) -> Stopped {
    Stopped { stopped: sorted(files), ..Stopped::default() }
}

pub(crate) fn reopened(files: &[Uuid]) -> Shown {
    Shown { reopened: sorted(files), ..Shown::default() }
}

/// Kết quả trả ID theo thứ tự tăng dần.
pub(crate) fn sorted(files: &[Uuid]) -> Vec<Uuid> {
    let mut files = files.to_vec();
    files.sort_unstable();
    files
}

#[tokio::test]
async fn bo_han_dong_file_khong_con_ai_giu() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let (first, second) = (article("1"), article("2"));
        let shop = RecordKey::new("shop.product", "1").unwrap();
        // `early`: Ada tự công khai TRƯỚC khi gắn — không phân biệt, vẫn thôi công khai.
        let early = fx.public("early", &[]).await;
        fx.files.attach(&fx.tenant, &fx.ada, &first, early).await.unwrap();
        let only = fx.public("only", &[&first]).await;
        let both = fx.public("both", &[&first, &shop]).await;
        let private = fx.upload("private", &[&first]).await;
        // Không công khai nhưng có link chia sẻ: cũng là mở cho người chưa đăng nhập.
        let linked = fx.upload("linked", &[&first]).await;
        let link = fx.share(linked).await.unwrap();
        assert_eq!(fx.shared(&link).await, None);
        let elsewhere = fx.public("elsewhere", &[&second]).await;

        let result = fx.withdraw(&first, Which::All).await;
        assert_eq!(result.stopped, sorted(&[early, only, linked]));
        assert_eq!(result.still_public, [both]);
        assert!(result.not_attached.is_empty());
        for (file, open) in [(early, false), (only, false), (both, true), (elsewhere, true)] {
            assert_eq!(fx.open(file).await, open);
        }
        assert_eq!(fx.shared(&link).await.as_deref(), Some("files.share_link_revoked"));
        // File vẫn của người tải lên; chỉ thôi mở.
        assert!(fx.files.get(&fx.tenant, &fx.ada, private).await.is_ok());
        assert_eq!(fx.events(&["files.file_unpublished"]).await.len(), 3);
        assert_eq!(fx.events(&["files.file_detached"]).await.len(), 5);

        // Gọi lại: không đổi gì, không event.
        assert_eq!(fx.withdraw(&first, Which::All).await, Stopped::default());
        assert_eq!(fx.events(&["files.file_unpublished"]).await.len(), 3);
        // Bản ghi cuối cùng giữ `both` cũng bỏ: lúc này mới đóng.
        let shops = owned_by(&fx.files, "shop");
        let result = shops.withdraw(&fx.tenant, Actor::system(), &shop, Which::All).await.unwrap();
        assert_eq!(result, stopped(&[both]));
        assert!(!fx.open(both).await);
        // Người còn quyền công khai lại được: việc có chủ ý của họ, có event.
        fx.files.publish(&fx.tenant, &fx.ada, only).await.unwrap();
        assert!(fx.open(only).await);
    })
    .await
    .unwrap();
}

/// Bỏ một file khỏi bản ghi (ảnh chân dung), bản ghi còn lại; nêu file không gắn ở đó thì không đụng tới. `detach` là
/// sửa bản ghi: file công khai vẫn công khai.
#[tokio::test]
async fn bo_han_tung_file_va_go_thuong() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let record = article("1");
        let portrait = fx.public("portrait", &[&record]).await;
        let cover = fx.public("cover", &[&record]).await;
        let stranger = fx.public("stranger", &[&article("2")]).await;

        let result = fx.withdraw(&record, Which::Only(&[portrait, stranger, stranger])).await;
        let expected = Stopped { not_attached: vec![stranger], ..stopped(&[portrait]) };
        assert_eq!(result, expected);
        assert!(!fx.open(portrait).await);
        assert!(fx.open(cover).await && fx.open(stranger).await);
        let again = fx.withdraw(&record, Which::Only(&[portrait])).await;
        assert_eq!(again, Stopped { not_attached: vec![portrait], ..Stopped::default() });
        assert_eq!(fx.withdraw(&record, Which::Only(&[])).await, Stopped::default());

        fx.files.detach(&fx.tenant, &fx.ada, &record, cover).await.unwrap();
        assert!(fx.open(cover).await);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_roi_mo_lai_dung_trang_thai_cu() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let record = article("1");
        let public = fx.public("public", &[&record]).await;
        let private = fx.upload("private", &[&record]).await;
        let link = fx.share(private).await.unwrap();

        assert_eq!(fx.hide(&record, Which::All).await, stopped(&[public, private]));
        assert!(!fx.open(public).await);
        assert_eq!(fx.shared(&link).await.as_deref(), Some("files.share_link_not_found"));
        // Liên kết còn nguyên: module chủ và người tải lên vẫn xem được.
        assert!(fx.attachments().open(&fx.tenant, &record, public).await.is_ok());
        assert!(fx.files.get(&fx.tenant, &fx.ada, public).await.unwrap().withheld_at.is_some());
        // Không mở lại được bằng đường của người dùng.
        let refused = fx.files.publish(&fx.tenant, &fx.ada, public).await.err().unwrap();
        assert_eq!(refused.code(), "files.file_withheld");
        assert_eq!(fx.share(private).await.unwrap_err().code(), "files.file_withheld");
        // Gọi lại: không đổi, không event.
        assert_eq!(fx.hide(&record, Which::All).await, Stopped::default());
        let hidden = fx.events(&["files.file_hidden"]).await;
        assert_eq!(hidden.len(), 2);
        assert!(hidden.iter().all(|(_, payload)| payload["record"] == record.as_str()));

        assert_eq!(fx.show(&record, Which::All).await, reopened(&[public, private]));
        assert!(fx.open(public).await);
        assert_eq!(fx.shared(&link).await, None);
        assert_eq!(fx.show(&record, Which::All).await, Shown::default());
        assert_eq!(fx.events(&["files.file_shown"]).await.len(), 2);

        // Người tải lên thôi công khai trong lúc ẩn, và file qua thùng rác: mở lại bản ghi không công khai chúng.
        let trashed = fx.public("trashed", &[&record]).await;
        fx.hide(&record, Which::All).await;
        fx.files.unpublish(&fx.tenant, &fx.ada, public).await.unwrap();
        fx.files.delete(&fx.tenant, &fx.ada, trashed).await.unwrap();
        fx.files.restore(&fx.tenant, &fx.ada, trashed).await.unwrap();
        let refused = fx.files.publish(&fx.tenant, &fx.ada, trashed).await.err().unwrap();
        assert_eq!(refused.code(), "files.file_withheld");
        assert_eq!(fx.show(&record, Which::All).await, reopened(&[private]));
        assert!(!fx.open(public).await && !fx.open(trashed).await);
    })
    .await
    .unwrap();
}

/// File dùng chung: ẩn cả bản ghi thì chừa, nêu đích danh thì ẩn; ẩn lại cả bản ghi không nới lệnh đích danh.
#[tokio::test]
async fn an_file_dung_chung() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let (record, other) = (article("1"), article("2"));
        let shared = fx.public("shared", &[&record, &other]).await;
        let own = fx.public("own", &[&record]).await;

        let result = fx.hide(&record, Which::All).await;
        assert_eq!(result, Stopped { still_public: vec![shared], ..stopped(&[own]) });
        assert!(fx.open(shared).await);
        assert_eq!(fx.hide(&record, Which::Only(&result.still_public)).await, stopped(&[shared]));
        assert!(!fx.open(shared).await);
        fx.hide(&record, Which::All).await;
        // Bản ghi kia mở (chưa từng ẩn) không gỡ được lệnh đích danh; ẩn rồi mở nó cũng vậy.
        let held = Shown { still_hidden: vec![shared], ..Shown::default() };
        assert_eq!(fx.show(&other, Which::All).await, held);
        fx.hide(&other, Which::All).await;
        assert_eq!(fx.show(&other, Which::All).await, held);
        assert!(!fx.open(shared).await);
        // Mở lại từng file, rồi cả bản ghi.
        assert_eq!(fx.show(&record, Which::Only(&[shared])).await, reopened(&[shared]));
        assert!(!fx.open(own).await);
        assert_eq!(fx.show(&record, Which::All).await, reopened(&[own]));

        // Hai bản ghi cùng ẩn theo hai lệnh: mở một bản ghi thì file nó vốn dùng mở lại.
        fx.hide(&record, Which::All).await;
        assert!(fx.open(shared).await);
        assert_eq!(fx.hide(&other, Which::All).await, stopped(&[shared]));
        assert_eq!(fx.show(&record, Which::All).await, reopened(&[own, shared]));
        assert!(fx.open(shared).await);
    })
    .await
    .unwrap();
}

/// Gắn file đang ẩn vào bản ghi khác (hồ sơ khiếu nại, hay để lách) không mở nó; ẩn rồi mở bản ghi tới sau cũng không.
#[tokio::test]
async fn gan_them_khong_mo_file_dang_an() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let (record, late) = (article("1"), article("late"));
        let file = fx.public("a", &[&record]).await;
        fx.hide(&record, Which::All).await;
        fx.files.attach(&fx.tenant, &fx.ada, &late, file).await.unwrap();
        assert!(!fx.open(file).await);
        fx.hide(&late, Which::All).await;
        assert_eq!(fx.show(&late, Which::All).await.still_hidden, [file]);
        assert!(!fx.open(file).await);
        // Gắn lại chính bản ghi đang ẩn: vẫn ẩn.
        fx.files.attach(&fx.tenant, &fx.ada, &record, file).await.unwrap();
        assert!(!fx.open(file).await);
        // Bản ghi ẩn nó mở lại: mở.
        assert_eq!(fx.show(&record, Which::All).await, reopened(&[file]));
    })
    .await
    .unwrap();
}

/// Gỡ liên kết không bao giờ mở file: bản ghi đang ẩn bị bỏ hẳn (hay gỡ thường, hay bị xoá) thì file đóng hẳn, dù bản
/// ghi khác gắn sau còn giữ.
#[tokio::test]
async fn go_ban_ghi_dang_an_khong_mo_file() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let late = article("late");
        for (round, detach) in [(1, false), (2, true)] {
            let record = article(&round.to_string());
            let file = fx.public("a", &[&record]).await;
            let link = fx.share(file).await.unwrap();
            fx.hide(&record, Which::All).await;
            fx.files.attach(&fx.tenant, &fx.ada, &late, file).await.unwrap();
            if detach {
                fx.files.detach(&fx.tenant, &fx.ada, &record, file).await.unwrap();
            } else {
                // Đã đóng từ lúc ẩn: lệnh này không kể là "vừa đóng".
                assert_eq!(fx.withdraw(&record, Which::All).await, Stopped::default());
            }
            assert!(!fx.open(file).await);
            assert_eq!(fx.shared(&link).await.as_deref(), Some("files.share_link_revoked"));
            let row = fx.row(file).await;
            assert_eq!((row.published_at, row.withheld_at), (None, None));
            // Không còn lệnh ẩn nào: người có quyền công khai lại được.
            fx.files.publish(&fx.tenant, &fx.ada, file).await.unwrap();
        }
        assert_eq!(fx.events(&["files.file_unpublished"]).await.len(), 2);

        // Ngược lại: bản ghi để hiện cuối cùng bị bỏ, chỉ còn bản ghi đang ẩn → bị giữ lại, `show` mở lại.
        let (hidden, visible) = (article("hidden"), article("visible"));
        let file = fx.public("b", &[&hidden, &visible]).await;
        assert_eq!(fx.hide(&hidden, Which::All).await.still_public, [file]);
        assert_eq!(fx.withdraw(&visible, Which::All).await, stopped(&[file]));
        assert!(!fx.open(file).await);
        assert_eq!(fx.show(&hidden, Which::All).await, reopened(&[file]));
        assert!(fx.open(file).await);
    })
    .await
    .unwrap();
}

/// Bản ghi của module khác: báo lỗi, không đổi gì — kể cả tên module là phần đầu của tên khác.
#[tokio::test]
async fn module_la_khong_dung_duoc_ban_ghi_cua_module_khac() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let shop = RecordKey::new("shop.product", "1").unwrap();
        let file = fx.public("a", &[&shop]).await;
        for module in ["blog", "sho", "shop_admin", "files", ""] {
            let handle = owned_by(&fx.files, module);
            let (tenant, actor) = (&fx.tenant, Actor::system());
            for error in [
                handle.withdraw(tenant, actor, &shop, Which::All).await.err(),
                handle.hide(tenant, actor, &shop, Which::Only(&[file])).await.err(),
                handle.show(tenant, actor, &shop, Which::All).await.err(),
            ] {
                assert_eq!(error.unwrap().code(), "internal_error", "{module}");
            }
        }
        // Nêu ID file của module khác qua bản ghi của mình: không gắn ở đó nên không đụng tới.
        let result = fx.hide(&article("1"), Which::Only(&[file])).await;
        assert_eq!(result, Stopped { not_attached: vec![file], ..Stopped::default() });
        assert!(fx.open(file).await);
        assert_eq!(fx.attachments().list(&fx.tenant, &shop, &page()).await.unwrap().data.len(), 1);
    })
    .await
    .unwrap();
}

pub(crate) fn page() -> autoxide_kernel::pagination::PageRequest {
    autoxide_kernel::pagination::PageRequest::first(50, autoxide_kernel::pagination::Order::Asc)
}

/// Hai bản ghi cùng ẩn một file, một bản ghi bị bỏ: mở bản ghi kia không làm file công khai lại khi nó gắn sau lúc ẩn,
/// hay khi lệnh vừa mất nêu đích danh file. Bản ghi kia vốn giữ file từ trước, lệnh chỉ ẩn theo bản ghi: mở lại được.
#[tokio::test]
async fn bo_mot_trong_hai_ban_ghi_dang_an() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        for (round, detach) in [(1, false), (2, true)] {
            let (gone, late) = (article(&format!("a{round}")), article(&format!("late{round}")));
            let file = fx.public("a", &[&gone]).await;
            let link = fx.share(file).await.unwrap();
            fx.hide(&gone, Which::All).await;
            fx.files.attach(&fx.tenant, &fx.ada, &late, file).await.unwrap();
            fx.hide(&late, Which::All).await;
            if detach {
                fx.files.detach(&fx.tenant, &fx.ada, &gone, file).await.unwrap();
            } else {
                fx.withdraw(&gone, Which::All).await;
            }
            // Còn bản ghi ẩn: vẫn bị giữ lại, chưa ai công khai lại được.
            let refused = fx.files.publish(&fx.tenant, &fx.ada, file).await.err().unwrap();
            assert_eq!(refused.code(), "files.file_withheld");
            assert_eq!(fx.show(&late, Which::All).await, Shown::default());
            assert!(!fx.open(file).await);
            assert_eq!(fx.shared(&link).await.as_deref(), Some("files.share_link_revoked"));
        }

        let (gone, early) = (article("b"), article("early"));
        let named = fx.public("b", &[&gone, &early]).await;
        fx.hide(&gone, Which::Only(&[named])).await;
        fx.hide(&early, Which::All).await;
        fx.withdraw(&gone, Which::All).await;
        assert_eq!(fx.show(&early, Which::All).await, Shown::default());
        assert!(!fx.open(named).await);

        let (gone, early) = (article("c"), article("early2"));
        let file = fx.public("c", &[&gone, &early]).await;
        fx.hide(&gone, Which::All).await;
        fx.hide(&early, Which::All).await;
        fx.withdraw(&gone, Which::All).await;
        assert!(!fx.open(file).await);
        assert_eq!(fx.show(&early, Which::All).await, reopened(&[file]));
        assert!(fx.open(file).await);
    })
    .await
    .unwrap();
}

/// Đồng hồ các máy chủ lệch nhau: máy ẩn chạy chậm thì bản ghi có từ trước vẫn mở lại được; máy gắn chạy chậm thì liên
/// kết gắn sau lúc ẩn vẫn là gắn sau.
#[tokio::test]
async fn dong_ho_lech_khong_doi_ket_qua() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let start = Timestamp::from_utc(2030, 1, 1, 8, 0, 0).unwrap();
        test.clock().set(start);
        let (one, two) = (article("1"), article("2"));
        let early = fx.public("early", &[&one, &two]).await;
        test.clock().set(start - Duration::from_secs(30));
        fx.hide(&one, Which::All).await;
        fx.hide(&two, Which::All).await;
        fx.withdraw(&one, Which::All).await;
        assert_eq!(fx.show(&two, Which::All).await, reopened(&[early]));

        let (one, two) = (article("3"), article("4"));
        test.clock().set(start);
        let late = fx.public("late", &[&one]).await;
        fx.hide(&one, Which::All).await;
        test.clock().set(start - Duration::from_secs(30));
        fx.files.attach(&fx.tenant, &fx.ada, &two, late).await.unwrap();
        fx.hide(&two, Which::All).await;
        assert_eq!(fx.show(&two, Which::All).await.still_hidden, [late]);
        assert!(!fx.open(late).await);
    })
    .await
    .unwrap();
}

/// Bản ghi vào thùng rác rồi khôi phục (module chủ `hide` rồi `show`): file mở lại đúng trạng thái cũ, liên kết còn
/// nguyên. Chỉ khi bản ghi bị xoá hẳn thì file mới thôi công khai hẳn.
#[tokio::test]
async fn ban_ghi_vao_thung_rac_roi_khoi_phuc() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let record = article("1");
        let public = fx.public("public", &[&record]).await;
        let private = fx.upload("private", &[&record]).await;
        let before = (fx.row(public).await.published_at, fx.row(private).await.published_at);
        fx.hide(&record, Which::All).await;
        assert!(!fx.open(public).await);
        assert_eq!(fx.show(&record, Which::All).await, reopened(&[public]));
        assert!(fx.open(public).await && !fx.open(private).await);
        let after = (fx.row(public).await.published_at, fx.row(private).await.published_at);
        assert_eq!(after, before);
        let held = fx.attachments().list(&fx.tenant, &record, &page()).await.unwrap();
        assert_eq!(held.data.len(), 2);
        assert!(fx.events(&["files.file_unpublished", "files.file_detached"]).await.is_empty());

        fx.hide(&record, Which::All).await;
        fx.withdraw(&record, Which::All).await;
        assert_eq!(fx.show(&record, Which::All).await, Shown::default());
        assert!(!fx.open(public).await);
    })
    .await
    .unwrap();
}

/// Audit: mỗi bản ghi đổi dấu ẩn một event, kể cả khi file không đổi trạng thái; thôi công khai hẳn thì nêu lý do.
#[tokio::test]
async fn audit_neu_ban_ghi_va_ly_do() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let (first, second) = (article("1"), article("2"));
        let file = fx.public("a", &[&first, &second]).await;
        fx.hide(&first, Which::All).await;
        fx.hide(&first, Which::Only(&[file])).await;
        fx.hide(&second, Which::Only(&[file])).await;
        fx.show(&first, Which::All).await;
        fx.show(&second, Which::All).await;
        let written: Vec<(String, String, bool)> = fx
            .events(&["files.file_hidden", "files.file_shown"])
            .await
            .into_iter()
            .map(|(name, payload)| {
                let record = payload["record"].as_str().unwrap().to_owned();
                (name, record, payload["withheld"].as_bool().unwrap())
            })
            .collect();
        let expected = [
            ("files.file_hidden", &first, false),
            ("files.file_hidden", &first, true),
            ("files.file_hidden", &second, true),
            ("files.file_shown", &first, true),
            ("files.file_shown", &second, false),
        ];
        let expected =
            expected.map(|(name, record, held)| (name.to_owned(), record.to_string(), held));
        assert_eq!(written, expected);

        fx.files.unpublish(&fx.tenant, &fx.ada, file).await.unwrap();
        fx.files.publish(&fx.tenant, &fx.ada, file).await.unwrap();
        fx.withdraw(&first, Which::All).await;
        fx.withdraw(&second, Which::All).await;
        let written = fx.events(&["files.file_unpublished"]).await;
        let reasons: Vec<_> =
            written.iter().map(|(_, event)| (&event["reason"], &event["record"])).collect();
        let (by_hand, by_record) = (json!("by_hand"), json!("record"));
        let (none, record) = (Value::Null, json!(second.as_str()));
        assert_eq!(reasons, [(&by_hand, &none), (&by_record, &record)]);
    })
    .await
    .unwrap();
}

/// Hai khách cùng khoá bản ghi trên cùng bảng: bỏ / ẩn ở khách này không chạm khách kia.
#[tokio::test]
async fn hai_khach_tach_biet() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let other = other_tenant(&fx.database);
        let record = article("1");
        let file = fx.public("a", &[&record]).await;
        let nothing = Stopped { not_attached: vec![file], ..Stopped::default() };
        let actor = Actor::system();
        for which in [Which::All, Which::Only(&[file])] {
            let expected = if which == Which::All { Stopped::default() } else { nothing.clone() };
            assert_eq!(fx.blog.withdraw(&other, actor, &record, which).await.unwrap(), expected);
            assert_eq!(fx.blog.hide(&other, actor, &record, which).await.unwrap(), expected);
        }
        assert!(fx.open(file).await);
        fx.hide(&record, Which::All).await;
        fx.blog.show(&other, actor, &record, Which::All).await.unwrap();
        assert!(!fx.open(file).await);
    })
    .await
    .unwrap();
}

/// Event vòng đời `Removed` tới `files` trước khi module chủ gọi `withdraw`: file vẫn đóng.
#[tokio::test]
async fn event_removed_cung_dong_file() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let record = article("1");
        let file = fx.public("a", &[&record]).await;
        let removal =
            ResourceEvent::new("blog.article_deleted", "blog.article", ResourceChange::Removed);
        let handler = RecordRemoved { service: fx.files.clone(), events: vec![removal] };
        let name = "blog.article_deleted".to_owned();
        let event = Delivered::new(fx.tenant.clone(), "blog", name, json!({}))
            .subject(Some(record.to_string()));
        handler.handle(&event).await.unwrap();
        handler.handle(&event).await.unwrap();
        assert!(!fx.open(file).await);
        assert_eq!(fx.withdraw(&record, Which::All).await, Stopped::default());
        assert_eq!(fx.events(&["files.file_unpublished"]).await.len(), 1);
    })
    .await
    .unwrap();
}

pub(crate) fn user_deleted(tenant: &TenantContext, user: Uuid) -> Delivered {
    let name = autoxide_kernel::privacy::USER_DELETED.to_owned();
    Delivered::new(tenant.clone(), "auth", name, json!({"before": {"id": user}}))
}

/// Ảnh chân dung do nhân sự tải lên, gắn vào hồ sơ mang ID của Bình: xoá tài khoản Bình thì ảnh thôi công khai, dù
/// `files` nhận event trước module chủ hồ sơ; event không mang ID hay file của Bình.
#[tokio::test]
async fn xoa_tai_khoan_dong_anh_chan_dung() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let binh = uploader();
        let profile = RecordKey::new("hr.employee", binh.user_id()).unwrap();
        let portrait = fx.public("portrait", &[&profile]).await;
        let badge = fx.public("badge", &[&profile, &article("1")]).await;
        // File của chính Bình ở hồ sơ của mình (bị xoá), và ở bài viết (được giữ, vẫn công khai).
        let (tenant, files) = (&fx.tenant, &fx.files);
        let mine = upload(files, tenant, &binh, "mine", "text/plain", b"m").await.id;
        let kept = upload(files, tenant, &binh, "kept", "text/plain", b"k").await.id;
        files.attach(tenant, &binh, &profile, mine).await.unwrap();
        files.attach(tenant, &binh, &article("1"), kept).await.unwrap();
        for file in [mine, kept] {
            files.publish(tenant, &binh, file).await.unwrap();
        }
        let before = fx.events(&[]).await.len();

        let deleted = user_deleted(tenant, binh.user_id());
        files.handle(&deleted).await.unwrap();
        files.handle(&deleted).await.unwrap();
        assert!(!fx.open(portrait).await && !fx.open(mine).await);
        assert!(fx.open(badge).await && fx.open(kept).await);
        // Mọi event ghi từ lúc xoá: đúng một file thôi công khai, không event nào mang ID hay file của Bình.
        let written = fx.events(&[]).await.split_off(before);
        assert_eq!(written.len(), 1, "{written:?}");
        let (name, payload) = &written[0];
        assert_eq!(name, "files.file_unpublished");
        assert_eq!(payload["file_id"], portrait.to_string());
        assert_eq!(
            (&payload["reason"], &payload["record"]),
            (&json!("account_deleted"), &Value::Null)
        );
        for id in [binh.user_id(), mine, kept] {
            assert!(!payload.to_string().contains(&id.to_string()), "{payload}");
        }
        let hr = owned_by(files, "hr");
        let late = hr.withdraw(tenant, Actor::system(), &profile, Which::All).await.unwrap();
        assert_eq!(late, Stopped::default());

        // Hồ sơ đang ẩn: xoá tài khoản không mở lại file mà bản ghi khác còn giữ.
        let chi = uploader();
        let profile = RecordKey::new("hr.employee", chi.user_id()).unwrap();
        let photo = upload(files, tenant, &chi, "photo", "text/plain", b"p").await.id;
        files.attach(tenant, &chi, &profile, photo).await.unwrap();
        files.publish(tenant, &chi, photo).await.unwrap();
        hr.hide(tenant, Actor::system(), &profile, Which::All).await.unwrap();
        files.attach(tenant, &chi, &article("1"), photo).await.unwrap();
        let before = fx.events(&[]).await.len();
        files.handle(&user_deleted(tenant, chi.user_id())).await.unwrap();
        // File được giữ mà thôi công khai: có event nêu lý do, không mang ID của Chi.
        let written = fx.events(&[]).await.split_off(before);
        assert_eq!(written.len(), 1, "{written:?}");
        let (name, payload) = &written[0];
        assert_eq!(
            (name.as_str(), &payload["reason"]),
            ("files.file_unpublished", &json!("account_deleted"))
        );
        assert_eq!(payload["file"]["owner_id"], Value::Null);
        assert!(!payload.to_string().contains(&chi.user_id().to_string()), "{payload}");
        assert!(!fx.open(photo).await);
        let row = fx.row(photo).await;
        assert_eq!((row.published_at, row.withheld_at, row.deleted_at), (None, None, None));
    })
    .await
    .unwrap();
}

/// Bản sao đọc trễ: bỏ hẳn và ẩn có hiệu lực ngay ở nơi tải.
#[tokio::test]
async fn co_hieu_luc_ngay_khi_ban_sao_doc_tre() {
    TestDatabase::run(async |test| {
        let fx = Fixture::new(test).await;
        let (gone, hidden) = (article("1"), article("2"));
        let first = fx.public("a", &[&gone]).await;
        let second = fx.public("b", &[&hidden]).await;
        test.freeze_reads(&fx.database).await.unwrap();
        assert_eq!(fx.withdraw(&gone, Which::All).await, stopped(&[first]));
        assert_eq!(fx.hide(&hidden, Which::All).await, stopped(&[second]));
        let whole = RangeRequest::default();
        for file in [first, second] {
            let answer =
                fx.files.download_public_id(&fx.tenant, file, None, &whole, |_| true).await;
            assert_eq!(answer.err().unwrap().code(), "files.public_file_not_found");
        }
    })
    .await
    .unwrap();
}
