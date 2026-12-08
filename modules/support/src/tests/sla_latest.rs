//! Job hạn trả lời đọc bản vừa commit (`read_latest`): danh sách khách của lượt quét và phiếu sẽ đánh dấu quá hạn
//! dẫn tới lần ghi, bản sao đọc có thể trễ (G20). Kiểm bằng `TestDatabase::freeze_reads`.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use super::sla::{always_open, set_policy, shift};
use super::{call, harness, service_of};
use crate::entity::ticket;

#[derive(Debug, serde::Serialize)]
struct SlaCheckNow {}

impl autoxide_kernel::job::Job for SlaCheckNow {
    const KIND: &'static str = crate::sla::SLA_CHECK;
}

/// Phiếu `id` đã bị đánh dấu quá hạn chưa (đọc bản vừa commit: bản sao đọc đang đứng yên).
async fn breached(app: &autoxide_testkit::TestApp, id: &str) -> bool {
    app.default_tenant()
        .db()
        .read_latest()
        .find::<ticket::Model>()
        .filter(ticket::Model::ID.eq(id.parse::<Uuid>().unwrap()))
        .one()
        .await
        .unwrap()
        .unwrap()
        .breached
}

#[tokio::test]
async fn job_qua_han_thay_phieu_moi_khi_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let harness = harness(test).await;
        let app = &harness.app;
        set_policy(app, always_open()).await;
        // Bản sao đọc dừng ở lúc chưa có phiếu nào: lượt quét đọc bản sao sẽ không thấy khách nào có phiếu mở.
        test.freeze_reads(app.database()).await.unwrap();
        let body = json!({"category": "order", "subject": "Chậm", "body": "?"});
        let (status, late) = call(app, "POST", "/public/tickets", "buyer", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{late}");
        let late = late["data"]["id"].as_str().unwrap().to_owned();
        shift(
            app,
            &late,
            ticket::Model::FIRST_RESPONSE_DUE_AT,
            Timestamp::now() - Duration::from_mins(1),
        )
        .await;
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        autoxide_kernel::job::JobQueue::new("support")
            .enqueue_database(
                &write,
                &SlaCheckNow {},
                autoxide_kernel::job::EnqueueOptions::default(),
            )
            .await
            .unwrap();
        write.commit().await.unwrap();
        app.modules()
            .worker(4)
            .unwrap()
            .blocked_delay(std::time::Duration::ZERO)
            .run_once()
            .await
            .unwrap();
        assert!(
            breached(app, &late).await,
            "the sweep must see the ticket written after the replica froze"
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn phieu_vua_giai_quyet_khong_bi_danh_qua_han() {
    TestDatabase::run(async |test| {
        let harness = harness(test).await;
        let app = &harness.app;
        set_policy(app, always_open()).await;
        let body = json!({"category": "order", "subject": "Chậm", "body": "?"});
        let (_, late) = call(app, "POST", "/public/tickets", "buyer", Some(body)).await;
        let late = late["data"]["id"].as_str().unwrap().to_owned();
        shift(
            app,
            &late,
            ticket::Model::FIRST_RESPONSE_DUE_AT,
            Timestamp::now() - Duration::from_mins(1),
        )
        .await;
        // Bản sao đọc thấy phiếu còn mở, quá hạn; nhân viên giải quyết nó sau đó.
        test.freeze_reads(app.database()).await.unwrap();
        let (status, solved) = call(
            app,
            "PATCH",
            &format!("/tickets/{late}"),
            "agent",
            Some(json!({"status": "solved"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{solved}");
        let service = service_of(app);
        let marked = service.mark_breached(&app.default_tenant(), Timestamp::now()).await.unwrap();
        assert_eq!(marked, 0, "a solved ticket is not late any more");
        assert!(!breached(app, &late).await);
    })
    .await
    .unwrap();
}

/// `mark_breached` tự đọc bản vừa commit (không nhờ lượt quét): phiếu quá hạn ghi sau khi bản sao đứng yên vẫn
/// được đánh dấu.
#[tokio::test]
async fn danh_dau_qua_han_doc_ban_vua_commit() {
    TestDatabase::run(async |test| {
        let harness = harness(test).await;
        let app = &harness.app;
        set_policy(app, always_open()).await;
        test.freeze_reads(app.database()).await.unwrap();
        let body = json!({"category": "order", "subject": "Chậm", "body": "?"});
        let (_, late) = call(app, "POST", "/public/tickets", "buyer", Some(body)).await;
        let late = late["data"]["id"].as_str().unwrap().to_owned();
        shift(
            app,
            &late,
            ticket::Model::FIRST_RESPONSE_DUE_AT,
            Timestamp::now() - Duration::from_mins(1),
        )
        .await;
        let marked = service_of(app).mark_breached(&app.default_tenant(), Timestamp::now()).await;
        assert_eq!(marked.unwrap(), 1);
        assert!(breached(app, &late).await);
    })
    .await
    .unwrap();
}

/// Điều kiện trạng thái của lần ghi: ảnh đọc cũ (còn mở) của phiếu vừa giải quyết không đánh dấu quá hạn.
#[tokio::test]
async fn anh_cu_cua_phieu_vua_giai_quyet_khong_danh_dau() {
    TestDatabase::run(async |test| {
        let harness = harness(test).await;
        let app = &harness.app;
        set_policy(app, always_open()).await;
        let body = json!({"category": "order", "subject": "Chậm", "body": "?"});
        let (_, late) = call(app, "POST", "/public/tickets", "buyer", Some(body)).await;
        let late = late["data"]["id"].as_str().unwrap().to_owned();
        let tenant = app.default_tenant();
        let id = late.parse::<Uuid>().unwrap();
        let stale = tenant
            .db()
            .read_latest()
            .find::<ticket::Model>()
            .filter(ticket::Model::ID.eq(id))
            .one()
            .await
            .unwrap()
            .unwrap();
        let (status, _) = call(
            app,
            "PATCH",
            &format!("/tickets/{late}"),
            "agent",
            Some(json!({"status": "solved"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let write = tenant.db().begin_write().await.unwrap();
        assert!(!crate::sla::claim_breach(&write, &stale).await.unwrap());
        write.commit().await.unwrap();
        assert!(!breached(app, &late).await);
    })
    .await
    .unwrap();
}

/// Lượt quét mở đúng khách của phiếu: phiếu quá hạn của khách `other` được đánh dấu ở khách `other`.
#[tokio::test]
async fn luot_quet_mo_dung_khach_cua_phieu() {
    TestDatabase::run(async |test| {
        let harness = super::harness_with(test, |builder| builder.tenant("other")).await;
        let app = &harness.app;
        set_policy(app, always_open()).await;
        let other = app.tenant("other").await.unwrap();
        assert_ne!(other.id(), app.default_tenant().id());
        let body = json!({"category": "order", "subject": "Chậm", "body": "?"});
        let (_, mine) = call(app, "POST", "/public/tickets", "buyer", Some(body)).await;
        let mine = mine["data"]["id"].as_str().unwrap().parse::<Uuid>().unwrap();
        // Bản sao của phiếu ở khách `other`, đã quá hạn; phiếu của khách nền tảng chưa tới hạn.
        let mut theirs = app
            .default_tenant()
            .db()
            .read_latest()
            .find::<ticket::Model>()
            .filter(ticket::Model::ID.eq(mine))
            .one()
            .await
            .unwrap()
            .unwrap();
        theirs.id = Uuid::now_v7();
        theirs.tenant_id = autoxide_kernel::db::TenantKey::new(other.id());
        theirs.first_response_due_at = Some(Timestamp::now() - Duration::from_mins(1));
        let write = autoxide_testkit::all_tenants(other.database()).begin_write().await.unwrap();
        write.insert(theirs.clone()).exec().await.unwrap();
        autoxide_kernel::job::JobQueue::new("support")
            .enqueue_database(
                &write,
                &SlaCheckNow {},
                autoxide_kernel::job::EnqueueOptions::default(),
            )
            .await
            .unwrap();
        write.commit().await.unwrap();
        app.modules()
            .worker(4)
            .unwrap()
            .blocked_delay(std::time::Duration::ZERO)
            .run_once()
            .await
            .unwrap();
        let stored = other
            .db()
            .read_latest()
            .find::<ticket::Model>()
            .filter(ticket::Model::ID.eq(theirs.id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert!(stored.breached, "the ticket of tenant `other` is marked in tenant `other`");
        assert!(!breached(app, &mine.to_string()).await);
    })
    .await
    .unwrap();
}
