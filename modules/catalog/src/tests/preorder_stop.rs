//! Ngừng bán / xoá biến thể đặt trước kéo theo huỷ và hoàn tiền bên orders: cần `catalog.preorders.stop`, AI agent
//! không tự làm; sửa phần khác của biến thể đặt trước vẫn chỉ cần `catalog.products.write`.

use autoxide_kernel::access::{ActorKind, Principal, Scope};
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestDatabase, tool};
use serde_json::json;
use uuid::Uuid;

use super::{ALL, app_with, call, product_body};

#[tokio::test]
async fn ngung_ban_dat_truoc_can_quyen_rieng() {
    TestDatabase::run(async |test| {
        let (app, tree) = app_with(test, |builder| {
            // Như `boss` (mọi quyền cả khách) và thêm `catalog.preorders.stop`.
            let mut grants: Vec<(&str, Scope)> =
                ALL.iter().map(|name| (*name, Scope::Tenant)).collect();
            grants.push(("catalog.preorders.stop", Scope::Tenant));
            builder.member("stopper", 4, root_of(DEFAULT_TENANT), &grants).principal(
                "bot",
                Principal::with_all_permissions(Uuid::from_u128(1))
                    .via_api_key(Uuid::from_u128(11))
                    .with_actor_kind(ActorKind::Agent),
            )
        })
        .await;
        let later = (Timestamp::now() + Duration::from_hours(24 * 30)).date_utc();
        let mut body = product_body(tree.a, "PRE-1", "Máy đặt trước");
        body["variant"]["sale_mode"] = json!("preorder");
        body["variant"]["preorder_available_on"] = json!(later);
        body["variant"]["preorder_limit"] = json!(100);
        let (status, made) = call(&app, "POST", "/products", "boss", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let product = made["data"]["id"].as_str().unwrap().to_owned();
        let variant = made["data"]["variants"][0]["id"].as_str().unwrap().to_owned();
        let uri = format!("/variants/{variant}");

        // Sửa phần khác của biến thể đặt trước: chỉ cần quyền sửa sản phẩm.
        let (status, body) =
            call(&app, "PATCH", &uri, "boss", Some(json!({"weight_grams": 300}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Tắt biến thể đặt trước đang bán: thiếu `catalog.preorders.stop` → 403, biến thể vẫn bán.
        let (status, problem) =
            call(&app, "PATCH", &uri, "boss", Some(json!({"active": false}))).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("catalog.preorder_stop_denied")),
            "{problem}"
        );
        // AI agent có mọi quyền cũng không tự tắt được (qua tool MCP dùng cùng service).
        let client = app.mcp("bot").await.unwrap();
        let answer = client
            .call_tool(tool(
                "catalog.upsert_variant",
                json!({"id": variant, "update": {"active": false}}),
            ))
            .await
            .unwrap();
        assert_eq!(
            answer.structured_content.unwrap()["code"],
            "catalog.agent_cannot_stop_preorder"
        );
        client.cancel().await.unwrap();
        let (_, found) = call(&app, "GET", &format!("/products/{product}"), "boss", None).await;
        assert_eq!(found["data"]["variants"][0]["active"], true, "{found}");

        // Có quyền ở nút của sản phẩm: tắt được.
        let (status, body) =
            call(&app, "PATCH", &uri, "stopper", Some(json!({"active": false}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // Biến thể đã tắt: sửa tiếp không huỷ / hoàn gì thêm, không cần quyền riêng.
        let (status, body) =
            call(&app, "PATCH", &uri, "boss", Some(json!({"weight_grams": 310}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        // Xoá biến thể đặt trước (sản phẩm còn biến thể khác): cũng cần quyền riêng.
        let options = json!({"options": [{"names": {"vi": "Màu"}, "values": [
            {"labels": {"vi": "Đỏ"}}, {"labels": {"vi": "Xanh"}}]}]});
        let (status, shaped) =
            call(&app, "PUT", &format!("/products/{product}/options"), "boss", Some(options)).await;
        assert_eq!(status, StatusCode::OK, "{shaped}");
        let blue = shaped["data"]["options"][0]["values"][1]["id"].clone();
        let (status, made) = call(
            &app,
            "POST",
            &format!("/products/{product}/variants"),
            "boss",
            Some(json!({"sku": "PRE-1-BLUE", "option_value_ids": [blue]})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let (status, problem) = call(&app, "DELETE", &uri, "boss", None).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("catalog.preorder_stop_denied")),
            "{problem}"
        );
        let (status, _) = call(&app, "DELETE", &uri, "stopper", None).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    })
    .await
    .unwrap();
}

/// `catalog.preorders.stop` là permission `money`: phiên cũ bị hỏi xác nhận lại (không bị báo thiếu quyền), luật tự
/// động không tự ngừng bán được, người giữ quyền ở nhánh khác không chạm sản phẩm của nút này.
#[tokio::test]
async fn ngung_ban_dat_truoc_doi_xac_nhan_lai_va_dung_pham_vi() {
    use autoxide_kernel::access::AccessPath;
    use autoxide_kernel::unstable::access::StepUp;

    TestDatabase::run(async |test| {
        let mut names: Vec<String> = ALL.iter().map(|name| (*name).to_owned()).collect();
        names.push("catalog.preorders.stop".to_owned());
        let window = Duration::from_mins(15);
        let stale = Principal::new(Uuid::from_u128(5), names.clone())
            .with_step_up(StepUp::new(None, window));
        let rule = Principal::new(Uuid::from_u128(6), names)
            .with_access(AccessPath::Automation(Uuid::now_v7()));
        let (app, tree) =
            app_with(test, |builder| builder.principal("stale", stale).principal("rule", rule))
                .await;
        let later = (Timestamp::now() + Duration::from_hours(24 * 30)).date_utc();
        let mut body = product_body(tree.a, "PRE-2", "Máy đặt trước");
        body["variant"]["sale_mode"] = json!("preorder");
        body["variant"]["preorder_available_on"] = json!(later);
        body["variant"]["preorder_limit"] = json!(100);
        let (status, made) = call(&app, "POST", "/products", "boss", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let variant = made["data"]["variants"][0]["id"].as_str().unwrap().to_owned();
        let uri = format!("/variants/{variant}");
        let off = || Some(json!({"active": false}));

        let (status, problem) = call(&app, "PATCH", &uri, "stale", off()).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::UNAUTHORIZED, Some("step_up_required")),
            "{problem}"
        );
        let (status, problem) = call(&app, "PATCH", &uri, "rule", off()).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("step_up_not_automatable")),
            "{problem}"
        );
        // `store_b` giữ mọi quyền ở cửa hàng B, không thấy sản phẩm của cửa hàng A.
        let (status, _) = call(&app, "PATCH", &uri, "store_b", off()).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}
