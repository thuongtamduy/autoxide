//! Thứ tự các lần quét chứng cứ: kết quả sạch chỉ mở bản đang chờ đúng lần quét đó, lệnh quét lại luôn có job mới, và không gì chờ mãi khi
//! máy chủ đã gỡ máy quét.

use super::*;
use autoxide_kernel::unstable::storage::Storage as _;

use crate::entity::{FileRow, SCAN_UNSCANNED};
use crate::scan::merge::{Known, agree};
use crate::service::FileService;

const WAITS: &str = "files.scan_pending";

impl Rig {
    /// Worker đã chạy xong mọi job quét đang có.
    async fn finish_jobs(&self) {
        let all = autoxide_testkit::all_tenants(&self.fx.database);
        let write = all.begin_write().await.unwrap();
        let sql = format!("DELETE FROM files_jobs WHERE kind = '{SCAN_FILE}'");
        write.sql(&sql).execute().await.unwrap();
        write.commit().await.unwrap();
    }

    /// File gốc đã mất, hai bản giữ: `clean` sạch, `waiting` chờ quét. Trả lần quét mà `waiting` chờ.
    async fn two_copies(test: &TestDatabase) -> (Self, Uuid) {
        let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
        rig.run_last().await;
        rig.finish_jobs().await;
        rig.hold("clean").await;
        rig.rescan(SCAN_CLEAN).await;
        rig.hold("waiting").await;
        rig.lose().await;
        assert_eq!(rig.both().await, ["open", WAITS]);
        let scan = *rig.queued().await.last().unwrap();
        (rig, scan)
    }

    async fn both(&self) -> [String; 2] {
        [self.open("clean").await, self.open("waiting").await]
    }

    /// Lượt dọn mỗi giờ của máy chủ chạy `files`, lúc `now`.
    async fn sweep(&self, files: &FileService, now: Timestamp) {
        let tenants = crate::testing::tenants(&self.fx.database);
        let all = autoxide_testkit::all_tenants(&self.fx.database);
        files.sweep_uploads(&tenants, all, now).await.unwrap();
    }

    async fn file_status(&self) -> Option<String> {
        let read = self.fx.tenant.db().read_latest();
        let file = read.find::<FileRow>().with_deleted().filter(FileRow::ID.eq(self.file));
        file.one().await.unwrap().map(|file| file.scan_status)
    }

    /// Đặt trạng thái của mọi bản giữ, và của file nếu còn dòng.
    async fn set(&self, held: &str, file: &str) {
        let write = self.fx.tenant.db().begin_write().await.unwrap();
        let rows = write.update::<EvidenceRow>().set(EvidenceRow::SCAN_STATUS, held.to_owned());
        rows.filter(EvidenceRow::FILE_ID.eq(self.file)).exec().await.unwrap();
        let row = write.update::<FileRow>().with_deleted();
        let row = row.set(FileRow::SCAN_STATUS, file.to_owned());
        row.filter(FileRow::ID.eq(self.file)).exec().await.unwrap();
        write.commit().await.unwrap();
    }

    /// Gộp vào khách này một khách biết `status` về file.
    async fn merge_known(&self, status: &str) {
        let write = self.fx.tenant.db().begin_write().await.unwrap();
        let known = Known {
            file: self.file,
            status: status.to_owned(),
            scan: Some(Uuid::now_v7()),
            threat: None,
            scanned_at: None,
        };
        agree(&write, vec![known]).await.unwrap();
        crate::evidence::await_new_scans(&write).await.unwrap();
        write.commit().await.unwrap();
    }

    /// Máy chủ khác trên cùng database, không có máy quét.
    async fn without_scanner(&self, test: &TestDatabase) -> Arc<FileService> {
        let storage = Arc::new(MemoryStorage::new());
        let limits = crate::testing::no_limits();
        let files = crate::testing::service_on(test, limits, storage).await.0;
        assert!(files.scanning.is_none());
        files
    }
}

/// Lần quét chậm bắt đầu sau khi file mất, trả "sạch" sau khi một lần quét khác báo nhiễm và nhân sự yêu cầu quét lại: không mở bản nào, kể cả
/// khi lần quét lại rồi bỏ cuộc.
#[tokio::test]
async fn sach_ve_muon_khong_mo_ban_da_duoc_yeu_cau_quet_lai() {
    for gave_up in [true, false] {
        TestDatabase::run(async |test| {
            let (rig, slow) = Rig::two_copies(test).await;
            *rig.script.hold.lock().unwrap() = Some(ScanVerdict::Clean);
            let (ran, ()) = tokio::join!(rig.run(slow), async {
                rig.script.waiting.notified().await;
                rig.answer(Some(infected()));
                rig.rescan(SCAN_CLEAN).await;
                rig.run_last().await;
                assert_eq!(rig.both().await, ["files.infected", "files.infected"]);
                rig.finish_jobs().await;
                rig.rescan(SCAN_INFECTED).await;
                rig.script.go.notify_one();
            });
            ran.unwrap();
            assert_eq!(rig.both().await, [WAITS, WAITS], "the late clean result opens nothing");
            let end = if gave_up {
                rig.answer(None);
                let (handler, context) = rig.job(*rig.queued().await.last().unwrap());
                assert!(handler.run(&context).await.is_err());
                handler.gave_up(&context, "down").await;
                "files.scan_failed"
            } else {
                rig.run_last().await;
                "files.infected"
            };
            assert_eq!(rig.both().await, [end, end]);
        })
        .await
        .unwrap();
    }
}

/// Job quét chứng cứ đang chạy thì lệnh quét lại vẫn xếp job của mình, và chỉ kết quả của job đó mở bản giữ.
#[tokio::test]
async fn lenh_quet_lai_luon_co_job_moi() {
    TestDatabase::run(async |test| {
        let (rig, first) = Rig::two_copies(test).await;
        rig.rescan(SCAN_CLEAN).await;
        let running = *rig.queued().await.last().unwrap();
        assert_ne!(running, first);
        *rig.script.hold.lock().unwrap() = Some(ScanVerdict::Clean);
        let (ran, ()) = tokio::join!(rig.run(running), async {
            rig.script.waiting.notified().await;
            rig.answer(Some(infected()));
            rig.run(first).await.unwrap();
            assert_eq!(rig.both().await, ["files.infected", "files.infected"]);
            let before = rig.queued().await;
            rig.rescan(SCAN_INFECTED).await;
            let after = rig.queued().await;
            assert_eq!(after.len(), before.len() + 1, "the rescan has a job of its own");
            rig.script.go.notify_one();
        });
        ran.unwrap();
        assert_eq!(rig.both().await, [WAITS, WAITS], "only the new scan may open them");
        rig.answer(Some(ScanVerdict::Clean));
        rig.run_last().await;
        assert_eq!(rig.both().await, ["open", "open"]);
    })
    .await
    .unwrap();
}

/// File được yêu cầu quét lại rồi mới mất: chứng cứ chờ lần quét mới của file, kết quả và việc bỏ cuộc của lần cũ không động tới nó.
#[tokio::test]
async fn chung_cu_cho_lan_quet_moi_nhat_cua_file() {
    TestDatabase::run(async |test| {
        let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
        rig.hold("1").await;
        let old = rig.queued().await[0];
        let tenant = &rig.fx.tenant;
        let transaction = tenant.db().begin_write().await.unwrap();
        rig.fx.files.scan_again(&transaction, tenant, rig.file).await.unwrap().unwrap();
        transaction.commit().await.unwrap();
        rig.lose().await;
        rig.run(old).await.unwrap();
        assert_eq!(rig.open("1").await, WAITS, "a result of the scan before");
        let (handler, context) = rig.job(old);
        handler.gave_up(&context, "down").await;
        assert_eq!(rig.open("1").await, WAITS, "the scan before gave up");
        rig.run_last().await;
        assert_eq!(rig.open("1").await, "open");
    })
    .await
    .unwrap();
}

/// File mất giữa lúc đang quét, không ai yêu cầu quét lại: kết quả của lần đó là của chứng cứ, không phải quét thêm.
#[tokio::test]
async fn file_mat_giua_luc_quet_thi_chung_cu_nhan_ket_qua() {
    TestDatabase::run(async |test| {
        let rig = Rig::new(test, None).await;
        rig.hold("1").await;
        let scan = rig.queued().await[0];
        *rig.script.hold.lock().unwrap() = Some(ScanVerdict::Clean);
        let (ran, ()) = tokio::join!(rig.run(scan), async {
            rig.script.waiting.notified().await;
            rig.lose().await;
            rig.script.go.notify_one();
        });
        ran.unwrap();
        assert_eq!(rig.open("1").await, "open");
        assert_eq!(rig.queued().await, [scan]);
    })
    .await
    .unwrap();
}

/// Kết quả sạch của đúng lần quét đang chờ và kết quả nhiễm của một lần khác ghi cùng lúc: luôn bị chặn.
#[tokio::test]
async fn sach_va_nhiem_ghi_cung_luc_thi_nhiem_thang() {
    TestDatabase::run(async |test| {
        let (rig, _) = Rig::two_copies(test).await;
        rig.set(SCAN_INFECTED, SCAN_INFECTED).await;
        rig.answer(Some(infected()));
        for _ in 0..20 {
            rig.finish_jobs().await;
            rig.rescan(SCAN_INFECTED).await;
            assert_eq!(rig.both().await, [WAITS, WAITS]);
            let awaited = *rig.queued().await.last().unwrap();
            *rig.script.hold.lock().unwrap() = Some(ScanVerdict::Clean);
            let (clean, virus) = tokio::join!(rig.run(awaited), async {
                rig.script.waiting.notified().await;
                rig.script.go.notify_one();
                rig.run(Uuid::now_v7()).await
            });
            clean.unwrap();
            virus.unwrap();
            assert_eq!(rig.both().await, ["files.infected", "files.infected"]);
        }
    })
    .await
    .unwrap();
}

/// Gộp khách đóng file khi hai bên biết khác nhau, mà máy chủ đã gỡ máy quét: file được xếp quét như file thường nên thành `scan_failed`, dù
/// job bỏ cuộc hay mất; có lại máy quét thì quét lại được.
#[tokio::test]
async fn khong_co_may_quet_thi_file_dong_luc_gop_khong_cho_mai() {
    for (here, job_lost) in [(SCAN_FAILED, false), (SCAN_FAILED, true), (SCAN_CLEAN, false)] {
        TestDatabase::run(async |test| {
            let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
            rig.hold("1").await;
            rig.set(here, here).await;
            rig.finish_jobs().await;
            rig.merge_known(SCAN_PENDING).await;
            assert_eq!(rig.file_status().await.as_deref(), Some(SCAN_PENDING));

            let bare = rig.without_scanner(test).await;
            let now = Timestamp::now();
            rig.sweep(&bare, now).await;
            let queued = rig.queued().await;
            assert_eq!(queued.len(), 1, "{here}: the sweep asks for a scan");
            if job_lost {
                rig.finish_jobs().await;
                rig.sweep(&bare, now + Duration::from_hours(48)).await;
            } else {
                let (_, context) = rig.job(queued[0]);
                let handler = ScanFile { service: bare };
                assert!(handler.run(&context).await.is_err());
                handler.gave_up(&context, "no scanner").await;
            }
            assert_eq!(rig.file_status().await.as_deref(), Some(SCAN_FAILED), "{here}");
            assert_eq!(rig.open("1").await, "files.scan_failed");

            rig.finish_jobs().await;
            rig.fx.files.rescan(&rig.fx.tenant, &rig.boss, rig.file).await.unwrap();
            rig.run_last().await;
            assert_eq!(rig.file_status().await.as_deref(), Some(SCAN_CLEAN));
            assert_eq!(rig.open("1").await, "open");
        })
        .await
        .unwrap();
    }
}

/// Bản giữ chờ quét của một file đang mở, máy chủ đã gỡ máy quét: bản giữ thành `scan_failed`, file không bị đóng. Có lại máy quét thì lượt
/// dọn xếp quét lại và bản giữ mở được.
#[tokio::test]
async fn khong_co_may_quet_thi_ban_giu_khong_cho_mai_va_khong_dong_file() {
    TestDatabase::run(async |test| {
        let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
        rig.hold("1").await;
        rig.set(SCAN_PENDING, SCAN_CLEAN).await;
        rig.finish_jobs().await;
        let bare = rig.without_scanner(test).await;
        for _ in 0..2 {
            rig.sweep(&bare, Timestamp::now()).await;
            assert_eq!(rig.open("1").await, "files.scan_failed");
            assert_eq!(rig.file_status().await.as_deref(), Some(SCAN_CLEAN));
            assert!(rig.queued().await.is_empty());
        }
        rig.sweep(&rig.fx.files, Timestamp::now()).await;
        rig.run_last().await;
        assert_eq!(rig.open("1").await, "open");
    })
    .await
    .unwrap();
}

/// Kết quả sạch của lần quét xin trước lượt gộp, về sau lượt gộp: không mở bản chờ quét hay quét hỏng, vì khách kia có thể đã biết nhiễm rồi
/// mới yêu cầu quét lại.
#[tokio::test]
async fn sach_cua_lan_quet_truoc_luot_gop_khong_mo_ban_nao() {
    for (held, known) in [(SCAN_PENDING, SCAN_FAILED), (SCAN_FAILED, SCAN_FAILED)] {
        TestDatabase::run(async |test| {
            let (rig, before) = Rig::two_copies(test).await;
            rig.set(held, held).await;
            rig.merge_known(known).await;
            rig.run(before).await.unwrap();
            for row in rig.evidence().await {
                assert_eq!(row.scan_status, held, "{held} and {known}");
            }
        })
        .await
        .unwrap();
    }
}

const ALL: [&str; 5] = [SCAN_CLEAN, SCAN_INFECTED, SCAN_PENDING, SCAN_FAILED, SCAN_UNSCANNED];

/// Gộp khách, mọi tổ hợp của dòng file ở khách nhận (kể cả đã mất), bản giữ và điều khách kia biết: có bên báo nhiễm thì mọi bản đóng hẳn; có
/// bên chưa rõ thì không bản nào mở trước một lần quét mới, và lần đó tới ngay ở lượt dọn kế; mọi bên đều quét hỏng thì để người quản lý.
#[tokio::test]
async fn moi_to_hop_luc_gop() {
    for there in [true, false] {
        TestDatabase::run(async |test| {
            let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
            rig.hold("1").await;
            if !there {
                rig.lose().await;
            }
            let files = if there { &ALL[..] } else { &[""][..] };
            let every = files.iter().flat_map(|file| ALL.map(|held| (*file, held)));
            for (file, held, known) in
                every.flat_map(|(file, held)| ALL.map(|known| (file, held, known)))
            {
                rig.finish_jobs().await;
                rig.set(held, file).await;
                if file == SCAN_PENDING {
                    // File đang chờ thì có job của lần quét đó.
                    let (files, tenant) = (&rig.fx.files, &rig.fx.tenant);
                    let write = tenant.db().begin_write().await.unwrap();
                    files.scan_again(&write, tenant, rig.file).await.unwrap().unwrap();
                    write.commit().await.unwrap();
                }
                rig.merge_known(known).await;
                let mut states = vec![held, known];
                states.extend(there.then_some(file));
                let any = |wanted: &[&str]| states.iter().any(|state| wanted.contains(state));
                let now = async || {
                    let mut now = vec![rig.evidence().await[0].scan_status.clone()];
                    now.extend(rig.file_status().await);
                    now
                };
                let all = |now: &[String], wanted: &[&str]| {
                    now.iter().all(|state| wanted.contains(&state.as_str()))
                };
                let (open, unresolved) =
                    ([SCAN_CLEAN, SCAN_UNSCANNED], [SCAN_PENDING, SCAN_FAILED]);
                let context = format!("file {file:?}, held {held}, known {known}");
                let merged = now().await;
                let expected = if any(&[SCAN_INFECTED]) {
                    &[SCAN_INFECTED][..]
                } else if any(&unresolved) {
                    &unresolved[..]
                } else {
                    &open[..]
                };
                assert!(all(&merged, expected), "{context}, just merged: {merged:?}");
                rig.sweep(&rig.fx.files, Timestamp::now()).await;
                for scan in rig.queued().await {
                    rig.run(scan).await.unwrap();
                }
                let end = now().await;
                let expected = if any(&[SCAN_INFECTED]) {
                    &[SCAN_INFECTED][..]
                } else if states.iter().all(|state| *state == SCAN_FAILED) {
                    &[SCAN_FAILED][..]
                } else {
                    &open[..]
                };
                assert!(all(&end, expected), "{context}, after the sweep: {end:?}");
            }
        })
        .await
        .unwrap();
    }
}

/// File bị báo nhiễm rồi xoá hẳn trong lúc `hold` đang chép nó: bản mới cũng bị chặn như bản cũ, kể cả khi máy chủ ghi nó không có máy quét.
#[tokio::test]
async fn ban_moi_cua_file_da_mat_theo_ban_da_giu() {
    for (known, answer) in [(SCAN_INFECTED, "files.infected"), (SCAN_PENDING, WAITS)] {
        TestDatabase::run(async |test| {
            let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
            rig.hold("old").await;
            rig.run_last().await;
            let tenant = &rig.fx.tenant;
            let read = tenant.db().read_latest();
            let row = read.find::<FileRow>().filter(FileRow::ID.eq(rig.file)).one().await;
            let row = row.unwrap().unwrap();
            let bare = rig.without_scanner(test).await;
            let mut copies = Vec::new();
            for case in ["new", "bare"] {
                let case = RecordKey::new("blog.case", case).unwrap();
                let copy = rig.fx.files.copy_content(tenant, &row, &case).await.unwrap();
                copies.push((case, copy));
            }
            rig.set(known, known).await;
            rig.lose().await;
            for ((case, copy), files) in copies.into_iter().zip([&rig.fx.files, &bare]) {
                assert_eq!(copy.as_ref().unwrap().scan_status, SCAN_CLEAN);
                let save =
                    files.save_evidence(tenant, Actor::system(), (rig.file, &case), copy, None);
                assert!(save.await.unwrap());
            }
            assert_eq!([rig.open("new").await, rig.open("bare").await], [answer, answer]);
        })
        .await
        .unwrap();
    }
}

/// Quét lại hàng loạt trong lúc bỏ giữ cùng hồ sơ: không lệnh nào hỏng, và không còn bản nào.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quet_lai_hang_loat_dua_voi_bo_giu() {
    TestDatabase::run(async |test| {
        let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
        rig.hold("x").await;
        rig.lose().await;
        let read = rig.fx.tenant.db().read_latest();
        let model = read.find::<EvidenceRow>().one().await.unwrap().unwrap();
        let case = RecordKey::new("blog.case", "big").unwrap();
        for _ in 0..20 {
            // ID của bản giữ và của file ngược thứ tự nhau.
            let files: Vec<Uuid> = (0..60).map(|_| Uuid::now_v7()).collect();
            let ids: Vec<Uuid> = files.iter().rev().copied().collect();
            let rows = ids.into_iter().zip(files).map(|(id, file_id)| EvidenceRow {
                id,
                file_id,
                record: case.as_str().to_owned(),
                scan_status: SCAN_INFECTED.to_owned(),
                scan_id: None,
                ..model.clone()
            });
            let write = rig.fx.tenant.db().begin_write().await.unwrap();
            write.insert_many(rows).exec().await.unwrap();
            write.commit().await.unwrap();
            let (files, blog) = (rig.fx.files.clone(), rig.fx.blog.clone());
            let (one, two, held) = (rig.fx.tenant.clone(), rig.fx.tenant.clone(), case.clone());
            let status = SCAN_INFECTED.to_owned();
            let job = crate::scan::bulk::RescanFilesJob { status, after: None, evidence: true };
            let bulk = tokio::spawn(async move { files.rescan_batch(&one, &job).await });
            let release = tokio::spawn(async move {
                blog.release_evidence(&two, Actor::system(), &held, Which::All).await
            });
            bulk.await.unwrap().unwrap();
            release.await.unwrap().unwrap();
            let held = read.find::<EvidenceRow>();
            assert_eq!(
                held.filter(EvidenceRow::RECORD.eq("blog.case:big".to_owned()))
                    .count()
                    .await
                    .unwrap(),
                0
            );
        }
    })
    .await
    .unwrap();
}

/// Hai bên cùng chờ quét, mỗi bên một lần khác nhau: kết quả sạch của lần nào đang chờ cũng không mở file, vì bên kia có thể đã báo nhiễm rồi mới
/// xin quét lại. Job của lần cũ xếp một lần quét mới, và lần đó mới tính.
#[tokio::test]
async fn hai_ben_cho_hai_lan_quet_thi_quet_lai() {
    TestDatabase::run(async |test| {
        let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
        rig.hold("old").await;
        let first = rig.queued().await[0];
        rig.merge_known(SCAN_PENDING).await;
        rig.run(first).await.unwrap();
        assert_eq!(rig.open("old").await, WAITS);
        assert_eq!(rig.file_status().await.as_deref(), Some(SCAN_PENDING));
        assert!(*rig.queued().await.last().unwrap() > first);
        rig.run_last().await;
        assert_eq!(rig.open("old").await, "open");
        assert_eq!(rig.file_status().await.as_deref(), Some(SCAN_CLEAN));
    })
    .await
    .unwrap();
}

/// Khách bị gộp mang tới file còn chờ một lần quét xin từ trước, khách nhận chỉ còn bản giữ chưa rõ kết quả: kết quả sạch của lần cũ không mở
/// gì, vì bản giữ có thể đã bị báo nhiễm sau khi lần đó được xin. Job của lần cũ xếp một lần quét mới, và lần đó mới tính.
#[tokio::test]
async fn lan_quet_cu_cua_file_vua_gop_khong_mo_ban_giu_chua_ro() {
    TestDatabase::run(async |test| {
        let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
        rig.hold("old").await;
        let first = rig.queued().await[0];
        let read = rig.fx.tenant.db().read_latest();
        let came = read.find::<FileRow>().one().await.unwrap().unwrap();
        assert_eq!((came.scan_status.as_str(), came.scan_id), (SCAN_PENDING, Some(first)));
        rig.answer(Some(infected()));
        rig.run(first).await.unwrap();
        rig.lose().await;
        for unclear in [SCAN_PENDING, SCAN_FAILED] {
            let write = rig.fx.tenant.db().begin_write().await.unwrap();
            let held = write.update::<EvidenceRow>();
            let held = held.set(EvidenceRow::SCAN_STATUS, unclear.to_owned());
            held.set(EvidenceRow::SCAN_ID, Some(Uuid::now_v7())).exec().await.unwrap();
            write.delete::<FileRow>().filter(FileRow::ID.eq(rig.file)).exec().await.unwrap();
            write.insert(came.clone()).exec().await.unwrap();
            agree(&write, vec![Known::of_file(&came)]).await.unwrap();
            crate::evidence::await_new_scans(&write).await.unwrap();
            write.commit().await.unwrap();
            let content = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"x"))]);
            let store = rig.fx.files.store(&rig.fx.tenant);
            store.put(&came.storage_key(), Box::pin(content)).await.unwrap();
            rig.answer(Some(ScanVerdict::Clean));
            rig.run(first).await.unwrap();
            assert_eq!(rig.open("old").await, WAITS, "{unclear}");
            assert_eq!(rig.file_status().await.as_deref(), Some(SCAN_PENDING), "{unclear}");
            rig.run_last().await;
            assert_eq!(rig.open("old").await, "open", "{unclear}");
        }
    })
    .await
    .unwrap();
}

/// Mọi lệnh sửa nhiều bản giữ của một file, trong lúc lệnh khác đang khoá chính các bản đó theo ID: lệnh tới sau chờ ở bản đầu tiên chứ không cầm sẵn
/// bản khác, nên không khoá chéo nhau.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moi_lenh_khoa_chung_cu_theo_id() {
    for command in ["verdict", "verdict alone", "new scan", "settle", "erase"] {
        TestDatabase::run(async |test| locks_in_order(test, command).await).await.unwrap();
    }
}

async fn locks_in_order(test: &TestDatabase, command: &'static str) {
    let rig = Rig::new(test, Some(infected())).await;
    rig.hold("x").await;
    let scan = rig.queued().await[0];
    let read = rig.fx.tenant.db().read_latest();
    let model = read.find::<EvidenceRow>().one().await.unwrap().unwrap();
    let person = Uuid::now_v7();
    // Dòng nằm trong bảng ngược thứ tự ID.
    let ids: Vec<Uuid> = (0..8).map(|_| Uuid::now_v7()).collect();
    let record = format!("blog.person:{person}");
    let rows = ids.iter().rev();
    let rows = rows.map(|id| EvidenceRow { id: *id, record: record.clone(), ..model.clone() });
    let write = rig.fx.tenant.db().begin_write().await.unwrap();
    write.insert_many(rows).exec().await.unwrap();
    write.commit().await.unwrap();
    if ["verdict alone", "settle"].contains(&command) {
        rig.lose().await;
    }
    // Biết bảng nhỏ thì Postgres đọc thẳng bảng, theo thứ tự các dòng nằm trong đó.
    let write = autoxide_testkit::all_tenants(&rig.fx.database).begin_write().await.unwrap();
    write.sql("ANALYZE files_evidence").execute().await.unwrap();
    write.commit().await.unwrap();
    let first = rig.fx.tenant.db().begin_write().await.unwrap();
    let lowest = first.find::<EvidenceRow>().filter(EvidenceRow::ID.eq(ids[0]));
    lowest.for_update().one().await.unwrap().unwrap();
    let (handler, context) = rig.job(scan);
    let (files, tenant, file) = (rig.fx.files.clone(), rig.fx.tenant.clone(), rig.file);
    let second = tokio::spawn(async move {
        match command {
            "verdict" => return handler.run(&context).await,
            "settle" => {
                let late = Timestamp::now() + Duration::from_hours(48);
                assert!(files.settle_waiting(&tenant, file, late).await?);
                return Ok(());
            }
            "erase" => {
                let store = files.store(&tenant);
                return crate::evidence::erase_about(&tenant, &store, None, person).await;
            }
            _ => {}
        }
        let write = tenant.db().begin_write().await?;
        if command == "new scan" {
            crate::evidence::await_scan(&write, file, Uuid::now_v7()).await?;
        } else {
            crate::evidence::scanned_alone(&write, file, scan, SCAN_CLEAN).await?;
        }
        write.commit().await
    });
    // Cho lệnh kia kịp tới chỗ chờ khoá; chưa tới thì bài này chỉ dễ hơn.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let all = first.find::<EvidenceRow>().filter(EvidenceRow::ID.is_in(ids.clone()));
    assert_eq!(all.for_update().all().await.unwrap().len(), ids.len(), "{command}");
    first.commit().await.unwrap();
    second.await.unwrap().unwrap();
    let left = read.find::<EvidenceRow>().all().await.unwrap();
    assert_eq!(left.len(), if command == "erase" { 1 } else { ids.len() + 1 }, "{command}");
    let changed = |row: &EvidenceRow| match command {
        "verdict" => row.scan_status == SCAN_INFECTED,
        "verdict alone" => row.scan_status == SCAN_CLEAN,
        "new scan" | "settle" => row.scan_id != Some(scan),
        _ => row.record != record,
    };
    assert!(left.iter().all(changed), "{command}: {left:?}");
}

/// Gộp khách: bản giữ hai bên cùng có theo ngày giữ lâu hơn, dù ngày đó ở bên nào; một bên giữ không thời hạn thì không thời hạn.
#[tokio::test]
async fn gop_giu_theo_ngay_lau_hon() {
    TestDatabase::run(async |test| {
        let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
        rig.hold("x").await;
        let day = |day: i64| Some(Timestamp::from_unix_seconds(day * 86_400).unwrap());
        for (mine, theirs, kept) in [
            (day(40_000), day(50_000), day(50_000)),
            (day(50_000), day(40_000), day(50_000)),
            (None, day(40_000), None),
            (day(40_000), None, None),
        ] {
            let write = rig.fx.tenant.db().begin_write().await.unwrap();
            let held = write.update::<EvidenceRow>().set(EvidenceRow::HELD_UNTIL, mine);
            held.exec().await.unwrap();
            let row = write.find::<EvidenceRow>().one().await.unwrap().unwrap();
            let came = EvidenceRow { held_until: theirs, ..row };
            crate::evidence::merge(&write, &[came]).await.unwrap();
            write.commit().await.unwrap();
            assert_eq!(rig.evidence().await[0].held_until, kept, "{mine:?} {theirs:?}");
        }
    })
    .await
    .unwrap();
}

/// Hai khách tách ra, mỗi bên giữ cùng file cho cùng hồ sơ, rồi gộp lại: có hai dòng. Module đặt lại ngày giữ bằng đúng ngày của một dòng thì dòng kia vẫn
/// phải theo.
#[tokio::test]
async fn dat_lai_ngay_giu_toi_moi_dong_cua_ho_so() {
    // Dòng đã đúng ngày đứng đầu, giữa, hay cuối theo thứ tự đọc.
    for right in 0..3 {
        TestDatabase::run(async |test| {
            let rig = Rig::new(test, Some(ScanVerdict::Clean)).await;
            rig.hold("x").await;
            let soon = Timestamp::now() + Duration::from_days(30);
            let soon = Timestamp::from_unix_seconds(soon.as_unix_seconds()).unwrap();
            let write = rig.fx.tenant.db().begin_write().await.unwrap();
            let row = write.find::<EvidenceRow>().one().await.unwrap().unwrap();
            for id in [Uuid::from_u128(1), Uuid::max()] {
                write.insert(EvidenceRow { id, ..row.clone() }).exec().await.unwrap();
            }
            let right = [Uuid::from_u128(1), row.id, Uuid::max()][right];
            let set = write.update::<EvidenceRow>().set(EvidenceRow::HELD_UNTIL, Some(soon));
            set.filter(EvidenceRow::ID.eq(right)).exec().await.unwrap();
            write.commit().await.unwrap();
            let (case, post) = (RecordKey::new("blog.case", "x").unwrap(), article("1"));
            let (blog, tenant) = (&rig.fx.blog, &rig.fx.tenant);
            let again =
                blog.hold_evidence(tenant, Actor::system(), &post, Which::All, &case, Some(soon));
            again.await.unwrap();
            let dates: Vec<_> =
                rig.evidence().await.into_iter().map(|row| row.held_until).collect();
            assert_eq!(dates, [Some(soon); 3]);
        })
        .await
        .unwrap();
    }
}
