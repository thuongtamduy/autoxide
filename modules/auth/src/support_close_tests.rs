//! Khách tắt hỗ trợ (`close_all_support`) cùng lúc với việc khác, cả SQLite và Postgres (Postgres: giữ khoá dòng rồi đợi
//! các bên tới chỗ tranh khoá; SQLite ghi tuần tự nên các bên chạy nối nhau): với thu hồi từng lần cấp (đúng một event
//! `auth.support_access_revoked` ở khách nền tảng), với kết quả duyệt theo cả hai thứ tự khoá, với lượt quét (không khoá
//! chéo), với job mở việc chờ duyệt; yêu cầu vừa quá hạn cũng bị huỷ.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::AllTenantsTx;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::approvals::ApprovalDecided;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::support_tests::{call, grant_body, service, set_mode, settle, setup_in};

#[tokio::test]
async fn tat_ho_tro_dong_thoi_voi_thu_hoi_chi_mot_event() {
    TestDatabase::run(async |test| {
        let (setup, _) = setup_in(test).await;
        set_mode(&setup, "standing").await;
        let grant = grant_body(&setup, "support", 2);
        let (status, granted) =
            call(&setup, "POST", "/support-grants", &setup.platform_admin, None, Some(grant)).await;
        assert_eq!(status, StatusCode::CREATED, "{granted}");
        let id = granted["data"]["id"].as_str().unwrap().to_owned();
        let path = format!("/support-access/{id}");
        let disabled = json!({"mode": "disabled"});

        // Hai lần thu hồi và một lần tắt hỗ trợ cùng lúc.
        let (first, second, off) = tokio::join!(
            call(&setup, "DELETE", &path, &setup.shop_admin, None, None),
            call(&setup, "DELETE", &path, &setup.shop_admin, None, None),
            call(&setup, "PUT", "/support-access/mode", &setup.shop_admin, None, Some(disabled)),
        );
        for (status, body) in [&first, &second, &off] {
            assert_eq!(*status, StatusCode::OK, "{body}");
        }
        assert!(first.1["data"]["revoked_at"].is_string(), "{}", first.1);

        settle(&setup.app).await;
        let revoked: Vec<(String,)> = setup
            .app
            .default_tenant()
            .db()
            .read()
            .sql(
                "SELECT name FROM auth_events WHERE tenant_id = :tenant \
                 AND name = 'auth.support_access_revoked'",
            )
            .all()
            .await
            .unwrap();
        assert_eq!(revoked.len(), 1, "{revoked:?}");
        let (_, seen) = call(&setup, "GET", "/support-access", &setup.shop_admin, None, None).await;
        assert!(seen["data"][0]["revoked_at"].is_string(), "{seen}");
    })
    .await
    .unwrap();
}

/// Yêu cầu vào đã qua bước kiểm chế độ nhưng job mở việc chờ duyệt chạy sau khi khách tắt hỗ trợ: job huỷ yêu cầu,
/// không mở việc chờ duyệt ở khách.
#[tokio::test]
async fn job_mo_viec_cho_duyet_sau_khi_tat_thi_huy_yeu_cau() {
    TestDatabase::run(async |test| {
        let (setup, _) = setup_in(test).await;
        let body = json!({
            "tenant_id": setup.shop.id().as_uuid(),
            "role_id": setup.role_id,
            "scope": "read",
            "hours": 1,
            "reason": "Customer cannot see their orders",
        });
        let (status, created) =
            call(&setup, "POST", "/support-requests", &setup.platform_admin, None, Some(body))
                .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        // Khách chuyển `disabled` mà lần dọn chưa thấy yêu cầu này (như yêu cầu commit sau lần dọn): ghi thẳng chế độ.
        let write = setup.shop.db().begin_write().await.unwrap();
        write
            .sql(
                "INSERT INTO auth_support_policy (tenant_id, id, mode, updated_by, updated_at) \
                 VALUES (:tenant, :id, 'disabled', NULL, :at)",
            )
            .bind("id", uuid::Uuid::now_v7())
            .bind("at", autoxide_kernel::time::Timestamp::now())
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();

        settle(&setup.app).await;
        let path = format!("/support-requests/{id}");
        let (_, request) = call(&setup, "GET", &path, &setup.platform_admin, None, None).await;
        assert_eq!(request["data"]["status"], "cancelled", "{request}");
        assert!(request["data"]["approval_id"].is_null(), "{request}");
        let approvals: Vec<(uuid::Uuid,)> = setup
            .shop
            .db()
            .read()
            .sql("SELECT id FROM kernel_approval_requests WHERE tenant_id = :tenant")
            .all()
            .await
            .unwrap();
        assert!(approvals.is_empty(), "{approvals:?}");
    })
    .await
    .unwrap();
}

/// Nhân sự nền tảng xin vào `shop` (chưa chạy job mở việc chờ duyệt). Trả id yêu cầu.
async fn ask(setup: &crate::support_tests::Setup) -> Uuid {
    let body = json!({
        "tenant_id": setup.shop.id().as_uuid(),
        "role_id": setup.role_id,
        "scope": "read",
        "hours": 1,
        "reason": "Customer cannot see their orders",
    });
    let (status, created) =
        call(setup, "POST", "/support-requests", &setup.platform_admin, None, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    Uuid::parse_str(created["data"]["id"].as_str().unwrap()).unwrap()
}

/// Ghi thẳng chế độ `disabled` của `shop` (không chạy lần dọn của `set_mode`): test gọi `close_all_support` tự tay.
async fn write_disabled(setup: &crate::support_tests::Setup) {
    let write = setup.shop.db().begin_write().await.unwrap();
    write
        .sql(
            "INSERT INTO auth_support_policy (tenant_id, id, mode, updated_by, updated_at) \
             VALUES (:tenant, :id, 'disabled', NULL, :at)",
        )
        .bind("id", Uuid::now_v7())
        .bind("at", Timestamp::now())
        .execute()
        .await
        .unwrap();
    write.commit().await.unwrap();
}

/// Postgres: chờ tới khi có ít nhất `waiting` phiên của database test này (`current_database()`, không tính test khác
/// chạy song song trên cùng máy chủ) đang đợi khoá — các bên chạy song song đã tới đúng chỗ tranh khoá. Đếm lượt thử,
/// không đo giờ.
async fn until_waiting(database: &autoxide_kernel::database::Database, waiting: i64) {
    for _ in 0..2_000 {
        let rows = autoxide_testkit::all_tenants(database)
            .read_latest()
            .sql(
                "SELECT COUNT(*) FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .all::<(i64,)>()
            .await
            .unwrap();
        if rows.first().is_some_and(|(count,)| *count >= waiting) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("no {waiting} sessions waiting for a lock");
}

/// Postgres: một transaction ghi giữ khoá dòng yêu cầu `id` (`FOR UPDATE`) để các bên chạy sau phải tranh nhau ở đó;
/// thả bằng [`release`]. SQLite ghi tuần tự (`BEGIN IMMEDIATE`): không giữ gì, test cho các bên chạy nối nhau.
async fn hold(
    test: &TestDatabase,
    setup: &crate::support_tests::Setup,
    id: Uuid,
) -> Option<AllTenantsTx> {
    if test.backend() != DatabaseBackend::Postgres {
        return None;
    }
    let holder = autoxide_testkit::all_tenants(setup.app.database()).begin_write().await.unwrap();
    holder
        .sql("SELECT id FROM auth_support_requests WHERE id = :id FOR UPDATE")
        .bind("id", id)
        .all::<(Uuid,)>()
        .await
        .unwrap();
    Some(holder)
}

async fn release(holder: AllTenantsTx) {
    holder.rollback().await.unwrap();
}

/// Một yêu cầu `shop` đã mở việc chờ duyệt và chủ khách đã bấm duyệt (kernel giữ quyền người duyệt), kết quả chưa giao:
/// (id yêu cầu, chủ khách, service, kết quả duyệt để giao bằng tay).
async fn approved_not_delivered(
    setup: &crate::support_tests::Setup,
    services: &crate::testing::Services,
) -> (Uuid, Uuid, Arc<crate::support::SupportService>, ApprovalDecided) {
    let id = ask(setup).await;
    settle(&setup.app).await;
    let response = setup
        .app
        .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
        .token(&setup.shop_admin)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status_code(), StatusCode::OK);
    let (_, me) = call(setup, "GET", "/me", &setup.shop_admin, None, None).await;
    let owner = Uuid::parse_str(me["data"]["id"].as_str().unwrap()).unwrap();
    let decision: ApprovalDecided = serde_json::from_value(json!({
        "approval_id": id,
        "status": "approved",
        "requested_by": Uuid::now_v7(),
        "kind": "auth.support_access",
        "reference": id,
        "decided_by": owner,
    }))
    .unwrap();
    (id, owner, Arc::new(service(setup, services)), decision)
}

/// Trạng thái đã lưu của yêu cầu `id` (API hiện yêu cầu quá hạn là `expired` kể cả khi lượt quét chưa chạy).
async fn stored_status(setup: &crate::support_tests::Setup, id: Uuid) -> String {
    let rows = autoxide_testkit::all_tenants(setup.app.database())
        .read_latest()
        .sql("SELECT status FROM auth_support_requests WHERE id = :id")
        .bind("id", id)
        .all::<(String,)>()
        .await
        .unwrap();
    rows.into_iter().next().unwrap().0
}

/// `revoked_at` của mọi lần cấp sinh từ yêu cầu `id`.
async fn grants_of(setup: &crate::support_tests::Setup, id: Uuid) -> Vec<Option<Timestamp>> {
    autoxide_testkit::all_tenants(setup.app.database())
        .read_latest()
        .sql("SELECT revoked_at FROM auth_support_grant WHERE request_id = :id")
        .bind("id", id)
        .all::<(Option<Timestamp>,)>()
        .await
        .unwrap()
        .into_iter()
        .map(|(revoked,)| revoked)
        .collect()
}

/// `decided` (đã qua bước kiểm chế độ khi khách còn bật) giữ khoá yêu cầu trước, `close_all_support` đợi sau (Postgres:
/// ép tranh khoá thật): lần cấp được tạo rồi bị thu hồi ngay trong lần dọn.
#[tokio::test]
async fn duyet_khoa_truoc_tat_thi_lan_cap_bi_thu_hoi() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let (id, owner, support, decision) = approved_not_delivered(&setup, &services).await;
        let principal = Principal::with_all_permissions(owner).in_tenant(setup.shop.id());
        match hold(test, &setup, id).await {
            Some(holder) => {
                let decided = {
                    let (support, shop) = (support.clone(), setup.shop.clone());
                    tokio::spawn(async move { support.decided(&shop, &decision).await })
                };
                until_waiting(setup.app.database(), 1).await;
                write_disabled(&setup).await;
                let closed = {
                    let (support, shop) = (support.clone(), setup.shop.clone());
                    tokio::spawn(async move { support.close_all_support(&shop, &principal).await })
                };
                until_waiting(setup.app.database(), 2).await;
                release(holder).await;
                decided.await.unwrap().unwrap();
                closed.await.unwrap().unwrap();
            }
            None => {
                support.decided(&setup.shop, &decision).await.unwrap();
                write_disabled(&setup).await;
                support.close_all_support(&setup.shop, &principal).await.unwrap();
            }
        }
        assert_eq!(stored_status(&setup, id).await, "approved");
        let grants = grants_of(&setup, id).await;
        assert_eq!(grants.len(), 1, "{grants:?}");
        assert!(grants[0].is_some(), "lần cấp phải bị thu hồi: {grants:?}");
    })
    .await
    .unwrap();
}

/// `close_all_support` giữ khoá yêu cầu trước, `decided` (đã qua bước kiểm chế độ khi khách còn bật) đợi sau (Postgres:
/// ép tranh khoá thật): yêu cầu bị huỷ, không có lần cấp nào.
#[tokio::test]
async fn tat_khoa_truoc_duyet_thi_khong_cap() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let (id, owner, support, decision) = approved_not_delivered(&setup, &services).await;
        let principal = Principal::with_all_permissions(owner).in_tenant(setup.shop.id());
        match hold(test, &setup, id).await {
            Some(holder) => {
                let closed = {
                    let (support, shop) = (support.clone(), setup.shop.clone());
                    tokio::spawn(async move { support.close_all_support(&shop, &principal).await })
                };
                until_waiting(setup.app.database(), 1).await;
                let decided = {
                    let (support, shop) = (support.clone(), setup.shop.clone());
                    tokio::spawn(async move { support.decided(&shop, &decision).await })
                };
                until_waiting(setup.app.database(), 2).await;
                write_disabled(&setup).await;
                release(holder).await;
                closed.await.unwrap().unwrap();
                decided.await.unwrap().unwrap();
            }
            None => {
                support.close_all_support(&setup.shop, &principal).await.unwrap();
                support.decided(&setup.shop, &decision).await.unwrap();
            }
        }
        assert_eq!(stored_status(&setup, id).await, "cancelled");
        assert!(grants_of(&setup, id).await.is_empty());
    })
    .await
    .unwrap();
}

/// Lượt quét và lần dọn khi tắt hỗ trợ cùng khoá các yêu cầu đã quá hạn (Postgres: ép tranh khoá thật bằng cách giữ
/// khoá yêu cầu có `id` nhỏ nhất rồi thả): cả hai xong không lỗi (cùng thứ tự khoá theo `id`, không khoá chéo), mỗi
/// yêu cầu `expired` hay `cancelled`.
#[tokio::test]
async fn luot_quet_dong_thoi_voi_tat_khong_khoa_cheo() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let mut ids = vec![ask(&setup).await, ask(&setup).await, ask(&setup).await];
        ids.sort();
        settle(&setup.app).await;
        expire(&setup, None).await;
        write_disabled(&setup).await;
        let (_, me) = call(&setup, "GET", "/me", &setup.shop_admin, None, None).await;
        let owner = Uuid::parse_str(me["data"]["id"].as_str().unwrap()).unwrap();
        let principal = Principal::with_all_permissions(owner).in_tenant(setup.shop.id());
        let support = Arc::new(service(&setup, &services));
        match hold(test, &setup, ids[0]).await {
            Some(holder) => {
                let swept = {
                    let support = support.clone();
                    tokio::spawn(async move { support.sweep().await })
                };
                let closed = {
                    let (support, shop) = (support.clone(), setup.shop.clone());
                    tokio::spawn(async move { support.close_all_support(&shop, &principal).await })
                };
                until_waiting(setup.app.database(), 2).await;
                release(holder).await;
                swept.await.unwrap().unwrap();
                closed.await.unwrap().unwrap();
            }
            None => {
                support.sweep().await.unwrap();
                support.close_all_support(&setup.shop, &principal).await.unwrap();
            }
        }
        for id in ids {
            let status = stored_status(&setup, id).await;
            assert!(["expired", "cancelled"].contains(&status.as_str()), "{status}");
        }
    })
    .await
    .unwrap();
}

/// Đặt `expires_at` của yêu cầu `id` (hay mọi yêu cầu) về quá khứ.
async fn expire(setup: &crate::support_tests::Setup, id: Option<Uuid>) {
    let past = Timestamp::now() - autoxide_kernel::time::Duration::from_secs(60);
    let write = autoxide_testkit::all_tenants(setup.app.database()).begin_write().await.unwrap();
    match id {
        Some(id) => write
            .sql("UPDATE auth_support_requests SET expires_at = :past WHERE id = :id")
            .bind("past", past)
            .bind("id", id)
            .execute()
            .await
            .unwrap(),
        None => write
            .sql("UPDATE auth_support_requests SET expires_at = :past")
            .bind("past", past)
            .execute()
            .await
            .unwrap(),
    };
    write.commit().await.unwrap();
}

/// Tắt hỗ trợ huỷ cả yêu cầu còn `pending` mà đã quá hạn (lượt quét chưa đánh dấu) và rút việc chờ duyệt của nó ở
/// khách — không lọc theo `now` riêng của lần dọn.
#[tokio::test]
async fn tat_huy_ca_yeu_cau_vua_qua_han() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let id = ask(&setup).await;
        settle(&setup.app).await;
        expire(&setup, Some(id)).await;
        write_disabled(&setup).await;
        let (_, me) = call(&setup, "GET", "/me", &setup.shop_admin, None, None).await;
        let owner = Uuid::parse_str(me["data"]["id"].as_str().unwrap()).unwrap();
        let principal = Principal::with_all_permissions(owner).in_tenant(setup.shop.id());
        service(&setup, &services).close_all_support(&setup.shop, &principal).await.unwrap();
        assert_eq!(stored_status(&setup, id).await, "cancelled");
        // Việc chờ duyệt đã rút (kernel lưu `expired`), không chỉ quá hạn khi đọc.
        let approvals = setup
            .shop
            .db()
            .read_latest()
            .sql("SELECT status FROM kernel_approval_requests WHERE tenant_id = :tenant AND id = :id")
            .bind("id", id)
            .all::<(String,)>()
            .await
            .unwrap();
        assert_eq!(approvals, [("expired".to_owned(),)]);
    })
    .await
    .unwrap();
}

/// Job mở việc chờ duyệt chạy (gọi thẳng, không qua worker) sau khi khách tắt hỗ trợ, cho một yêu cầu đã quá hạn: huỷ
/// yêu cầu như `close_all_support`, không mở việc chờ duyệt.
#[tokio::test]
async fn job_sau_khi_tat_huy_ca_yeu_cau_qua_han() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let id = ask(&setup).await;
        expire(&setup, Some(id)).await;
        write_disabled(&setup).await;
        service(&setup, &services).open_approval(id).await.unwrap();
        assert_eq!(stored_status(&setup, id).await, "cancelled");
        let approvals = setup
            .shop
            .db()
            .read_latest()
            .sql("SELECT id FROM kernel_approval_requests WHERE tenant_id = :tenant")
            .all::<(Uuid,)>()
            .await
            .unwrap();
        assert!(approvals.is_empty(), "{approvals:?}");
    })
    .await
    .unwrap();
}
