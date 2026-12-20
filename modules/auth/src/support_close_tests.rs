//! Khách tắt hỗ trợ cùng lúc với việc khác, cả SQLite và Postgres: với thu hồi từng lần cấp (không khoá chéo, đúng một
//! event `auth.support_access_revoked` ở khách nền tảng), với job mở việc chờ duyệt (yêu cầu bị huỷ), với kết quả duyệt
//! (không còn lần cấp sống).

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::config::DatabaseBackend;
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

/// Postgres: chờ tới khi có ít nhất `waiting` lần xin khoá đang phải đợi (`pg_locks`) — các bên chạy song song đã tới
/// đúng chỗ tranh khoá. Đếm lượt thử, không đo giờ.
async fn until_waiting(database: &autoxide_kernel::database::Database, waiting: i64) {
    for _ in 0..2_000 {
        let rows = autoxide_testkit::all_tenants(database)
            .read_latest()
            .sql("SELECT COUNT(*) FROM pg_locks WHERE NOT granted")
            .all::<(i64,)>()
            .await
            .unwrap();
        if rows.first().is_some_and(|(count,)| *count >= waiting) {
            return;
        }
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("no {waiting} waiting lock requests");
}

/// Postgres: một transaction ghi giữ khoá dòng yêu cầu `id` (`FOR UPDATE`) để các bên chạy sau phải tranh nhau ở đó.
/// SQLite ghi tuần tự (`BEGIN IMMEDIATE`): không giữ gì, các bên chạy nối nhau.
async fn hold(
    test: &TestDatabase,
    setup: &crate::support_tests::Setup,
    id: Uuid,
) -> Option<impl Sized> {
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

/// Kết quả duyệt tới `decided` (đã qua bước kiểm chế độ, đang đợi khoá yêu cầu) trong khi khách tắt hỗ trợ và
/// `close_all_support` cũng đợi khoá đó (Postgres: ép tranh khoá thật). Sau cùng không còn lần cấp nào của yêu cầu còn
/// hiệu lực: cấp rồi bị thu hồi (`approved`), hay không cấp.
#[tokio::test]
async fn duyet_dong_thoi_voi_tat_khong_con_lan_cap_song() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let id = ask(&setup).await;
        settle(&setup.app).await;
        // Bấm duyệt thật (kernel giữ quyền người duyệt lúc bấm), chưa giao kết quả: giao bằng tay.
        let response = setup
            .app
            .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
            .token(&setup.shop_admin)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::OK);
        let (_, me) = call(&setup, "GET", "/me", &setup.shop_admin, None, None).await;
        let owner = Uuid::parse_str(me["data"]["id"].as_str().unwrap()).unwrap();
        let support = Arc::new(service(&setup, &services));
        let decision: ApprovalDecided = serde_json::from_value(json!({
            "approval_id": id,
            "status": "approved",
            "requested_by": Uuid::now_v7(),
            "kind": "auth.support_access",
            "reference": id,
            "decided_by": owner,
        }))
        .unwrap();

        let holder = hold(test, &setup, id).await;
        let decided = {
            let (support, shop) = (support.clone(), setup.shop.clone());
            tokio::spawn(async move { support.decided(&shop, &decision).await })
        };
        if holder.is_some() {
            until_waiting(setup.app.database(), 1).await;
        } else {
            decided_done(&decided).await;
        }
        write_disabled(&setup).await;
        let closed = {
            let (support, shop) = (support.clone(), setup.shop.clone());
            let principal = Principal::with_all_permissions(owner).in_tenant(shop.id());
            tokio::spawn(async move { support.close_all_support(&shop, &principal).await })
        };
        if holder.is_some() {
            until_waiting(setup.app.database(), 2).await;
        }
        drop(holder);
        decided.await.unwrap().unwrap();
        closed.await.unwrap().unwrap();

        let grants = autoxide_testkit::all_tenants(setup.app.database())
            .read_latest()
            .sql("SELECT revoked_at FROM auth_support_grant WHERE request_id = :id")
            .bind("id", id)
            .all::<(Option<Timestamp>,)>()
            .await
            .unwrap();
        assert!(grants.iter().all(|(revoked,)| revoked.is_some()), "{grants:?}");
        let (_, request) = call(
            &setup,
            "GET",
            &format!("/support-requests/{id}"),
            &setup.platform_admin,
            None,
            None,
        )
        .await;
        let status = request["data"]["status"].as_str().unwrap().to_owned();
        assert!(["approved", "cancelled", "rejected"].contains(&status.as_str()), "{request}");
        assert_eq!(status == "approved", !grants.is_empty(), "{request} {grants:?}");
    })
    .await
    .unwrap();
}

/// SQLite: chờ task `decided` chạy xong (không có khoá để ép tranh; ghi vốn tuần tự).
async fn decided_done<T>(task: &tokio::task::JoinHandle<T>) {
    while !task.is_finished() {
        tokio::task::yield_now().await;
    }
}

/// Lượt quét và lần dọn khi tắt hỗ trợ cùng khoá các yêu cầu đã quá hạn (Postgres: ép tranh khoá thật bằng cách giữ
/// khoá yêu cầu có `id` nhỏ nhất rồi thả): cả hai xong không lỗi (không khoá chéo), mỗi yêu cầu `expired` hay
/// `cancelled`.
#[tokio::test]
async fn luot_quet_dong_thoi_voi_tat_khong_khoa_cheo() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let mut ids = vec![ask(&setup).await, ask(&setup).await, ask(&setup).await];
        ids.sort();
        settle(&setup.app).await;
        let write =
            autoxide_testkit::all_tenants(setup.app.database()).begin_write().await.unwrap();
        write
            .sql("UPDATE auth_support_requests SET expires_at = :past")
            .bind("past", Timestamp::now() - autoxide_kernel::time::Duration::from_secs(60))
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        write_disabled(&setup).await;
        let (_, me) = call(&setup, "GET", "/me", &setup.shop_admin, None, None).await;
        let owner = Uuid::parse_str(me["data"]["id"].as_str().unwrap()).unwrap();
        let support = Arc::new(service(&setup, &services));

        let holder = hold(test, &setup, ids[0]).await;
        let swept = {
            let support = support.clone();
            tokio::spawn(async move { support.sweep().await })
        };
        let closed = {
            let (support, shop) = (support.clone(), setup.shop.clone());
            let principal = Principal::with_all_permissions(owner).in_tenant(shop.id());
            tokio::spawn(async move { support.close_all_support(&shop, &principal).await })
        };
        if holder.is_some() {
            until_waiting(setup.app.database(), 2).await;
        }
        drop(holder);
        swept.await.unwrap().unwrap();
        closed.await.unwrap().unwrap();

        for id in ids {
            let (_, request) = call(
                &setup,
                "GET",
                &format!("/support-requests/{id}"),
                &setup.platform_admin,
                None,
                None,
            )
            .await;
            let status = request["data"]["status"].as_str().unwrap();
            assert!(["expired", "cancelled"].contains(&status), "{request}");
        }
    })
    .await
    .unwrap();
}

/// Job mở việc chờ duyệt chạy sau khi khách tắt hỗ trợ cho một yêu cầu đã quá hạn: không đổi gì (để lượt quét đánh dấu
/// `expired`), không mở việc chờ duyệt.
#[tokio::test]
async fn job_sau_khi_tat_bo_qua_yeu_cau_qua_han_de_luot_quet_danh_dau() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
        let id = ask(&setup).await;
        let write =
            autoxide_testkit::all_tenants(setup.app.database()).begin_write().await.unwrap();
        write
            .sql("UPDATE auth_support_requests SET expires_at = :past WHERE id = :id")
            .bind("past", Timestamp::now() - autoxide_kernel::time::Duration::from_secs(60))
            .bind("id", id)
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        write_disabled(&setup).await;
        settle(&setup.app).await;
        // Cột đã lưu: job không huỷ (`cancelled`) yêu cầu quá hạn; lượt quét (cũng chạy trong `settle`) đánh dấu
        // `expired`.
        let stored = || async {
            autoxide_testkit::all_tenants(setup.app.database())
                .read_latest()
                .sql("SELECT status FROM auth_support_requests WHERE id = :id")
                .bind("id", id)
                .all::<(String,)>()
                .await
                .unwrap()
        };
        service(&setup, &services).sweep().await.unwrap();
        assert_eq!(stored().await, [("expired".to_owned(),)]);
        let path = format!("/support-requests/{id}");
        let (_, request) = call(&setup, "GET", &path, &setup.platform_admin, None, None).await;
        assert!(request["data"]["approval_id"].is_null(), "{request}");
    })
    .await
    .unwrap();
}
