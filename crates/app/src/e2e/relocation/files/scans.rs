//! Kết quả quét virus khi tách / gộp: một bên biết nhiễm thì mọi bản bị chặn, chứng cứ chờ quét theo file vừa sang, và lượt dọn không động
//! vào khách đang dời.

use autoxide_files::api::{ScanError, ScanVerdict, Scanner};
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::time::Duration;

use super::held::{evidence, merge_into_north, split_apart};
use super::*;

/// Khách `tenant`: mọi dòng của `table` mang kết quả quét `infected`.
async fn mark_infected(tenant: &TenantContext, table: &str) {
    let update = Query::update()
        .table(Alias::new(table))
        .value(Alias::new("scan_status"), "infected")
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .to_owned();
    tenant.database().write().execute(&update).await.unwrap();
}

/// File gốc của khách `tenant` bị xoá hẳn, chỉ còn bản giữ.
async fn lose_files(tenant: &TenantContext) {
    for table in ["files_attachments", "files_file"] {
        let delete = Query::delete()
            .from_table(Alias::new(table))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .to_owned();
        tenant.database().write().execute(&delete).await.unwrap();
    }
}

/// Hồ sơ mà mọi bài của khách `a` cùng trỏ tới: lượt tách chép nó, và chứng cứ của nó, sang cả hai bên với cùng ID.
async fn shared_topic(a: &TenantContext) -> RecordKey {
    let (topic, root) = (Uuid::now_v7(), a.id().as_uuid());
    let row = vec![("tenant_id", root.into()), ("id", topic.into()), ("org_id", root.into())];
    one_row::insert(a.database(), "blog_topic", row).await;
    let point = Query::update()
        .table(Alias::new("blog_post"))
        .value(Alias::new("topic_id"), topic)
        .and_where(Expr::col(Alias::new("tenant_id")).eq(root))
        .to_owned();
    a.database().write().execute(&point).await.unwrap();
    RecordKey::new("blog.topic", topic).unwrap()
}

/// Một bên đã biết file nhiễm virus: gộp xong thì mọi bản giữ của file đó bị chặn, dù bên nào biết, dù file gốc còn hay mất, và cả khi hai
/// bên có cùng một dòng chứng cứ (hồ sơ dùng chung, chép lúc tách).
#[tokio::test]
async fn a_virus_known_on_one_side_closes_every_copy_after_a_merge() {
    // Bên nào biết, và bên nào còn file gốc.
    for (at_branch, a_has_file, branch_has_file) in [
        (true, false, false),
        (true, false, true),
        (true, true, false),
        (false, false, false),
        (false, false, true),
    ] {
        TestDatabase::run(async |test| {
            let site = Site::new(test).await;
            let a = site.tenant("a").await;
            let topic = shared_topic(&a).await;
            let file = site.file("proof", &[&site.staying, &site.going]).await;
            let cases = [&site.staying, &site.going, &topic];
            for case in cases {
                let files = site.blog.files();
                let which = Which::Only(&[file]);
                files
                    .hold_evidence(&a, Actor::system(), &site.staying, which, case, None)
                    .await
                    .unwrap();
            }
            site.split().await;
            let north = site.tenant("a-north").await;
            // File gốc còn lại thì chưa ai báo nhiễm, trừ khi chính bên biết còn giữ nó.
            if !a_has_file {
                lose_files(&a).await;
            }
            if !branch_has_file {
                lose_files(&north).await;
            } else if at_branch {
                mark_infected(&north, "files_file").await;
            }
            mark_infected(if at_branch { &north } else { &a }, "files_evidence").await;
            let clean = if at_branch { ("a", &site.staying) } else { ("a-north", &site.going) };
            assert_eq!(evidence(&site, clean.0, clean.1, file).await, Ok("proof".to_owned()));
            site.merge().await;
            for case in cases {
                let opened = evidence(&site, "a", case, file).await;
                let context = format!("{case}, {at_branch}, {a_has_file}, {branch_has_file}");
                assert_eq!(opened, Err("files.infected".to_owned()), "{context}");
            }
            if a_has_file || branch_has_file {
                let content = site.app.get(&format!("/api/v1/files/{file}/content"));
                let answer = site.send(content).await;
                assert_eq!(answer.json()["code"], "files.infected", "{at_branch}");
            }
        })
        .await
        .unwrap();
    }
}

/// Khách nhận chỉ còn bản giữ của file, đã biết nhiễm; nhánh còn file, đang công khai, và không giữ chứng cứ nào: file sang thì bị cách
/// ly. Lý do và lúc quét của nó là của một lần quét sạch hay hỏng, nên không thành lý do cách ly.
#[tokio::test]
async fn a_virus_known_only_by_evidence_closes_the_file_that_comes() {
    for (status, reason) in [("clean", None), ("scan_failed", Some("the scanner refused it"))] {
        TestDatabase::run(async |test| {
            let site = Site::new(test).await;
            let a = site.tenant("a").await;
            let file = site.file("proof", &[&site.staying, &site.going]).await;
            let other = site.file("other", &[&site.going]).await;
            for id in [file, other] {
                site.publish(id).await;
            }
            let (files, which) = (site.blog.files(), Which::Only(&[file]));
            let case = &site.staying;
            files.hold_evidence(&a, Actor::system(), case, which, case, None).await.unwrap();
            site.split().await;
            assert!(site.public_at("a-north", file).await);
            let north = site.tenant("a-north").await;
            let row = Query::update()
                .table(Alias::new("files_file"))
                .value(Alias::new("scan_status"), status)
                .value(Alias::new("scan_threat"), reason)
                .value(Alias::new("scanned_at"), Timestamp::now())
                .and_where(Expr::col(Alias::new("id")).eq(file))
                .to_owned();
            north.database().write().execute(&row).await.unwrap();
            lose_files(&a).await;
            mark_infected(&a, "files_evidence").await;
            site.merge().await;
            assert_eq!(evidence(&site, "a", case, file).await, Err("files.infected".to_owned()));
            assert!(!site.public_at("a", file).await && site.public_at("a", other).await);
            for (id, code) in [(file, json!("files.infected")), (other, Value::Null)] {
                let answer = site.send(site.app.get(&format!("/api/v1/files/{id}/content"))).await;
                let found = if answer.status_code() == 200 {
                    Value::Null
                } else {
                    answer.json()["code"].clone()
                };
                assert_eq!(found, code);
            }
            let shown = site.send(site.app.get(&format!("/api/v1/files/{file}"))).await;
            let shown = &shown.json()["data"];
            let threat = "found in a copy of this file held as evidence";
            assert_eq!(
                (&shown["scan_threat"], &shown["scanned_at"]),
                (&json!(threat), &Value::Null)
            );
        })
        .await
        .unwrap();
    }
}

/// Máy quét trả câu đặt sẵn; `None`: đang hỏng, thử lại sau.
#[derive(Clone)]
struct Script(Arc<Mutex<Option<ScanVerdict>>>);

impl Script {
    fn answers(&self, verdict: Option<ScanVerdict>) {
        *self.0.lock().unwrap() = verdict;
    }

    /// Site có máy quét này, đang trả lời "sạch".
    async fn site(test: &TestDatabase) -> (Site, Script) {
        let script = Script(Arc::new(Mutex::new(Some(ScanVerdict::Clean))));
        (Site::with(test, vec![Box::new(script.clone())]).await, script)
    }
}

impl Module for Script {
    fn manifest(&self) -> Manifest {
        Manifest::new("script_scanner", "A scripted virus scanner.").provides::<dyn Scanner>()
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn Scanner>(Arc::new(self.clone()))
    }
}

#[autoxide_kernel::async_trait]
impl Scanner for Script {
    async fn scan(&self, _: ByteStream) -> Result<ScanVerdict, ScanError> {
        let answer = self.0.lock().unwrap().clone();
        answer.ok_or_else(|| ScanError::Retry(Error::internal("the scanner is down")))
    }

    async fn ping(&self) -> Result<(), Error> {
        Ok(())
    }

    fn describe(&self) -> String {
        "script".to_owned()
    }
}

/// `hours` giờ trôi qua, job và lượt dọn chạy như lúc thật.
async fn pass(site: &Site, test: &TestDatabase, hours: usize) {
    for _ in 0..hours {
        test.clock().advance(Duration::from_hours(1));
        settle(&site.app).await;
    }
}

/// Job mà `POST /api/v1/files/scan` xếp cho một trạng thái: tài khoản của các bài này thuộc khách `a`, không gọi REST ở khách khác được.
#[derive(serde::Serialize, serde::Deserialize)]
struct Rescan {
    status: String,
    after: Option<Uuid>,
}

impl Job for Rescan {
    const KIND: &'static str = "files.rescan_files";
}

/// Khách `slug` quét lại mọi thứ mang `status`.
async fn rescan(site: &Site, slug: &str, status: &str) {
    let tenant = site.tenant(slug).await;
    let job = Rescan { status: status.to_owned(), after: None };
    let transaction = tenant.db().begin_write().await.unwrap();
    let queue = JobQueue::new("files");
    queue.enqueue(&transaction, &tenant, &job, EnqueueOptions::default()).await.unwrap();
    transaction.commit().await.unwrap();
    settle(&site.app).await;
}

/// Người quản lý của khách `slug` tải file: `open`, hay mã lỗi.
async fn download(site: &Site, slug: &str, file: Uuid) -> String {
    let tenant = site.tenant(slug).await;
    let boss = Principal::with_all_permissions(OWNER).in_tenant(tenant.id());
    let files = site.app.api::<dyn autoxide_files::api::Files>().unwrap();
    match files.open(&tenant, &boss, file).await {
        Ok(_) => "open".to_owned(),
        Err(error) => error.code().to_owned(),
    }
}

fn virus() -> Option<ScanVerdict> {
    Some(ScanVerdict::Infected("Eicar".to_owned()))
}

/// Khách `slug` quét ra virus, rồi được yêu cầu quét lại lúc máy quét hỏng: kết quả cũ không còn ghi ở đâu. `gave_up`: job đã hết lượt thử;
/// không thì nó đang chờ thử lại, chưa tới hạn trong lúc gộp.
async fn forget_the_virus(
    site: &Site,
    test: &TestDatabase,
    scanner: &Script,
    slug: &str,
    gave_up: bool,
) {
    scanner.answers(virus());
    rescan(site, slug, "clean").await;
    scanner.answers(None);
    rescan(site, slug, "infected").await;
    let tenant = site.tenant(slug).await;
    let (database, id) = (tenant.database(), tenant.id().as_uuid());
    let waits = async || {
        let mut found = Vec::new();
        for table in ["files_file", "files_evidence"] {
            found.extend(one_row::values::<String>(database, table, "scan_status", id).await);
        }
        assert!(!found.contains(&"infected".to_owned()), "{found:?}");
        found.contains(&"pending_scan".to_owned())
    };
    assert!(waits().await);
    if gave_up {
        for _ in 0..24 {
            if !waits().await {
                return;
            }
            pass(site, test, 1).await;
        }
        panic!("the scan never gave up");
    }
    let later = Query::update()
        .table(Alias::new("files_jobs"))
        .value(Alias::new("run_at"), Timestamp::now() + Duration::from_mins(30))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(id))
        .and_where(Expr::col(Alias::new("kind")).eq("files.scan_file"))
        .and_where(Expr::col(Alias::new("completed_at")).is_null())
        .to_owned();
    database.write().execute(&later).await.unwrap();
}

/// Tách chép file và hồ sơ dùng chung sang hai khách; một khách quét ra virus rồi đang quét lại (hay quét hỏng), khách kia còn giữ kết quả
/// sạch. Gộp chiều nào thì dòng sạch của khách nhận cũng không thắng: mọi bản đóng ngay, được quét lại và cùng nhận kết quả đó.
async fn an_unresolved_side_closes_the_other(only_evidence: bool) {
    for (knows, receives, gave_up, verdict) in [
        ("a-north", "a", false, virus()),
        ("a-north", "a", true, Some(ScanVerdict::Clean)),
        ("a", "a-north", false, Some(ScanVerdict::Clean)),
        ("a", "a-north", true, virus()),
    ] {
        TestDatabase::run(async |test| {
            let (site, scanner) = Script::site(test).await;
            let a = site.tenant("a").await;
            let topic = shared_topic(&a).await;
            let file = site.file("proof", &[&site.staying, &site.going]).await;
            settle(&site.app).await;
            let mut cases = Vec::new();
            if only_evidence {
                cases.extend([&site.staying, &site.going, &topic]);
            }
            for case in &cases {
                let (files, which) = (site.blog.files(), Which::Only(&[file]));
                let held =
                    files.hold_evidence(&a, Actor::system(), &site.staying, which, case, None);
                held.await.unwrap();
            }
            split_apart(&site).await;
            if only_evidence {
                lose_files(&site.tenant(knows).await).await;
            }
            forget_the_virus(&site, test, &scanner, knows, gave_up).await;
            assert_eq!(download(&site, receives, file).await, "open");
            if receives == "a" {
                site.merge().await;
            } else {
                merge_into_north(&site).await;
            }
            let seen = async || {
                let mut seen = vec![download(&site, receives, file).await];
                for case in &cases {
                    let opened = evidence(&site, receives, case, file).await;
                    seen.push(opened.map_or_else(|code| code, |_| "open".to_owned()));
                }
                seen
            };
            let all = |state: &str| vec![state.to_owned(); cases.len() + 1];
            let context = format!("{knows} into {receives}, gave up: {gave_up}");
            assert_eq!(seen().await, all("files.scan_pending"), "{context}, just merged");
            scanner.answers(verdict.clone());
            pass(&site, test, 2).await;
            let state = if verdict == virus() { "files.infected" } else { "open" };
            assert_eq!(seen().await, all(state), "{context}, scanned");
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn an_unresolved_scan_of_a_shared_file_closes_the_other_copy() {
    an_unresolved_side_closes_the_other(false).await;
}

#[tokio::test]
async fn an_unresolved_scan_of_shared_evidence_closes_every_copy() {
    an_unresolved_side_closes_the_other(true).await;
}

/// Chứng cứ đã bị báo nhiễm, file gốc ở khách khác; được yêu cầu quét lại lúc máy quét hỏng, rồi khách kia, giữ kết quả sạch cũ hơn, gộp
/// vào. Kết quả sạch đó không mở chứng cứ: file vừa sang đóng ngay và được quét lại, cả hai cùng nhận kết quả đó.
#[tokio::test]
async fn an_older_clean_result_never_opens_evidence_found_infected() {
    for (gave_up, verdict) in [(false, virus()), (false, Some(ScanVerdict::Clean)), (true, virus())]
    {
        TestDatabase::run(async |test| {
            let (site, scanner) = Script::site(test).await;
            let (a, case) = (site.tenant("a").await, &site.going);
            let file = site.file("proof", &[&site.staying]).await;
            settle(&site.app).await;
            let (files, which) = (site.blog.files(), Which::Only(&[file]));
            let held = files.hold_evidence(&a, Actor::system(), &site.staying, which, case, None);
            held.await.unwrap();
            split_apart(&site).await;
            forget_the_virus(&site, test, &scanner, "a-north", gave_up).await;
            merge_into_north(&site).await;
            let waits = "files.scan_pending";
            assert_eq!(evidence(&site, "a-north", case, file).await, Err(waits.to_owned()));
            assert_eq!(download(&site, "a-north", file).await, waits);

            scanner.answers(verdict.clone());
            pass(&site, test, 2).await;
            let opened = evidence(&site, "a-north", case, file).await;
            let downloaded = download(&site, "a-north", file).await;
            if verdict == virus() {
                assert_eq!(opened, Err("files.infected".to_owned()));
                assert_eq!(downloaded, "files.infected");
            } else {
                assert_eq!((opened, downloaded.as_str()), (Ok("proof".to_owned()), "open"));
            }
        })
        .await
        .unwrap();
    }
}

/// Khách nhận giữ chứng cứ còn chờ quét riêng (file gốc ở khách kia), job đã mất; file sang ở trạng thái nào thì chứng cứ cũng không
/// chờ mãi: file sạch, chưa từng quét hay quét hỏng thì cả hai được quét, nhiễm thì đóng ngay.
#[tokio::test]
async fn waiting_evidence_is_settled_once_its_file_comes() {
    TestDatabase::run(async |test| {
        let (site, _scanner) = Script::site(test).await;
        let (a, case) = (site.tenant("a").await, &site.going);
        let waits = "files.scan_pending";
        let mut proofs = Vec::new();
        for (status, merged, later) in [
            ("clean", waits, "open"),
            ("unscanned", waits, "open"),
            ("scan_failed", waits, "open"),
            ("infected", "files.infected", "files.infected"),
        ] {
            let file = site.file(status, &[&site.staying]).await;
            let (files, which) = (site.blog.files(), Which::Only(&[file]));
            let held = files.hold_evidence(&a, Actor::system(), &site.staying, which, case, None);
            assert_eq!(held.await.unwrap().held, [file]);
            proofs.push((file, status, merged, later));
        }
        split_apart(&site).await;
        let north = site.tenant("a-north").await;
        let waiting = Query::update()
            .table(Alias::new("files_evidence"))
            .value(Alias::new("scan_status"), "pending_scan")
            .and_where(Expr::col(Alias::new("tenant_id")).eq(north.id().as_uuid()))
            .to_owned();
        north.database().write().execute(&waiting).await.unwrap();
        for (file, status, ..) in &proofs {
            let row = Query::update()
                .table(Alias::new("files_file"))
                .value(Alias::new("scan_status"), *status)
                .and_where(Expr::col(Alias::new("id")).eq(*file))
                .to_owned();
            a.database().write().execute(&row).await.unwrap();
        }
        let state = async |file: Uuid| match evidence(&site, "a-north", case, file).await {
            Ok(_) => "open".to_owned(),
            Err(code) => code,
        };
        merge_into_north(&site).await;
        for (file, status, merged, _) in &proofs {
            assert_eq!(state(*file).await, *merged, "{status}, just merged");
        }
        pass(&site, test, 2).await;
        for (file, status, _, later) in proofs {
            assert_eq!(state(file).await, later, "{status}, after the hourly sweep");
            assert_eq!(download(&site, "a-north", file).await, later, "{status}, the file");
        }
    })
    .await
    .unwrap();
}

/// Lượt dọn mỗi giờ chạy lúc khách đang được tách: không xoá chứng cứ quá hạn, không đánh dấu file chờ quét quá lâu, không xếp job quét
/// chứng cứ, không xoá lượt tải lên đã xong từ lâu, vì dòng thêm hay bớt làm số dòng hai bên lệch nhau. Xong lượt tách thì mọi việc được làm.
#[tokio::test]
async fn the_sweeps_leave_a_tenant_being_split_alone() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (a, case) = (site.tenant("a").await, &site.staying);
        let (stuck, lone) = (site.file("stuck", &[case]).await, site.file("lone", &[case]).await);
        let files = site.blog.files();
        let until = Some(Timestamp::now() + Duration::from_hours(3));
        for (file, until) in [(stuck, until), (lone, None)] {
            let which = Which::Only(&[file]);
            files.hold_evidence(&a, Actor::system(), case, which, case, until).await.unwrap();
        }
        // File chờ quét từ rất lâu (mã lần quét nhỏ nhất), và chứng cứ chờ quét mà file gốc đã mất.
        let old = Query::update()
            .table(Alias::new("files_file"))
            .value(Alias::new("scan_status"), "pending_scan")
            .value(Alias::new("scan_id"), Uuid::from_u128(1))
            .and_where(Expr::col(Alias::new("id")).eq(stuck))
            .to_owned();
        let waiting = Query::update()
            .table(Alias::new("files_evidence"))
            .value(Alias::new("scan_status"), "pending_scan")
            .value(Alias::new("created_at"), Timestamp::now() - Duration::from_hours(48))
            .and_where(Expr::col(Alias::new("file_id")).eq(lone))
            .to_owned();
        let ended = Query::update()
            .table(Alias::new("files_uploads"))
            .value(Alias::new("expires_at"), Timestamp::now() - Duration::from_hours(24 * 30))
            .to_owned();
        for update in [old, waiting, ended] {
            a.database().write().execute(&update).await.unwrap();
        }
        for (table, column) in [("files_attachments", "file_id"), ("files_file", "id")] {
            let lost = Query::delete()
                .from_table(Alias::new(table))
                .and_where(Expr::col(Alias::new(column)).eq(lone))
                .to_owned();
            a.database().write().execute(&lost).await.unwrap();
        }
        let service = site.app.api::<TenantRelocations>().unwrap();
        quiet(&site.app, &["a"]).await;
        let run = service.start(Actor::system(), &site.splitting(), None, false).await.unwrap();
        settle(&site.app).await;
        while service.step(run.id, "first").await.unwrap().state != "verified" {}

        // Trạng thái của file, chứng cứ còn lại, số job quét, số lượt tải lên của khách nguồn.
        let seen = async || {
            let (database, root) = (a.database(), a.id().as_uuid());
            let status = one_row::values::<String>(database, "files_file", "scan_status", root);
            let mut held =
                one_row::values::<Uuid>(database, "files_evidence", "file_id", root).await;
            held.sort();
            let jobs = one_row::values::<String>(database, "files_jobs", "kind", root).await;
            let scans = jobs.iter().filter(|kind| *kind == "files.scan_file").count();
            let uploads = one_row::values::<Uuid>(database, "files_uploads", "id", root).await;
            (status.await, held, scans, uploads.len())
        };
        let before = seen().await;
        let mut both = vec![stuck, lone];
        both.sort();
        assert_eq!(before, (vec!["pending_scan".to_owned()], both, 0, 2));
        test.clock().advance(Duration::from_hours(5));
        settle(&site.app).await;
        assert_eq!(seen().await, before);

        assert_eq!(service.run(run.id, "first").await.unwrap().state, "done");
        site.app.registry().invalidate(a.id());
        test.clock().advance(Duration::from_hours(2));
        settle(&site.app).await;
        assert_eq!(seen().await, (vec!["scan_failed".to_owned()], vec![lone], 1, 0));
    })
    .await
    .unwrap();
}

/// Đặt `scan_status` của mọi dòng của `table` ở khách `tenant`; file chưa ai xếp job quét.
async fn set_scan(tenant: &TenantContext, table: &str, status: &str) {
    let mut update = Query::update();
    update
        .table(Alias::new(table))
        .value(Alias::new("scan_status"), status)
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()));
    if table == "files_file" {
        update.value(Alias::new("scan_id"), Option::<Uuid>::None);
    }
    tenant.database().write().execute(&update.to_owned()).await.unwrap();
}

/// Một bên quét hỏng, bên kia còn chờ quét: gộp xong thì file được quét lại, không phải chờ người quản lý.
#[tokio::test]
async fn a_failed_scan_is_done_again_when_the_other_side_still_waits() {
    for (here, there) in [("scan_failed", "pending_scan"), ("pending_scan", "scan_failed")] {
        TestDatabase::run(async |test| {
            let (site, _scanner) = Script::site(test).await;
            let file = site.file("proof", &[&site.staying, &site.going]).await;
            settle(&site.app).await;
            split_apart(&site).await;
            set_scan(&site.tenant("a").await, "files_file", here).await;
            set_scan(&site.tenant("a-north").await, "files_file", there).await;
            site.merge().await;
            assert_eq!(download(&site, "a", file).await, "files.scan_pending", "{here}, {there}");
            pass(&site, test, 2).await;
            assert_eq!(download(&site, "a", file).await, "open", "{here}, {there}");
        })
        .await
        .unwrap();
    }
}

/// Hai bên chỉ còn bản giữ của một file (không bên nào còn dòng file) và ít nhất một bên chưa rõ kết quả: gộp xong thì mọi bản đóng, lượt dọn
/// kế tiếp xếp một lần quét mới và mọi bản cùng nhận kết quả của nó.
#[tokio::test]
async fn evidence_without_a_file_on_either_side_is_scanned_again() {
    for (here, there) in [
        ("clean", "pending_scan"),
        ("scan_failed", "clean"),
        ("pending_scan", "scan_failed"),
        ("pending_scan", "pending_scan"),
    ] {
        TestDatabase::run(async |test| {
            let (site, _scanner) = Script::site(test).await;
            let a = site.tenant("a").await;
            let topic = shared_topic(&a).await;
            let file = site.file("proof", &[&site.staying, &site.going]).await;
            settle(&site.app).await;
            let cases = [&site.staying, &site.going, &topic];
            for case in cases {
                let (files, which) = (site.blog.files(), Which::Only(&[file]));
                let held =
                    files.hold_evidence(&a, Actor::system(), &site.staying, which, case, None);
                held.await.unwrap();
            }
            split_apart(&site).await;
            for (slug, status) in [("a", here), ("a-north", there)] {
                let tenant = site.tenant(slug).await;
                lose_files(&tenant).await;
                set_scan(&tenant, "files_evidence", status).await;
            }
            site.merge().await;
            let context = format!("{here} at `a`, {there} at the branch");
            let all = async |expected: Result<&str, &str>, when: &str| {
                for case in cases {
                    let opened = evidence(&site, "a", case, file).await;
                    let opened = opened.as_ref().map(String::as_str).map_err(String::as_str);
                    assert_eq!(opened, expected, "{context}, {when}");
                }
            };
            all(Err("files.scan_pending"), "just merged").await;
            pass(&site, test, 2).await;
            all(Ok("proof"), "after the hourly sweep").await;
        })
        .await
        .unwrap();
    }
}

/// Lượt tách để lại chứng cứ còn chờ quét ở một khách không có file gốc: job quét đi theo dòng file nên không tới, lượt dọn kế tiếp xếp một
/// lần quét mới, ở khách mới lẫn khách nguồn.
#[tokio::test]
async fn evidence_whose_file_is_at_the_other_tenant_is_scanned_there() {
    TestDatabase::run(async |test| {
        let (site, scanner) = Script::site(test).await;
        let a = site.tenant("a").await;
        let files = site.blog.files();
        let stays = site.file("stays", &[&site.staying]).await;
        let goes = site.file("goes", &[&site.going]).await;
        for (file, from, case) in
            [(stays, &site.staying, &site.going), (goes, &site.going, &site.staying)]
        {
            let which = Which::Only(&[file]);
            files.hold_evidence(&a, Actor::system(), from, which, case, None).await.unwrap();
        }
        // Đang chờ một lần quét chưa tới hạn thử lại.
        scanner.answers(None);
        rescan(&site, "a", "clean").await;
        let later = Query::update()
            .table(Alias::new("files_jobs"))
            .value(Alias::new("run_at"), Timestamp::now() + Duration::from_mins(30))
            .and_where(Expr::col(Alias::new("completed_at")).is_null())
            .and_where(Expr::col(Alias::new("kind")).eq("files.scan_file"))
            .to_owned();
        a.database().write().execute(&later).await.unwrap();
        set_scan(&a, "files_evidence", "pending_scan").await;
        split_apart(&site).await;
        let copies = [("a-north", &site.going, stays), ("a", &site.staying, goes)];
        for (slug, case, file) in copies {
            let waits = Err("files.scan_pending".to_owned());
            assert_eq!(evidence(&site, slug, case, file).await, waits, "{slug}");
        }
        scanner.answers(Some(ScanVerdict::Clean));
        pass(&site, test, 2).await;
        for ((slug, case, file), content) in copies.into_iter().zip(["stays", "goes"]) {
            let opened = evidence(&site, slug, case, file).await;
            assert_eq!(opened, Ok(content.to_owned()), "{slug}");
        }
    })
    .await
    .unwrap();
}

/// Lượt dọn mỗi giờ gặp khách đang được tách: không xếp job cho file chưa ai yêu cầu quét, không xoá lượt tải lên bỏ dở đã quá hạn. Xong lượt
/// tách thì cả hai việc được làm.
#[tokio::test]
async fn the_sweeps_leave_unasked_scans_and_open_uploads_until_the_split_ends() {
    TestDatabase::run(async |test| {
        let (site, _scanner) = Script::site(test).await;
        let a = site.tenant("a").await;
        let file = site.file("unasked", &[&site.staying]).await;
        let service = site.app.api::<TenantRelocations>().unwrap();
        quiet(&site.app, &["a"]).await;
        set_scan(&a, "files_file", "pending_scan").await;
        let open = Query::update()
            .table(Alias::new("files_uploads"))
            .value(Alias::new("status"), "pending")
            .value(Alias::new("expires_at"), Timestamp::now() - Duration::from_hours(30))
            .to_owned();
        a.database().write().execute(&open).await.unwrap();
        let run = service.start(Actor::system(), &site.splitting(), None, false).await.unwrap();
        while service.step(run.id, "first").await.unwrap().state != "verified" {}

        // Lần quét của file, số lượt tải lên, số job của khách nguồn.
        let seen = async || {
            let (database, root) = (a.database(), a.id().as_uuid());
            (
                one_row::values::<Option<Uuid>>(database, "files_file", "scan_id", root).await,
                one_row::values::<Uuid>(database, "files_uploads", "id", root).await.len(),
                one_row::values::<Uuid>(database, "files_jobs", "id", root).await.len(),
            )
        };
        let before = seen().await;
        assert_eq!((&before.0, before.1), (&vec![None], 1));
        test.clock().advance(Duration::from_hours(2));
        settle(&site.app).await;
        assert_eq!(seen().await, before);

        assert_eq!(service.run(run.id, "first").await.unwrap().state, "done");
        site.app.registry().invalidate(a.id());
        pass(&site, test, 2).await;
        assert_eq!(seen().await.1, 0, "the open upload is past its date");
        assert_eq!(download(&site, "a", file).await, "open");
    })
    .await
    .unwrap();
}
