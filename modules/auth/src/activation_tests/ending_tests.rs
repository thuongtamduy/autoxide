//! Lần kích hoạt role kết thúc: khi gỡ membership, bỏ luật hay huỷ; kích hoạt và bỏ luật đồng thời không để lại lần
//! còn sống; xoá tài khoản rút yêu cầu đang chờ. Cả SQLite và Postgres.

use super::*;

/// Lần kích hoạt không sống lâu hơn thứ cho phép nó: gỡ membership đủ điều kiện thì lần đang
/// chạy kết thúc (`ended`) và thêm lại membership không làm nó sống lại; bỏ luật kích hoạt của role cũng vậy; huỷ lần
/// đang chờ duyệt thì yêu cầu duyệt của kernel không còn duyệt được.
#[tokio::test]
async fn ket_thuc_kich_hoat_khi_go_membership_bo_luat_hay_huy() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, ada, role_id) = eligible_ada(&app, &services, false).await;
        let ada_id =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        let start = async |ada: &str| {
            let (status, _, active) = call(
                &app,
                "POST",
                "/me/role-activations",
                Some(ada),
                Some(activation(&role_id, &tenant, 30)),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{active}");
            active["data"]["id"].as_str().unwrap().to_owned()
        };
        let status_of = async |id: &str| {
            let (_, _, seen) =
                call(&app, "GET", &format!("/me/role-activations/{id}"), Some(&ada), None).await;
            seen["data"]["status"].as_str().unwrap_or_default().to_owned()
        };
        let memberships = |eligible: bool| {
            let roles = if eligible { json!([role_id]) } else { json!([]) };
            json!({"memberships": [{
                "org_id": tenant.id().as_uuid(),
                "role_ids": roles,
                "eligible_role_ids": roles,
            }]})
        };
        let members = format!("/users/{ada_id}/memberships");

        // Gỡ membership: kết thúc; thêm lại trong hạn: không sống lại.
        let first = start(&ada).await;
        let (status, _, saved) =
            call(&app, "PUT", &members, Some(&admin), Some(memberships(false))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(status_of(&first).await, "ended");
        let (status, _, saved) =
            call(&app, "PUT", &members, Some(&admin), Some(memberships(true))).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(status_of(&first).await, "ended");
        let (status, _, _) = call(&app, "GET", "/users", Some(&ada), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "no revived activation");

        // Bỏ luật kích hoạt: lần đang chạy kết thúc ngay.
        let second = start(&ada).await;
        let rule = format!("/roles/{role_id}/activation");
        let (status, _, removed) = call(&app, "DELETE", &rule, Some(&admin), None).await;
        assert!(status.is_success(), "{status}: {removed}");
        assert_eq!(status_of(&second).await, "ended");

        // Huỷ lần đang chờ duyệt: yêu cầu duyệt của kernel không duyệt được nữa.
        let body = json!({"max_minutes": 60, "requires_approval": true});
        let (status, _, saved) = call(&app, "PUT", &rule, Some(&admin), Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        let (status, _, pending) = call(
            &app,
            "POST",
            "/me/role-activations",
            Some(&ada),
            Some(activation(&role_id, &tenant, 30)),
        )
        .await;
        assert_eq!(
            (status, pending["data"]["status"].as_str()),
            (StatusCode::CREATED, Some("pending")),
            "{pending}"
        );
        let id = pending["data"]["id"].as_str().unwrap();
        let (status, _, cancelled) =
            call(&app, "DELETE", &format!("/me/role-activations/{id}"), Some(&ada), None).await;
        assert_eq!(
            (status, cancelled["data"]["status"].as_str()),
            (StatusCode::OK, Some("cancelled"))
        );
        let approve = format!(
            "/api/v1/kernel/approvals/{}/approve",
            pending["data"]["approval_id"].as_str().unwrap()
        );
        let answer = app.post(&approve).header("authorization", &admin).send().await.unwrap();
        assert!(!answer.status_code().is_success(), "{}", answer.json());
    })
    .await
    .unwrap();
}

/// Kích hoạt và bỏ luật kích hoạt chạy cùng lúc: luật đọc lại trong transaction có khoá, nên
/// sau cả hai không bao giờ còn lần kích hoạt sống — hoặc kích hoạt bị từ chối, hoặc lệnh bỏ luật kết thúc nó.
#[tokio::test]
async fn kich_hoat_va_bo_luat_dong_thoi_khong_de_lai_lan_song() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, ada, role_id) = eligible_ada(&app, &services, false).await;
        let rule = format!("/roles/{role_id}/activation");
        for round in 0..4 {
            if round > 0 {
                let body = json!({"max_minutes": 60, "requires_approval": false});
                let (status, _, saved) = call(&app, "PUT", &rule, Some(&admin), Some(body)).await;
                assert_eq!(status, StatusCode::OK, "{saved}");
            }
            let body = activation(&role_id, &tenant, 30);
            let (activated, removed) = tokio::join!(
                Box::pin(call(&app, "POST", "/me/role-activations", Some(&ada), Some(body))),
                Box::pin(call(&app, "DELETE", &rule, Some(&admin), None)),
            );
            assert!(removed.0.is_success(), "{round}: {}", removed.2);
            assert!(
                [StatusCode::CREATED, StatusCode::UNPROCESSABLE_ENTITY].contains(&activated.0),
                "{round}: {}",
                activated.2
            );
            let (_, _, mine) = call(&app, "GET", "/me/role-activations", Some(&ada), None).await;
            let live: Vec<&Value> = mine["data"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["status"] == "active" || row["status"] == "pending")
                .collect();
            assert!(live.is_empty(), "{round}: {mine}");
            let (status, _, _) = call(&app, "GET", "/users", Some(&ada), None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{round}");
        }
    })
    .await
    .unwrap();
}

/// Xoá tài khoản đang chờ duyệt kích hoạt role: lần kích hoạt kết thúc cùng tài khoản, yêu cầu
/// duyệt của kernel không còn duyệt được.
#[tokio::test]
async fn xoa_tai_khoan_rut_yeu_cau_kich_hoat_dang_cho() {
    TestDatabase::run(async |test| {
        let (app, services) = app(test).await;
        let tenant = services.tenant.clone();
        let (admin, ada, role_id) = eligible_ada(&app, &services, true).await;
        let ada_id =
            services.users.find_by_email(&tenant, "ada@example.com").await.unwrap().unwrap().id;
        let (status, _, pending) = call(
            &app,
            "POST",
            "/me/role-activations",
            Some(&ada),
            Some(activation(&role_id, &tenant, 30)),
        )
        .await;
        assert_eq!(
            (status, pending["data"]["status"].as_str()),
            (StatusCode::CREATED, Some("pending")),
            "{pending}"
        );
        let (status, _, deleted) =
            call(&app, "DELETE", &format!("/users/{ada_id}"), Some(&admin), None).await;
        assert!(status.is_success(), "{status}: {deleted}");
        let id: uuid::Uuid = pending["data"]["id"].as_str().unwrap().parse().unwrap();
        let row = tenant
            .db()
            .read()
            .find::<ActivationRow>()
            .filter(ActivationRow::ID.eq(id))
            .one()
            .await
            .unwrap();
        assert!(row.is_none(), "yêu cầu đi cùng tài khoản");
        let approve = format!(
            "/api/v1/kernel/approvals/{}/approve",
            pending["data"]["approval_id"].as_str().unwrap()
        );
        let answer = app.post(&approve).header("authorization", &admin).send().await.unwrap();
        assert!(!answer.status_code().is_success(), "{}", answer.json());
    })
    .await
    .unwrap();
}
