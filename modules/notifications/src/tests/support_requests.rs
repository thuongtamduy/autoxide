//! Nhân sự nền tảng xin vào dữ liệu của khách (`auth.support_access_requested`, `auth` giả): mỗi người giữ
//! `auth.support_access.approve` ở gốc nhận một tin mỗi yêu cầu (người chỉ giữ ở nhánh thì không); không có bên tra hay
//! không ai giữ thì quản trị viên (event ghi hai lần cho cùng yêu cầu vẫn một tin), yêu cầu đã hết hạn thì không báo;
//! loại tự động không gửi tay được. Chạy trên SQLite và Postgres.

use super::*;

use autoxide_kernel::event::Delivered;

use autoxide_kernel::tenancy::OrgId;
use autoxide_kernel::unstable::access::{HolderKind, PermissionHolders};
use autoxide_testkit::FakeHolders;

use super::listeners::{
    Raw, SUPPORT_APPROVE, Setup, deliver, hold_at_root, inbox, mails_to, record, setup, setup_with,
    twice,
};

/// Người giữ quyền duyệt ở gốc (không phải quản trị viên) nhận tin thay quản trị viên; người chỉ giữ ở một nhánh (không
/// duyệt được) không nhận.
#[tokio::test]
async fn yeu_cau_ho_tro_bao_nguoi_duyet_duoc() {
    TestDatabase::run(async |test| {
        let holders = Arc::new(FakeHolders::new());
        let Setup { app, mails, .. } =
            setup_with(test, Some(holders.clone() as Arc<dyn PermissionHolders>), None).await;
        let tenant = app.default_tenant();
        // alice (2) giữ ở gốc; dpo (3) chỉ giữ ở một nhánh.
        hold_at_root(&holders, tenant.id(), &SUPPORT_APPROVE, 2);
        let branch = OrgId::from_uuid(Uuid::now_v7());
        holders.hold(tenant.id(), &SUPPORT_APPROVE, branch, Uuid::from_u128(3), HolderKind::Person);
        let payload = json!({"after": {
            "request_id": Uuid::now_v7(),
            "staff_name": "Sam Support",
            "scope": "read",
            "hours": 4,
            "reason": "Customer reported a broken invoice",
            "expires_at": "2999-12-11T09:00:00Z",
        }});
        record(&tenant, "auth", None, &Raw::<1>(payload)).await;
        deliver(&app).await;

        let rows = inbox(&app, "alice").await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["title"], "Platform support asks to enter your workspace");
        assert_eq!(mails_to(&mails, "alice@example.com").len(), 1);
        assert!(inbox(&app, "dpo").await.is_empty());
        assert!(inbox(&app, "admin").await.is_empty());
        assert!(mails_to(&mails, "admin@example.com").is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn yeu_cau_ho_tro_bao_quan_tri_vien_mot_lan_moi_yeu_cau() {
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let request = Uuid::now_v7();
        let payload = json!({"after": {
            "request_id": request,
            "staff_user_id": Uuid::now_v7(),
            "staff_name": "Sam Support",
            "role_id": Uuid::now_v7(),
            "scope": "read",
            "hours": 4,
            "reason": "Customer reported\n\na broken invoice",
            "ticket_reference": "T-42",
            "expires_at": "2999-12-11T09:00:00Z",
        }});
        // `auth` có thể ghi event hai lần cho cùng một yêu cầu (hai ID event khác nhau).
        record(&tenant, "auth", None, &Raw::<1>(payload.clone())).await;
        record(&tenant, "auth", None, &Raw::<1>(payload)).await;
        deliver(&app).await;

        let rows = inbox(&app, "admin").await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["title"], "Platform support asks to enter your workspace");
        assert_eq!(rows[0]["reason"], "role");
        let body = rows[0]["body"].as_str().unwrap();
        for part in [
            "Sam Support",
            "`read`",
            "4 hours",
            "reported a broken invoice",
            "T-42",
            "2999-12-11 09:00",
        ] {
            assert!(body.contains(part), "{part}: {body}");
        }
        assert_eq!(mails_to(&mails, "admin@example.com").len(), 1);
        assert!(inbox(&app, "alice").await.is_empty());
        assert!(inbox(&app, "admin-other").await.is_empty());

        // Giao lại cùng event: vẫn một tin.
        let event = Delivered::new(
            tenant.clone(),
            "auth",
            "auth.support_access_requested",
            json!({"after": {"request_id": request, "staff_name": "Sam Support"}}),
        );
        twice(&app, &event).await;
        assert_eq!(inbox(&app, "admin").await.len(), 1);
        assert_eq!(mails_to(&mails, "admin@example.com").len(), 1);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn yeu_cau_ho_tro_da_het_han_khong_bao() {
    TestDatabase::run(async |test| {
        let Setup { app, mails, .. } = setup(test).await;
        let tenant = app.default_tenant();
        let payload = json!({"after": {
            "request_id": Uuid::now_v7(),
            "staff_name": "Sam Support",
            "scope": "read",
            "hours": 4,
            "reason": "Late event",
            "expires_at": "2020-01-01T00:00:00Z",
        }});
        record(&tenant, "auth", None, &Raw::<1>(payload)).await;
        deliver(&app).await;
        assert!(inbox(&app, "admin").await.is_empty());
        assert!(mails.sent().is_empty());
    })
    .await
    .unwrap();
}

// Loại chỉ máy chủ gửi (mọi loại `notifications` tự khai, mọi loại bảo mật kể cả do module khác khai, loại khai
// `server_only()`): gửi tay (REST hay MCP, cùng service; cả `POST /messages` và `POST /messages/email`) bị từ chối, để
// người giữ `notifications.send` không gửi được thư mang lời của hệ thống kèm link của mình. Loại giao dịch do module
// khai vẫn gửi tay được; `GET /kinds` báo trước loại nào chỉ máy chủ gửi.
#[tokio::test]
async fn loai_tu_dong_khong_gui_tay_duoc() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        const SERVER_ONLY: NotificationKind = NotificationKind::new(
            Category::Transactional,
            &[Channel::Email, Channel::InApp],
            template("shop.account_closed", "Account closed", "Your account was closed.", "Closed"),
        )
        .server_only();
        fx.notifier.declare(SERVER_ONLY).unwrap();
        assert!(crate::registry::BUILT_IN.iter().all(NotificationKind::is_server_only));
        let mut refused: Vec<&str> = crate::registry::BUILT_IN.iter().map(|kind| kind.key()).collect();
        // Viết thẳng khoá (không chỉ qua danh sách nội bộ), loại bảo mật của module khác, loại khai `server_only()`.
        refused.extend(["notifications.platform_notice", SIGN_IN.key(), SERVER_ONLY.key()]);
        for key in refused {
            for path in ["/messages", "/messages/email"] {
                let body = json!({
                    "kind": key,
                    "recipient": {"email": "x@example.com"},
                    "params": {"title": "t", "body": "b"},
                    "link": "https://example.com",
                    "dedupe_key": format!("auto-{path}"),
                });
                let (status, problem) = call(&fx.app, "POST", path, "admin", Some(body)).await;
                assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path} {key}: {problem}");
                assert_eq!(problem["errors"][0]["code"], "automatic", "{problem}");
            }
        }
        for path in ["/messages", "/messages/email"] {
            let body = json!({
                "kind": SHIPPED.key(),
                "recipient": {"email": "x@example.com"},
                "params": {"code": "DH001"},
                "dedupe_key": format!("ok-{path}"),
            });
            let (status, answer) = call(&fx.app, "POST", path, "admin", Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        }
        run_jobs(&fx.app).await;
        assert_eq!(fx.mails.sent().len(), 2);

        let (status, kinds) = call(&fx.app, "GET", "/kinds?limit=100", "alice", None).await;
        assert_eq!(status, StatusCode::OK, "{kinds}");
        let server_only = |key: &str| {
            kinds["data"].as_array().unwrap().iter().find(|kind| kind["key"] == key).unwrap()["server_only"]
                .clone()
        };
        assert_eq!(server_only("notifications.platform_notice"), true);
        assert_eq!(server_only(SIGN_IN.key()), true);
        assert_eq!(server_only(SERVER_ONLY.key()), true);
        assert_eq!(server_only(SHIPPED.key()), false);
    })
    .await
    .unwrap();
}
