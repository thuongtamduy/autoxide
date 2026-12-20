//! Khách tắt hỗ trợ cùng lúc với việc khác, cả SQLite và Postgres: với thu hồi từng lần cấp (không khoá chéo, đúng một
//! event `auth.support_access_revoked` ở khách nền tảng), với job mở việc chờ duyệt (yêu cầu bị huỷ), với kết quả duyệt
//! (không còn lần cấp sống).

use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::json;

use crate::support_tests::{call, grant_body, set_mode, settle, setup_in};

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

/// Khách duyệt yêu cầu vào (kết quả duyệt tới `decided`) cùng lúc với tắt hỗ trợ: dù bên nào khoá trước, không còn lần
/// cấp nào của yêu cầu đó còn hiệu lực (cấp rồi bị thu hồi, hay không cấp).
#[tokio::test]
async fn duyet_dong_thoi_voi_tat_khong_con_lan_cap_song() {
    TestDatabase::run(async |test| {
        let (setup, services) = setup_in(test).await;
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
        settle(&setup.app).await;
        // Bấm duyệt thật (kernel giữ quyền người duyệt lúc bấm), chưa giao kết quả: giao bằng tay cùng lúc với tắt.
        let response = setup
            .app
            .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
            .token(&setup.shop_admin)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status_code(), StatusCode::OK);
        let (_, me) = call(&setup, "GET", "/me", &setup.shop_admin, None, None).await;
        let owner = me["data"]["id"].as_str().unwrap().to_owned();
        let support = crate::support::SupportService {
            tenants: setup.app.tenant_directory(&crate::testing::manifest()),
            outbox: autoxide_kernel::event::Outbox::standalone("auth", crate::events::all()),
            max_hours: 8,
            catalog: services.roles.catalog().clone(),
            jobs: autoxide_kernel::job::JobQueue::new("auth"),
            mfa_policy: Default::default(),
        };
        let decision: autoxide_kernel::unstable::approvals::ApprovalDecided =
            serde_json::from_value(json!({
                "approval_id": id,
                "status": "approved",
                "requested_by": uuid::Uuid::now_v7(),
                "kind": "auth.support_access",
                "reference": id,
                "decided_by": owner,
            }))
            .unwrap();
        let disabled = json!({"mode": "disabled"});
        let (decided, (status, off)) = tokio::join!(
            support.decided(&setup.shop, &decision),
            call(&setup, "PUT", "/support-access/mode", &setup.shop_admin, None, Some(disabled)),
        );
        decided.unwrap();
        assert_eq!(status, StatusCode::OK, "{off}");

        let live = autoxide_testkit::all_tenants(setup.app.database())
            .read()
            .sql("SELECT id FROM auth_support_grant WHERE request_id = :id AND revoked_at IS NULL")
            .bind("id", uuid::Uuid::parse_str(&id).unwrap())
            .all::<(uuid::Uuid,)>()
            .await
            .unwrap();
        assert!(live.is_empty(), "{live:?}");
    })
    .await
    .unwrap();
}
