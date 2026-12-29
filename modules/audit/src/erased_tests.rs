//! Test audit log khi xoá hẳn khách: nhật ký của khách bị xoá được giữ đủ thời hạn luật (không mất cùng khách), phần
//! dữ liệu bị bỏ ngay, bước kiểm chuỗi của doctor không báo hỏng vì khoá chuỗi đã huỷ, job dọn xoá phần giữ lại khi quá
//! hạn rồi bỏ cả đầu chuỗi.

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::module::Module as _;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::doctor::Status;
use autoxide_kernel::unstable::security::DataKeys;
use autoxide_testkit::{TestApp, TestDatabase, all_tenants};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{AuditEntry, ChainHead, ChainedEntry};

async fn app(test: &TestDatabase) -> TestApp {
    TestApp::builder(test)
        .tenant("a")
        .user("platform", 1, &["kernel.tenants.manage", "kernel.tenants.delete"])
        .module(crate::module())
        .build()
        .await
        .unwrap()
}

/// Giao mọi event, chạy mọi job đến hạn, tới khi không còn gì.
async fn settle(app: &TestApp) {
    let dispatcher = app.modules().dispatcher().unwrap();
    let worker = app.modules().worker(2).unwrap();
    for _ in 0..20 {
        let delivered = dispatcher.run_once().await.unwrap();
        let ran = worker.run_once().await.unwrap();
        if delivered == 0 && ran == 0 {
            return;
        }
    }
}

async fn suspend_and_erase(app: &TestApp, id: Uuid) -> Value {
    let answer = app
        .patch(&format!("/api/v1/kernel/tenants/{id}"))
        .token("platform")
        .json(json!({"status": "suspended", "reason": "Closing"}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 200, "{}", answer.text());
    let answer = app
        .post(&format!("/api/v1/kernel/tenants/{id}/erase"))
        .token("platform")
        .json(json!({"confirm": "a", "reason": "Asked to close the account"}))
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), 200, "{}", answer.text());
    answer.json()
}

/// Mọi dòng audit của khách `tenant` (đọc thẳng database, kể cả khi khách đã xoá).
async fn rows(app: &TestApp, tenant: Uuid) -> Vec<AuditEntry> {
    // tenant-scope: test đọc dòng của một khách đã xoá hẳn, lọc theo khách ở câu.
    all_tenants(app.database())
        .read()
        .find::<AuditEntry>()
        .filter(
            AuditEntry::TENANT_ID
                .eq(TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(tenant))),
        )
        .all()
        .await
        .unwrap()
}

async fn heads(app: &TestApp, tenant: Uuid) -> usize {
    // tenant-scope: như trên.
    all_tenants(app.database())
        .read()
        .find::<ChainHead>()
        .filter(
            ChainHead::TENANT_ID
                .eq(TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(tenant))),
        )
        .all()
        .await
        .unwrap()
        .len()
}

/// Số dòng khoá dữ liệu của khách `tenant` (khoá chuỗi, khoá ký checkpoint).
async fn key_rows(app: &TestApp, tenant: Uuid) -> i64 {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    // tenant-scope: test đếm khoá của một khách nêu rõ ở câu.
    let found: Vec<(i64,)> = all_tenants(app.database())
        .read_latest()
        .sql("SELECT COUNT(id) FROM kernel_data_keys WHERE tenant_id = :t")
        .bind("t", tenant)
        .all()
        .await
        .unwrap();
    found[0].0
}

async fn chain_check(app: &TestApp) -> autoxide_kernel::unstable::doctor::Finding {
    let (_, check) = app
        .modules()
        .checks()
        .into_iter()
        .find(|(module, check)| *module == "audit" && check.name == "chain")
        .unwrap();
    check.run().await
}

/// Chạy job `audit.purge` một lần trên database của app.
async fn purge(app: &TestApp) {
    let manifest = crate::module().manifest();
    let job = crate::retention::PurgeJob {
        keys: (*app.api::<DataKeys>().unwrap()).clone(),
        tenants: app.tenant_directory(&manifest),
        months: crate::retention::MINIMUM_MONTHS,
    };
    let context = JobContext::for_database(
        app.database().clone(),
        crate::retention::PURGE_JOB,
        Value::Null,
        1,
    )
    .declared_by(&manifest);
    job.run(&context).await.unwrap();
}

#[tokio::test]
async fn xoa_han_khach_giu_audit_den_het_han_roi_moi_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = app.tenant("a").await.unwrap();
        let id = a.id().as_uuid();
        let keys = app.api::<DataKeys>().unwrap();
        let recorder = crate::recorder::Recorder::new((*keys).clone());
        let mut recorded = Vec::new();
        for (name, email) in [("Ada", "ada@example.com"), ("Bob", "bob@example.com")] {
            let delivered = Delivered::new(
                a.clone(),
                "branch",
                "branch.note_added",
                json!({"after": {"name": name, "email": email, "phone": "0901234567"}}),
            )
            .actor(Actor::user(Uuid::now_v7()))
            .occurred_at(Timestamp::now());
            recorded.push(delivered.id);
            recorder.handle(&delivered).await.unwrap();
        }
        settle(&app).await;

        let erased = suspend_and_erase(&app, id).await;
        let retained = erased["data"]["retained_tables"].as_array().unwrap();
        for table in crate::erased::RETAINED {
            assert!(retained.contains(&json!(table)), "{erased}");
        }
        // Dòng audit của khách còn nguyên sau khi xoá (nhật ký hệ thống giữ ít nhất 12 tháng).
        let kept = rows(&app, id).await;
        for entry in &recorded {
            assert!(kept.iter().any(|row| row.id == *entry), "dòng {entry} mất cùng khách");
        }
        // `kernel.tenant_deleted` tới audit: bỏ phần dữ liệu của mọi dòng giữ lại.
        settle(&app).await;
        let kept = rows(&app, id).await;
        assert!(kept.len() >= recorded.len());
        for row in &kept {
            assert_eq!((&row.before, &row.after, &row.details), (&None, &None, &None), "{row:?}");
            assert!(row.payload_hash.is_some(), "{row:?}");
        }
        // Khoá chuỗi của khách đã huỷ: bước kiểm của doctor bỏ qua chuỗi của khách đã xoá, không báo hỏng.
        let finding = chain_check(&app).await;
        assert_eq!(finding.status, Status::Ok, "{finding:?}");

        // Job dọn chưa tới hạn: giữ nguyên.
        purge(&app).await;
        assert_eq!(rows(&app, id).await.len(), kept.len());
        // Một dòng quá hạn (ghi từ 13 tháng trước): job dọn xoá đúng dòng đó, giữ dòng còn hạn và đầu chuỗi.
        let first = kept.iter().filter_map(|row| row.sequence).min().unwrap();
        let old = Timestamp::now() - Duration::from_days(13 * 31);
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        // tenant-scope: test làm cũ một dòng của khách đã xoá.
        write
            .update::<ChainedEntry>()
            .set(ChainedEntry::RECORDED_AT, old)
            .filter(ChainedEntry::TENANT_ID.eq(TenantKey::new(a.id())))
            .filter(ChainedEntry::SEQUENCE.eq(Some(first)))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        purge(&app).await;
        let left = rows(&app, id).await;
        assert_eq!(left.len(), kept.len() - 1);
        assert!(left.iter().all(|row| row.sequence != Some(first)));
        assert_eq!(heads(&app, id).await, 1);
        // Khoá chuỗi của khách đã xoá còn giữ (cùng phần audit giữ lại; không có nơi lưu checkpoint nên không có khoá ký).
        assert_eq!(key_rows(&app, id).await, 1);
        // Hết hạn cả: không còn dòng nào, khoá và đầu chuỗi cũng bỏ (lô một dòng: dọn lặp tới hết).
        let on = keys.for_tenant(&a);
        let removed = crate::erased::prune(&a, &on, Timestamp::now() + Duration::from_days(1), 1)
            .await
            .unwrap();
        assert_eq!(removed, left.len() as u64);
        assert!(rows(&app, id).await.is_empty());
        assert_eq!(heads(&app, id).await, 0);
        assert_eq!(key_rows(&app, id).await, 0);
        let finding = chain_check(&app).await;
        assert_eq!(finding.status, Status::Ok, "{finding:?}");
    })
    .await
    .unwrap();
}

/// Bỏ dữ liệu chạy lại vô hại và theo lô: lô một dòng vẫn bỏ hết; lần sau không còn gì để bỏ.
#[tokio::test]
async fn bo_du_lieu_theo_lo_chay_lai_vo_hai() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = app.tenant("a").await.unwrap();
        let keys = app.api::<DataKeys>().unwrap();
        let recorder = crate::recorder::Recorder::new((*keys).clone());
        for index in 0..3 {
            let delivered = Delivered::new(
                a.clone(),
                "branch",
                "branch.note_added",
                json!({"after": {"name": format!("n{index}")}}),
            )
            .occurred_at(Timestamp::now());
            recorder.handle(&delivered).await.unwrap();
        }
        let filled = rows(&app, a.id().as_uuid())
            .await
            .iter()
            .filter(|row| row.before.is_some() || row.after.is_some() || row.details.is_some())
            .count() as u64;
        assert!(filled >= 3);
        assert_eq!(crate::erased::clear(&a, 1).await.unwrap(), filled);
        assert_eq!(crate::erased::clear(&a, 1).await.unwrap(), 0);
    })
    .await
    .unwrap();
}

/// Bỏ dữ liệu giữ `access` (đường vào khách: loại + ID) của `details`, bỏ phần payload; chạy lại không đổi gì thêm (lô
/// một dòng vẫn đi hết, không chọn lại mãi dòng chỉ còn `access`).
#[tokio::test]
async fn bo_du_lieu_giu_duong_vao_khach() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = app.tenant("a").await.unwrap();
        let keys = app.api::<DataKeys>().unwrap();
        let recorder = crate::recorder::Recorder::new((*keys).clone());
        for index in 0..2 {
            let delivered = Delivered::new(
                a.clone(),
                "branch",
                "branch.note_added",
                json!({"after": {"name": format!("n{index}")}}),
            )
            .occurred_at(Timestamp::now());
            recorder.handle(&delivered).await.unwrap();
        }
        let grant = Uuid::now_v7();
        let details =
            json!({"access": {"kind": "support", "id": grant}, "email": "ada@example.com"})
                .to_string();
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        // tenant-scope: test đặt `details` cho mọi dòng của khách `a`.
        write
            .update::<AuditEntry>()
            .set(AuditEntry::DETAILS, Some(details))
            .filter(AuditEntry::TENANT_ID.eq(TenantKey::new(a.id())))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        let total = rows(&app, a.id().as_uuid()).await.len() as u64;
        assert_eq!(crate::erased::clear(&a, 1).await.unwrap(), total);
        assert_eq!(crate::erased::clear(&a, 1).await.unwrap(), 0);
        let expected = json!({"access": {"kind": "support", "id": grant}});
        for row in rows(&app, a.id().as_uuid()).await {
            assert_eq!((&row.before, &row.after), (&None, &None), "{row:?}");
            let kept: Value = serde_json::from_str(row.details.as_deref().unwrap()).unwrap();
            assert_eq!(kept, expected);
        }
    })
    .await
    .unwrap();
}

/// Event `kernel.tenant_deleted` tới khi bản sổ khách còn thấy khách chưa xoá (cache cũ): báo lỗi để outbox giao lại, không
/// coi là xong. Event không bao giờ tới (hay hỏng mãi): job dọn hằng ngày vẫn bỏ dữ liệu của dòng giữ lại.
#[tokio::test]
async fn bo_du_lieu_khi_cache_cu_va_luoi_an_toan_cua_job() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = app.tenant("a").await.unwrap();
        let id = a.id().as_uuid();
        let keys = app.api::<DataKeys>().unwrap();
        let recorder = crate::recorder::Recorder::new((*keys).clone());
        let delivered = Delivered::new(
            a.clone(),
            "branch",
            "branch.note_added",
            json!({"after": {"email": "ada@example.com"}}),
        )
        .occurred_at(Timestamp::now());
        recorder.handle(&delivered).await.unwrap();
        let manifest = crate::module().manifest();
        let handler =
            super::ErasedTenant { tenants: app.tenant_directory(&manifest), keys: (*keys).clone() };
        let event = |tenant: Uuid| {
            Delivered::new(
                app.default_tenant(),
                "kernel",
                "kernel.tenant_deleted",
                json!({"tenant_id": tenant}),
            )
        };
        // Khách chưa xoá (như bản cache cũ thấy): lỗi, không bỏ gì.
        assert!(handler.handle(&event(id)).await.is_err());
        assert!(rows(&app, id).await.iter().any(|row| row.after.is_some()));

        // Xoá hẳn nhưng KHÔNG giao event: job dọn bỏ dữ liệu.
        suspend_and_erase(&app, id).await;
        purge(&app).await;
        let kept = rows(&app, id).await;
        assert!(kept.iter().any(|row| row.id == delivered.id));
        assert!(kept.iter().all(|row| row.before.is_none() && row.after.is_none()), "{kept:?}");
        // Giao event lần nữa sau đó: vô hại.
        handler.handle(&event(id)).await.unwrap();
    })
    .await
    .unwrap();
}

/// Thư mục checkpoint tạm, xoá khi hết test.
struct Scratch(std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Có nơi lưu checkpoint: ngay trước khi xoá hẳn khách, audit ký checkpoint cuối phủ tới dòng cuối của chuỗi; khoá ký
/// giữ lại nên checkpoint đó kiểm được sau khi khách đã xoá. Checkpoint trước đó bị sửa (không kiểm được): niêm lỗi, kernel
/// không xoá gì, khách vẫn `suspended`, lỗi 409 `audit.chain_broken`.
#[tokio::test]
async fn niem_chuoi_truoc_khi_xoa_khach() {
    use crate::anchor::{DirectoryAnchor, SIGN_PURPOSE, sign_keys};
    use autoxide_kernel::unstable::security::{AuditAnchor as _, KeyKind};

    TestDatabase::run(async |test| {
        let dir = Scratch(std::env::temp_dir().join(format!("autoxide-anchor-{}", Uuid::now_v7())));
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_AUDIT_ANCHOR_DIR", dir.0.to_str().unwrap())
            .tenant("a")
            .tenant("b")
            .user(
                "platform",
                1,
                &["kernel.tenants.read", "kernel.tenants.manage", "kernel.tenants.delete"],
            )
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let keys = app.api::<DataKeys>().unwrap();
        let recorder = crate::recorder::Recorder::new((*keys).clone());
        let anchor = DirectoryAnchor { dir: dir.0.clone() };
        for slug in ["a", "b"] {
            let tenant = app.tenant(slug).await.unwrap();
            let delivered = Delivered::new(
                tenant,
                "branch",
                "branch.note_added",
                json!({"after": {"name": "Ada"}}),
            )
            .occurred_at(Timestamp::now());
            recorder.handle(&delivered).await.unwrap();
        }
        settle(&app).await;

        // `a`: checkpoint cuối phủ tới đầu chuỗi lúc xoá, kiểm được bằng khoá ký giữ lại.
        let a = app.tenant("a").await.unwrap();
        let last = rows(&app, a.id().as_uuid()).await.iter().filter_map(|row| row.sequence).max();
        suspend_and_erase(&app, a.id().as_uuid()).await;
        let sealed = anchor.latest(a.id()).await.unwrap().unwrap();
        assert_eq!(Some(sealed.sequence), last);
        let on = keys.for_tenant(&a);
        let signers = sign_keys(&on).await.unwrap();
        assert!(signers.iter().any(|key| sealed.is_signed_by(key)));
        assert_eq!(on.all(SIGN_PURPOSE, KeyKind::Sign).await.unwrap().len(), 1);

        // `b`: checkpoint trước bị sửa (mã băm khác) → niêm lỗi, không xoá gì.
        let b = app.tenant("b").await.unwrap();
        let b_on = keys.for_tenant(&b);
        let head = rows(&app, b.id().as_uuid()).await.iter().filter_map(|row| row.sequence).max();
        crate::anchor::checkpoint(&anchor, &b_on, &b.db().read_latest()).await.unwrap();
        let path =
            dir.0.join(b.id().as_uuid().to_string()).join(format!("{:020}.json", head.unwrap()));
        let mut forged: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        forged["chain_hash"] = json!("00");
        std::fs::write(&path, serde_json::to_vec(&forged).unwrap()).unwrap();
        let id = b.id().as_uuid();
        let answer = app
            .patch(&format!("/api/v1/kernel/tenants/{id}"))
            .token("platform")
            .json(json!({"status": "suspended", "reason": "Closing"}))
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 200, "{}", answer.text());
        let answer = app
            .post(&format!("/api/v1/kernel/tenants/{id}/erase"))
            .token("platform")
            .json(json!({"confirm": "b", "reason": "Asked to close the account"}))
            .send()
            .await
            .unwrap();
        // Lỗi trạng thái có mã ổn định (không phải 500): người vận hành biết phải kiểm chuỗi trước.
        assert_eq!(answer.status_code(), 409, "{}", answer.text());
        assert_eq!(answer.json()["code"], "audit.chain_broken");
        let answer = app
            .get(&format!("/api/v1/kernel/tenants/{id}"))
            .token("platform")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.json()["data"]["status"], "suspended");
        assert!(rows(&app, id).await.iter().any(|row| row.after.is_some()), "không xoá gì");
        assert_eq!(key_rows(&app, id).await, 2);
    })
    .await
    .unwrap();
}

/// Khách không có dòng audit nào (chỉ đầu chuỗi trống gieo lúc tạo): xoá hẳn xong, `kernel.tenant_deleted` bỏ ngay khoá
/// giữ lại và đầu chuỗi — job dọn không tìm lại khách không có dòng.
#[tokio::test]
async fn khach_khong_co_dong_audit_bo_khoa_ngay_khi_xoa() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let a = app.tenant("a").await.unwrap();
        let id = a.id().as_uuid();
        settle(&app).await;
        // Bỏ mọi dòng (như khách bản 0.9 đã gộp đi): chỉ còn đầu chuỗi và khoá chuỗi.
        let write = all_tenants(app.database()).begin_write().await.unwrap();
        // tenant-scope: test xoá dòng audit của một khách nêu rõ.
        write
            .delete::<ChainedEntry>()
            .filter(ChainedEntry::TENANT_ID.eq(TenantKey::new(a.id())))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        assert_eq!(heads(&app, id).await, 1);
        assert_eq!(key_rows(&app, id).await, 1);
        suspend_and_erase(&app, id).await;
        settle(&app).await;
        assert_eq!(heads(&app, id).await, 0);
        assert_eq!(key_rows(&app, id).await, 0);
    })
    .await
    .unwrap();
}
