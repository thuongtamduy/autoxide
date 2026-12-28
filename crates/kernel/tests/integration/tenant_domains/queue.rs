//! Hàng chờ xác minh: tên miền mới thêm không bị bỏ đói, một khách không chiếm hết hàng, DNS chậm không giữ tên miền
//! khác, một dòng hỏng không dừng cả lô; xác minh tay trượt không làm mất tên miền đang dùng.

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::all_tenants;

use super::*;

/// Chèn thẳng `count` tên miền `pending` của khách `slug`, tên `<prefix>-<n>.test`; `checked`: lần tra gần nhất.
async fn pending(
    app: &TestApp,
    slug: &str,
    prefix: &str,
    count: usize,
    checked: Option<Timestamp>,
) {
    let tenant = app.tenant(slug).await.unwrap();
    let now = Timestamp::now();
    let tx = all_tenants(app.database()).begin_write().await.unwrap();
    for n in 0..count {
        tx.sql(
            "INSERT INTO kernel_tenant_domains (id, tenant_id, domain, status, verification_token, \
             last_checked_at, check_failures, created_at, updated_at) \
             VALUES (:id, :owner, :domain, 'pending', 'token', :checked, 0, :now, :now)",
        )
        .bind("id", Uuid::now_v7())
        .bind("owner", tenant.id().as_uuid())
        .bind("domain", format!("{prefix}-{n}.test"))
        .bind("checked", checked)
        .bind("now", now)
        .execute()
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
}

async fn statuses(app: &TestApp, status: &str) -> i64 {
    let read = all_tenants(app.database());
    let rows = read
        .read_latest()
        .sql("SELECT COUNT(*) FROM kernel_tenant_domains WHERE status = :status")
        .bind("status", status.to_owned())
        .all::<(i64,)>()
        .await
        .unwrap();
    rows[0].0
}

fn challenge(app: &TestApp, added: &Value) {
    let record = &added["data"]["record"];
    app.dns().set_txt(record["name"].as_str().unwrap(), &[record["value"].as_str().unwrap()]);
}

/// Hơn một lô tên miền đã tra rồi mà chưa có bản ghi: tên miền vừa thêm (chưa tra lần nào) vẫn được tra ở lượt đầu.
#[tokio::test]
async fn ten_moi_them_duoc_tra_truoc_hang_dang_cho() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let earlier = Timestamp::now() - SignedDuration::from_hours(1);
        pending(&app, "b", "waiting", 230, Some(earlier)).await;
        let (_, added) = add(&app, "admin-a", "fresh.test").await;
        challenge(&app, &added);
        let service = app.api::<TenantDomains>().unwrap();
        assert_eq!(service.check_pending(app.database()).await.unwrap(), 200);
        assert_eq!(domain_of(&app, "fresh.test").await["status"], "verified");
    })
    .await
    .unwrap();
}

/// Một khách chờ tối đa 50 tên miền: thêm nữa thì 409 có mã, gỡ một tên là thêm được; khách khác không bị ảnh hưởng.
#[tokio::test]
async fn moi_khach_cho_toi_da_50_ten_mien() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        pending(&app, "a", "wait", 49, None).await;
        let (status, last) = add(&app, "admin-a", "last.test").await;
        assert_eq!(status, StatusCode::CREATED, "{last}");
        let (status, body) = add(&app, "admin-a", "over.test").await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("tenant_domain_pending_limit")),
            "{body}"
        );
        assert!(body["detail"].as_str().unwrap().contains("50"), "{body}");
        // Gửi lại tên đang chờ: vẫn trả tên đó. Khách khác thêm bình thường.
        assert_eq!(add(&app, "admin-a", "last.test").await.0, StatusCode::CREATED);
        assert_eq!(add(&app, "admin-b", "other.test").await.0, StatusCode::CREATED);

        // Xác minh tay một tên đã hỏng khi hết chỗ: chưa có bản ghi thì ở lại `failed` (không vượt trần); có bản ghi
        // thì xác minh thẳng.
        let id = last["data"]["id"].as_str().unwrap().to_owned();
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE kernel_tenant_domains SET status = 'failed' WHERE domain = 'last.test'")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(add(&app, "admin-a", "over.test").await.0, StatusCode::CREATED);
        let (_, body) = verify(&app, "admin-a", &id).await;
        assert_eq!(body["data"]["status"], "failed", "{body}");
        let error = body["data"]["check_error"].as_str().unwrap();
        assert!(error.contains("50 other domains") && error.contains("No TXT"), "{body}");
        // Nhận lại tên đã hỏng cũng là chờ thêm một tên.
        let (status, body) = add(&app, "admin-a", "last.test").await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::CONFLICT, Some("tenant_domain_pending_limit"))
        );
        challenge(&app, &last);
        assert_eq!(verify(&app, "admin-a", &id).await.1["data"]["status"], "verified");

        // Gỡ một tên đang chờ: có chỗ.
        let over = domain_of(&app, "over.test").await["id"].as_str().unwrap().to_owned();
        let url = format!("/api/v1/kernel/domains/{over}");
        let gone = app
            .request(autoxide_testkit::http::Method::DELETE, &url)
            .token("admin-a")
            .send()
            .await
            .unwrap();
        assert_eq!(gone.status_code(), StatusCode::NO_CONTENT);
        assert_eq!(add(&app, "admin-a", "again.test").await.0, StatusCode::CREATED);
    })
    .await
    .unwrap();
}

/// Còn đúng một chỗ, nhiều lệnh thêm cùng lúc: đúng một lệnh được.
#[tokio::test]
async fn them_cung_luc_khong_vuot_tran() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        pending(&app, "a", "wait", 49, None).await;
        let names: Vec<String> = (0..8).map(|n| format!("race-{n}.test")).collect();
        let answers =
            futures_util::future::join_all(names.iter().map(|name| add(&app, "admin-a", name)))
                .await;
        let created = answers.iter().filter(|(status, _)| *status == StatusCode::CREATED).count();
        let refused = answers
            .iter()
            .filter(|(_, body)| body["code"] == "tenant_domain_pending_limit")
            .count();
        assert_eq!((created, refused), (1, 7), "{answers:?}");
        assert_eq!(statuses(&app, "pending").await, 50);
    })
    .await
    .unwrap();
}

/// Lệnh khác vừa lấy chỗ cuối mà chưa commit (nó giữ dòng khách): lệnh thêm phải chờ rồi mới đếm, không đếm thiếu.
#[tokio::test]
async fn cho_lenh_dang_lay_cho_cuoi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        pending(&app, "a", "wait", 49, None).await;
        let owner = app.tenant("a").await.unwrap().id().as_uuid();
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        if test.backend() == DatabaseBackend::Postgres {
            let lock = tx.sql("SELECT slug FROM kernel_tenants WHERE id = :id FOR UPDATE");
            lock.bind("id", owner).all::<(String,)>().await.unwrap();
        }
        tx.sql(
            "INSERT INTO kernel_tenant_domains (id, tenant_id, domain, status, verification_token, \
             check_failures, created_at, updated_at) \
             VALUES (:id, :owner, 'last.test', 'pending', 'token', 0, :now, :now)",
        )
        .bind("id", Uuid::now_v7())
        .bind("owner", owner)
        .bind("now", Timestamp::now())
        .execute()
        .await
        .unwrap();
        let adding = add(&app, "admin-a", "over.test");
        tokio::pin!(adding);
        let short = std::time::Duration::from_millis(500);
        let early = tokio::time::timeout(short, &mut adding).await;
        assert!(early.is_err(), "must wait for the one taking the last place: {early:?}");
        tx.commit().await.unwrap();
        let (status, body) = adding.await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(statuses(&app, "pending").await, 50);
    })
    .await
    .unwrap();
}

/// Bốn khách (đủ một lô) cứ trước mỗi lượt lại gỡ rồi thêm lại mọi tên của mình: tên của khách khác vẫn tới lượt.
#[tokio::test]
async fn go_roi_them_lai_khong_chen_len_dau_hang() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let earlier = Timestamp::now() - SignedDuration::from_hours(1);
        pending(&app, "b", "churn", 200, None).await;
        let service = app.api::<TenantDomains>().unwrap();
        service.check_pending(app.database()).await.unwrap();
        let (_, waiting) = add(&app, "admin-a", "patient.test").await;
        challenge(&app, &waiting);
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE kernel_tenant_domains SET last_checked_at = :at WHERE domain = :domain")
            .bind("at", earlier)
            .bind("domain", "patient.test".to_owned())
            .execute()
            .await
            .unwrap();
        // Gỡ hết, rồi thêm lại vừa đủ trần qua API; phần còn lại vẫn đang chờ.
        tx.sql("UPDATE kernel_tenant_domains SET status = 'revoked' WHERE domain LIKE 'churn-1%'")
            .execute()
            .await
            .unwrap();
        tx.sql("UPDATE kernel_tenant_domains SET status = 'failed' WHERE domain LIKE 'churn-%' AND status = 'pending'")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        for n in 0..50 {
            let (status, body) = add(&app, "admin-b", &format!("churn-{n}.test")).await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            assert!(body["data"]["last_checked_at"].is_string(), "giữ chỗ cũ trong hàng: {body}");
        }
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE kernel_tenant_domains SET status = 'pending' WHERE domain LIKE 'churn-%'")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        service.check_pending(app.database()).await.unwrap();
        assert_eq!(domain_of(&app, "patient.test").await["status"], "verified");
    })
    .await
    .unwrap();
}

/// Trước mỗi lượt luôn có đủ một lô tên mới tinh (vài khách xoay vòng tên): tên đã tra một lần vẫn được tra lại.
#[tokio::test]
async fn ten_da_tra_mot_lan_van_toi_luot_giua_cac_ten_moi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let service = app.api::<TenantDomains>().unwrap();
        let (_, waiting) = add(&app, "admin-a", "patient.test").await;
        assert_eq!(service.check_pending(app.database()).await.unwrap(), 1);
        challenge(&app, &waiting);
        pending(&app, "b", "brand-new", 210, None).await;
        assert_eq!(service.check_pending(app.database()).await.unwrap(), 200);
        assert_eq!(domain_of(&app, "patient.test").await["status"], "verified");
    })
    .await
    .unwrap();
}

/// Database từ chối ghi dòng `bad` (trigger): các tên miền khác trong lô vẫn được xét.
#[tokio::test]
async fn mot_dong_hong_khong_dung_ca_lo() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let trigger: &[&str] = match test.backend() {
            DatabaseBackend::Sqlite => {
                &["CREATE TRIGGER refuse_bad BEFORE UPDATE ON kernel_tenant_domains \
                   WHEN OLD.domain LIKE 'bad%' BEGIN SELECT RAISE(ABORT, 'refused'); END"]
            }
            _ => &[
                "CREATE FUNCTION refuse_bad() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
                 IF OLD.domain LIKE 'bad%' THEN RAISE EXCEPTION 'refused'; END IF; RETURN NEW; END $$",
                "CREATE TRIGGER refuse_bad BEFORE UPDATE ON kernel_tenant_domains \
                 FOR EACH ROW EXECUTE FUNCTION refuse_bad()",
            ],
        };
        for sql in trigger {
            app.database().write().execute_unprepared(sql).await.unwrap();
        }
        // Dòng hỏng đứng đầu lô.
        add(&app, "admin-a", "bad-one.test").await;
        let (_, good) = add(&app, "admin-a", "good.test").await;
        challenge(&app, &good);
        let service = app.api::<TenantDomains>().unwrap();
        assert_eq!(service.check_pending(app.database()).await.unwrap(), 2);
        assert_eq!(domain_of(&app, "good.test").await["status"], "verified");

        // Cả lô đều hỏng (vd database điều khiển từ chối ghi): job báo lỗi để được chạy lại.
        assert!(service.check_pending(app.database()).await.is_err());
    })
    .await
    .unwrap();
}

/// Tra song song, nhiều nhất 16 lần cùng lúc: 16 lần tra cùng đang chờ DNS, lần thứ 17 chưa bắt đầu.
#[tokio::test]
async fn tra_nhieu_ten_mien_cung_luc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        pending(&app, "a", "slow", 20, None).await;
        let service = app.api::<TenantDomains>().unwrap();
        let hold = app.dns().hold();
        let side_by_side = async {
            let guard = std::time::Duration::from_secs(8);
            let started = tokio::time::timeout(guard, hold.started_count(16)).await;
            let short = std::time::Duration::from_millis(300);
            let beyond = tokio::time::timeout(short, hold.started_count(17)).await;
            hold.release();
            (started, beyond)
        };
        let (checked, (started, beyond)) =
            tokio::join!(service.check_pending(app.database()), side_by_side);
        assert!(started.is_ok(), "16 lookups must be under way at once");
        assert!(beyond.is_err(), "no more than 16 lookups at once");
        assert_eq!(checked.unwrap(), 20);
    })
    .await
    .unwrap();
}

/// Kiểm lại hằng ngày là job có lịch riêng, không nằm sau lượt tra các tên đang chờ.
#[tokio::test]
async fn kiem_hang_ngay_la_job_rieng() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let worker = app.modules().worker(8).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let read = all_tenants(app.database());
        let kinds = read
            .read_latest()
            .sql("SELECT kind FROM kernel_jobs WHERE kind LIKE 'kernel.%_domains' ORDER BY kind")
            .all::<(String,)>()
            .await
            .unwrap();
        let kinds: Vec<&str> = kinds.iter().map(|(kind,)| kind.as_str()).collect();
        assert_eq!(kinds, ["kernel.recheck_domains", "kernel.verify_domains"]);
    })
    .await
    .unwrap();
}

/// Tên miền đang dùng trượt một lần kiểm hằng ngày; người quản trị bấm "xác minh" nhiều lần khi bản ghi chưa trở lại:
/// số đếm giữ nguyên, tên miền không hỏng, lần kiểm hằng ngày không bị hoãn. Thấy bản ghi thì về 0.
#[tokio::test]
async fn xac_minh_tay_truot_khong_tinh_la_mot_lan_truot() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let service = app.api::<TenantDomains>().unwrap();
        let (_, added) = add(&app, "admin-a", "manual.test").await;
        let id = added["data"]["id"].as_str().unwrap().to_owned();
        challenge(&app, &added);
        verify(&app, "admin-a", &id).await;
        app.dns().remove("_autoxide-challenge.manual.test");
        backdate_check(&app, "manual.test").await;
        service.recheck_verified(app.database()).await.unwrap();
        let before = domain_of(&app, "manual.test").await;
        assert_eq!(before["failed_checks"], 1);

        for _ in 0..4 {
            let (status, body) = verify(&app, "admin-a", &id).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(
                (body["data"]["status"].as_str(), body["data"]["failed_checks"].as_u64()),
                (Some("verified"), Some(1)),
                "{body}"
            );
        }
        // DNS không trả lời: nói lý do, cũng không đổi gì khác.
        app.dns().fail(true);
        let (_, body) = verify(&app, "admin-a", &id).await;
        assert!(body["data"]["check_error"].as_str().unwrap().contains("DNS lookup failed"));
        app.dns().fail(false);
        let after = domain_of(&app, "manual.test").await;
        assert_eq!(after["last_checked_at"], before["last_checked_at"]);
        assert_eq!(allowed(&app, "manual.test").await, StatusCode::OK);

        // Lần kiểm hằng ngày vẫn đếm: hai lần nữa thì hỏng.
        backdate_check(&app, "manual.test").await;
        service.recheck_verified(app.database()).await.unwrap();
        assert_eq!(domain_of(&app, "manual.test").await["failed_checks"], 2);
        challenge(&app, &added);
        let (_, body) = verify(&app, "admin-a", &id).await;
        assert_eq!(body["data"]["failed_checks"], 0, "{body}");
    })
    .await
    .unwrap();
}
