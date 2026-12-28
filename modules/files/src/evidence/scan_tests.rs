//! Test quét virus chứng cứ (cả hai database) khi file gốc đã mất: kết quả nhiễm tới mọi bản giữ, kết quả cũ không mở lại, quét lại
//! hàng loạt tới được chúng, job mất thì lượt dọn xếp lại.

use std::sync::{Arc, Mutex};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::{MemoryStorage, TestDatabase};
use uuid::Uuid;

use crate::api::{NewFile, RecordKey, ScanError, ScanVerdict, Scanner, Which};
use crate::entity::{EvidenceRow, SCAN_CLEAN, SCAN_FAILED, SCAN_INFECTED, SCAN_PENDING};
use crate::scan::bulk::{RESCAN_FILES, RescanFiles, RescanFilesJob};
use crate::scan::{SCAN_FILE, ScanFile, ScanFileJob, Scanning};
use crate::takedown::tests::{Fixture, article, owned_by};

#[path = "scan_order_tests.rs"]
mod order;

/// Máy quét trả `answer` (`None`: đang chết); có `hold` thì lần quét kế tiếp chờ `go` rồi trả kết quả đó.
struct Script {
    answer: Mutex<Option<ScanVerdict>>,
    hold: Mutex<Option<ScanVerdict>>,
    waiting: tokio::sync::Notify,
    go: tokio::sync::Notify,
}

fn infected() -> ScanVerdict {
    ScanVerdict::Infected("Eicar".to_owned())
}

#[autoxide_kernel::async_trait]
impl Scanner for Script {
    async fn scan(&self, _: ByteStream) -> Result<ScanVerdict, ScanError> {
        let held = self.hold.lock().unwrap().take();
        if let Some(verdict) = held {
            self.waiting.notify_one();
            self.go.notified().await;
            return Ok(verdict);
        }
        let answer = self.answer.lock().unwrap().clone();
        answer.ok_or_else(|| ScanError::Retry(Error::internal("the scanner is down")))
    }

    async fn ping(&self) -> Result<(), Error> {
        Ok(())
    }

    fn describe(&self) -> String {
        "script".to_owned()
    }
}

struct Rig {
    fx: Fixture,
    script: Arc<Script>,
    boss: Principal,
    /// File gốc, lưu trên bài `1`.
    file: Uuid,
}

impl Rig {
    /// Một file vừa lưu, đang chờ quét; máy quét sẽ trả `answer`.
    async fn new(test: &TestDatabase, answer: Option<ScanVerdict>) -> Self {
        let storage = Arc::new(MemoryStorage::new());
        let limits = crate::testing::no_limits();
        let (mut files, database) = crate::testing::service_on(test, limits, storage).await;
        let script = Arc::new(Script {
            answer: Mutex::new(answer),
            hold: Mutex::new(None),
            waiting: tokio::sync::Notify::new(),
            go: tokio::sync::Notify::new(),
        });
        Arc::get_mut(&mut files).unwrap().scanning =
            Some(Scanning { scanner: script.clone(), timeout: std::time::Duration::from_secs(60) });
        let tenant = TenantContext::default_on(database.clone());
        let blog = owned_by(&files, "blog");
        let ada = crate::takedown::tests::uploader();
        let fx = Fixture { files, database, tenant, ada, blog };
        let new = NewFile::new("k", "a.txt", "text/plain", "x");
        let stored = fx.blog.store(&fx.tenant, Actor::system(), &article("1"), new).await.unwrap();
        let boss = Principal::with_all_permissions(Uuid::now_v7());
        Rig { fx, script, boss, file: stored.id }
    }

    fn answer(&self, answer: Option<ScanVerdict>) {
        *self.script.answer.lock().unwrap() = answer;
    }

    async fn hold(&self, case: &str) {
        let (case, post) = (RecordKey::new("blog.case", case).unwrap(), article("1"));
        let system = Actor::system();
        let held =
            self.fx.blog.hold_evidence(&self.fx.tenant, system, &post, Which::All, &case, None);
        assert_eq!(held.await.unwrap().held, [self.file]);
    }

    /// File gốc bị xoá hẳn.
    async fn lose(&self) {
        self.fx.files.delete(&self.fx.tenant, &self.boss, self.file).await.unwrap();
        self.fx.files.purge(&self.fx.tenant, &self.boss, self.file).await.unwrap();
    }

    /// Bản giữ của hồ sơ `case`: `open`, hay mã lỗi.
    async fn open(&self, case: &str) -> String {
        let case = RecordKey::new("blog.case", case).unwrap();
        match self.fx.blog.open_evidence(&self.fx.tenant, &case, self.file).await {
            Ok(_) => "open".to_owned(),
            Err(error) => error.code().to_owned(),
        }
    }

    /// Lần quét của các job quét đã xếp, theo thứ tự.
    async fn queued(&self) -> Vec<Uuid> {
        let sql = format!(
            "SELECT CAST(payload AS TEXT) FROM files_jobs WHERE kind = '{SCAN_FILE}' ORDER BY id"
        );
        let all = autoxide_testkit::all_tenants(&self.fx.database);
        let rows = all.read_latest().sql(&sql).all::<(String,)>().await.unwrap();
        let job = |text: &str| serde_json::from_str::<ScanFileJob>(text).unwrap();
        rows.iter().map(|(text,)| job(text).scan_id).collect()
    }

    fn job(&self, scan: Uuid) -> (ScanFile, JobContext) {
        let payload = serde_json::json!({"file_id": self.file, "scan_id": scan});
        let context = JobContext::for_tenant(self.fx.tenant.clone(), SCAN_FILE, payload, 1);
        (ScanFile { service: self.fx.files.clone() }, context)
    }

    /// Chạy job quét của lần quét `scan`.
    async fn run(&self, scan: Uuid) -> Result<(), Error> {
        let (handler, context) = self.job(scan);
        handler.run(&context).await
    }

    /// Chạy job quét xếp sau cùng.
    async fn run_last(&self) {
        self.run(*self.queued().await.last().unwrap()).await.unwrap();
    }

    /// Quét lại hàng loạt mọi thứ mang `status`: chạy các lô tới hết, như worker.
    async fn rescan(&self, status: &str) {
        let (mut after, mut evidence) = (None, false);
        loop {
            let job = RescanFilesJob { status: status.to_owned(), after, evidence };
            let payload = serde_json::to_value(&job).unwrap();
            let tenant = self.fx.tenant.clone();
            let context = JobContext::for_tenant(tenant, RESCAN_FILES, payload, 1);
            RescanFiles { service: self.fx.files.clone() }.run(&context).await.unwrap();
            let sql = format!(
                "SELECT CAST(payload AS TEXT) FROM files_jobs WHERE kind = '{RESCAN_FILES}'"
            );
            let all = autoxide_testkit::all_tenants(&self.fx.database);
            let queued = all.read_latest().sql(&sql).all::<(String,)>().await.unwrap();
            let clear = all.begin_write().await.unwrap();
            let gone = format!("DELETE FROM files_jobs WHERE kind = '{RESCAN_FILES}'");
            clear.sql(&gone).execute().await.unwrap();
            clear.commit().await.unwrap();
            let Some((next,)) = queued.first() else { return };
            let next: RescanFilesJob = serde_json::from_str(next).unwrap();
            (after, evidence) = (next.after, next.evidence);
        }
    }

    async fn evidence(&self) -> Vec<EvidenceRow> {
        let read = self.fx.tenant.db().read_latest();
        read.find::<EvidenceRow>().order_asc(EvidenceRow::ID).all().await.unwrap()
    }
}

/// Máy quét báo nhiễm sau khi file gốc mất: mọi bản giữ bị chặn, cả bản giữ lúc file còn sạch; dù file mất trước hay giữa lúc quét.
#[tokio::test]
async fn nhiem_toi_moi_ban_giu() {
    for during in [false, true] {
        TestDatabase::run(async |test| {
            let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
            rig.run_last().await;
            rig.hold("clean").await;
            rig.rescan(SCAN_CLEAN).await;
            rig.hold("waiting").await;
            assert_eq!(
                [rig.open("clean").await, rig.open("waiting").await],
                ["open", "files.scan_pending"]
            );
            let scan = *rig.queued().await.last().unwrap();
            rig.answer(Some(infected()));
            if during {
                *rig.script.hold.lock().unwrap() = Some(infected());
                let (ran, ()) = tokio::join!(rig.run(scan), async {
                    rig.script.waiting.notified().await;
                    rig.lose().await;
                    rig.script.go.notify_one();
                });
                ran.unwrap();
            } else {
                rig.lose().await;
                rig.run(scan).await.unwrap();
            }
            for case in ["clean", "waiting"] {
                assert_eq!(rig.open(case).await, "files.infected", "{case}, during: {during}");
            }
            // Một kết quả sạch tới muộn không mở lại.
            rig.answer(Some(ScanVerdict::Clean));
            rig.run(scan).await.unwrap();
            assert_eq!(rig.open("clean").await, "files.infected");
        })
        .await
        .unwrap();
    }
}

/// Hai lần quét cùng dở: sạch về trước, nhiễm về sau thì vẫn bị chặn. Job cũ hết lượt thì job sau, máy quét đã sống lại, vẫn mở được.
#[tokio::test]
async fn ket_qua_ve_truoc_khong_chan_ket_qua_sau() {
    TestDatabase::run(async |test| {
        let rig = Rig::new(test, None).await;
        rig.hold("1").await;
        let old = rig.queued().await[0];
        rig.lose().await;
        assert!(rig.run(old).await.is_err());
        let (handler, context) = rig.job(old);
        handler.gave_up(&context, "down").await;
        assert_eq!(rig.open("1").await, "files.scan_failed");
        *rig.script.hold.lock().unwrap() = Some(infected());
        let (ran, ()) = tokio::join!(rig.run(Uuid::now_v7()), async {
            rig.script.waiting.notified().await;
            rig.answer(Some(ScanVerdict::Clean));
            rig.run(old).await.unwrap();
            assert_eq!(rig.open("1").await, "open");
            rig.script.go.notify_one();
        });
        ran.unwrap();
        assert_eq!(rig.open("1").await, "files.infected");
    })
    .await
    .unwrap();
}

/// Quét lại hàng loạt tới cả chứng cứ mà file gốc đã mất: bản quét hỏng mở lại được, bản sạch gặp mẫu virus mới thì bị chặn. File gốc còn
/// thì chứng cứ không đổi trạng thái riêng.
#[tokio::test]
async fn quet_lai_hang_loat_toi_chung_cu() {
    TestDatabase::run(async |test| {
        let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
        rig.run_last().await;
        rig.hold("1").await;
        rig.rescan(SCAN_CLEAN).await;
        assert_eq!(rig.evidence().await[0].scan_status, SCAN_CLEAN, "its file is still there");
        rig.run_last().await;
        rig.lose().await;

        rig.answer(None);
        rig.rescan(SCAN_CLEAN).await;
        assert_eq!(rig.open("1").await, "files.scan_pending");
        let (handler, context) = rig.job(*rig.queued().await.last().unwrap());
        handler.gave_up(&context, "down").await;
        assert_eq!(rig.open("1").await, "files.scan_failed");
        // Job đã bỏ cuộc không còn chờ: xoá nó như worker đánh dấu hỏng, để lần xin sau xếp được job mới.
        let all = autoxide_testkit::all_tenants(&rig.fx.database);
        let ended = all.begin_write().await.unwrap();
        ended
            .sql(&format!("DELETE FROM files_jobs WHERE kind = '{SCAN_FILE}'"))
            .execute()
            .await
            .unwrap();
        ended.commit().await.unwrap();

        rig.answer(Some(ScanVerdict::Clean));
        rig.rescan(SCAN_FAILED).await;
        rig.run_last().await;
        assert_eq!(rig.open("1").await, "open");
        rig.answer(Some(infected()));
        rig.rescan(SCAN_CLEAN).await;
        rig.run_last().await;
        assert_eq!(rig.open("1").await, "files.infected");
    })
    .await
    .unwrap();
}

/// Một bản giữ mất nội dung ở nơi lưu không kéo bản còn nguyên của hồ sơ khác hỏng theo.
#[tokio::test]
async fn ban_mat_noi_dung_khong_che_ban_con_nguyen() {
    TestDatabase::run(async |test| {
        let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
        rig.hold("1").await;
        rig.hold("2").await;
        rig.lose().await;
        let rows = rig.evidence().await;
        rig.fx.files.storage().delete(&rows[0].storage_key()).await.unwrap();
        rig.run_last().await;
        assert!(rig.evidence().await.iter().all(|row| row.scan_status == SCAN_CLEAN));
        rig.fx.files.storage().delete(&rows[1].storage_key()).await.unwrap();
        assert!(rig.run(Uuid::now_v7()).await.is_err(), "nothing left to scan");
    })
    .await
    .unwrap();
}

/// Chứng cứ chờ quét mà không biết job nào sẽ tới (tách / gộp khách chép job theo dòng file; dòng có từ trước khi bản giữ nhớ lần quét) hay
/// lần quét nó chờ đã quá hạn: lượt dọn xếp một job, chỉ một, và chỉ khi file gốc không còn.
#[tokio::test]
async fn luot_don_xep_lai_job_quet_da_mat() {
    for overdue in [false, true] {
        TestDatabase::run(async |test| {
            let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
            rig.hold("1").await;
            let sweep = async || {
                let tenants = crate::testing::tenants(&rig.fx.database);
                let all = autoxide_testkit::all_tenants(&rig.fx.database);
                rig.fx.files.sweep_unscanned(&tenants, &all, Timestamp::now()).await.unwrap();
                rig.queued().await.len()
            };
            let forget = async || {
                let write = rig.fx.tenant.db().begin_write().await.unwrap();
                // Mã lần quét nhỏ nhất: xin từ rất lâu.
                let scan_id = overdue.then(|| Uuid::from_u128(1));
                let update = write.update::<EvidenceRow>().set(EvidenceRow::SCAN_ID, scan_id);
                update.exec().await.unwrap();
                write.commit().await.unwrap();
            };
            forget().await;
            assert_eq!(sweep().await, 1, "its file has its own scan");
            rig.lose().await;
            assert_eq!(rig.evidence().await[0].scan_status, SCAN_PENDING);
            assert_eq!(sweep().await, 2, "overdue: {overdue}");
            assert_eq!(sweep().await, 2, "already waiting");
            rig.run(rig.queued().await[0]).await.unwrap();
            assert_eq!(rig.open("1").await, "files.scan_pending", "the scan it no longer awaits");
            rig.run_last().await;
            assert_eq!(rig.open("1").await, "open");
        })
        .await
        .unwrap();
    }
}

/// Lần quét bắt đầu khi file gốc còn đó mà trả "sạch" sau khi file đã bị báo nhiễm, được yêu cầu quét lại rồi mất: không mở chứng cứ. Bản
/// giữ được quét riêng và nhận kết quả của lần đó.
#[tokio::test]
async fn sach_cua_lan_quet_cu_khong_mo_chung_cu_khi_file_da_mat() {
    TestDatabase::run(async |test| {
        let rig = Rig::new(test, None).await;
        rig.hold("1").await;
        let old = rig.queued().await[0];
        *rig.script.hold.lock().unwrap() = Some(ScanVerdict::Clean);
        let (ran, ()) = tokio::join!(rig.run(old), async {
            rig.script.waiting.notified().await;
            let tenant = &rig.fx.tenant;
            let transaction = tenant.db().begin_write().await.unwrap();
            rig.fx.files.scan_again(&transaction, tenant, rig.file).await.unwrap().unwrap();
            transaction.commit().await.unwrap();
            rig.answer(Some(infected()));
            rig.run_last().await;
            assert_eq!(rig.open("1").await, "files.infected");
            rig.lose().await;
            rig.answer(None);
            rig.rescan(SCAN_INFECTED).await;
            assert_eq!(rig.open("1").await, "files.scan_pending");
            rig.script.go.notify_one();
        });
        ran.unwrap();
        assert_eq!(rig.open("1").await, "files.scan_pending");
        rig.answer(Some(infected()));
        rig.run_last().await;
        assert_eq!(rig.open("1").await, "files.infected");
    })
    .await
    .unwrap();
}

/// Hai khách ở cùng một database giữ hai dòng chứng cứ cùng ID (chép lúc tách, rồi dời về một chỗ), rơi đúng vào ranh giới một trang của
/// lượt dọn: không dòng nào bị sót. Khách ở đây không có trong sổ, nên mỗi dòng lượt dọn thấy được đếm là một dòng lỗi.
#[tokio::test]
async fn luot_don_khong_sot_dong_cung_id_o_ranh_gioi_trang() {
    TestDatabase::run(async |test| {
        let rig = Rig::new(test, None).await;
        rig.hold("1").await;
        let model = rig.evidence().await.remove(0);
        let all = autoxide_testkit::all_tenants(&rig.fx.database);
        let write = all.begin_write().await.unwrap();
        write.delete::<EvidenceRow>().filter(EvidenceRow::ID.eq(model.id)).exec().await.unwrap();
        let ids: Vec<Uuid> = (0..super::super::SWEEP_BATCH).map(|_| Uuid::now_v7()).collect();
        let (one, two) = (TenantId::from_uuid(Uuid::now_v7()), TenantId::from_uuid(Uuid::now_v7()));
        let now = Timestamp::now();
        let row = |tenant: TenantId, id: Uuid| EvidenceRow {
            tenant_id: TenantKey::new(tenant),
            id,
            file_id: Uuid::now_v7(),
            scan_id: None,
            created_at: now - Duration::from_days(9),
            held_until: Some(now - Duration::from_days(1)),
            ..model.clone()
        };
        let last = *ids.last().unwrap();
        let rows = ids.iter().map(|id| row(one, *id)).chain([row(two, last)]);
        write.insert_many(rows).exec().await.unwrap();
        write.commit().await.unwrap();

        let tenants = crate::testing::tenants(&rig.fx.database);
        let seen = super::super::SWEEP_BATCH + 1;
        let swept = rig.fx.files.sweep_unscanned(&tenants, &all, now).await.unwrap();
        assert_eq!((swept.done, swept.failed), (0, seen));
        let swept = rig.fx.files.sweep_evidence(&tenants, &all, now).await.unwrap();
        assert_eq!((swept.done, swept.failed), (0, seen));
    })
    .await
    .unwrap();
}
