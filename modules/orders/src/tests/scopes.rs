//! Danh sách có phạm vi quyền: người chỉ có quyền ở một nút (cửa hàng B) không thấy dữ liệu của nút khác
//! (cửa hàng A) — gọi không bộ lọc và có bộ lọc đều vậy (phạm vi và bộ lọc nối bằng AND, không bằng OR; một
//! nhóm OR rỗng không thành "mọi dòng"). Kiểm nội dung trả về, không chỉ mã 200.

use autoxide_kernel::access::Scope;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::time::Duration as Span;
use autoxide_kernel::time::Timestamp;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use super::returns::{delivered_order, return_body};
use super::{Call, Shop, shop_with};
use crate::entity::warranty::Model as Warranty;

/// Mọi quyền đọc danh sách của `orders`, chỉ ở cửa hàng B.
const UNIT_B: [(&str, Scope); 5] = [
    ("orders.read", Scope::Unit),
    ("orders.reviews.moderate", Scope::Unit),
    ("orders.risk.manage", Scope::Unit),
    ("orders.warranty.manage", Scope::Unit),
    ("orders.reports.read", Scope::Unit),
];

fn urlencode(text: &str) -> String {
    text.replace(':', "%3A").replace('+', "%2B")
}

/// `data` của trang `uri` với người gọi `who` (phải là 200).
async fn listed(shop: &Shop, who: &str, uri: &str) -> Vec<Value> {
    let (status, page) = Call::as_user(shop, who).send("GET", uri, None).await;
    assert_eq!(status, StatusCode::OK, "{who} {uri}: {page}");
    page["data"].as_array().unwrap_or_else(|| panic!("{who} {uri}: {page}")).clone()
}

#[tokio::test]
async fn nguoi_chi_co_quyen_o_mot_nut_khong_thay_du_lieu_nut_khac() {
    TestDatabase::run(async |test| {
        let shop = shop_with(test, |builder, tree| builder.member("unit_b", 0xb2, tree.b, &UNIT_B))
            .await;
        // Dữ liệu ở cửa hàng A: đơn đã giao (kèm giỏ đã thành đơn), yêu cầu trả, đánh giá, quy tắc COD, bảo hành.
        let (order, line) = delivered_order(&shop).await;
        let buyer = Call::as_user(&shop, "buyer1");
        let (status, asked) = buyer
            .send("POST", &format!("/me/orders/{order}/returns"), Some(return_body(line, 1, "changed_mind")))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{asked}");
        let (status, reviewed) = buyer
            .send(
                "POST",
                &format!("/me/orders/{order}/lines/{line}/review"),
                Some(json!({"rating": 5, "body": "ok"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{reviewed}");
        let (status, rule) = Call::as_user(&shop, "boss")
            .send(
                "POST",
                "/risk/cod-rules",
                Some(json!({"org_id": shop.tree.a.as_uuid(), "min_orders": 2, "max_fail_ratio_bp": 5000})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{rule}");
        let tenant = shop.default_tenant();
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction
            .insert(Warranty {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: shop.tree.a.as_uuid(),
                order_id: order,
                order_line_id: line,
                product_id: Uuid::now_v7(),
                variant_id: Uuid::now_v7(),
                serial: Some("SN-SCOPE".to_owned()),
                serial_key: "SN-SCOPE".to_owned(),
                buyer_user_id: None,
                buyer_key: None,
                starts_at: Timestamp::now(),
                ends_at: Timestamp::now() + Span::from_hours(24 * 365),
                status: "active".to_owned(),
                created_at: Timestamp::now(),
            })
            .exec()
            .await
            .unwrap();
        transaction.commit().await.unwrap();
        let from = urlencode(&(Timestamp::now() - Span::from_hours(24)).to_rfc3339());
        let to = urlencode(&(Timestamp::now() + Span::from_hours(24)).to_rfc3339());
        let a = shop.tree.a.as_uuid();
        let uris = [
            String::new(),
            "?status=delivered".to_owned(),
            format!("?org_id={a}"),
            "?channel=web".to_owned(),
            "/returns".to_owned(),
            "/returns?status=requested".to_owned(),
            format!("/returns?order_id={order}"),
            format!("/returns?org_id={a}"),
            "/reviews".to_owned(),
            "/reviews?status=published".to_owned(),
            "/risk/cod-rules".to_owned(),
            "/carts?status=converted".to_owned(),
            format!("/carts?status=converted&org_id={a}"),
            "/warranties?serial=SN-SCOPE".to_owned(),
            format!("/reports/sales?group_by=org&from={from}&to={to}"),
            format!("/reports/sales?group_by=channel&from={from}&to={to}"),
            format!("/reports/sales?group_by=product&from={from}&to={to}"),
        ];
        for uri in &uris {
            // Người có mọi quyền thấy đúng một dòng của cửa hàng A; người chỉ có quyền ở B không thấy gì.
            assert_eq!(listed(&shop, "boss", uri).await.len(), 1, "boss {uri}");
            assert_eq!(listed(&shop, "unit_b", uri).await, Vec::<Value>::new(), "unit_b {uri}");
        }
        for (who, expected) in [("boss", 1), ("unit_b", 0)] {
            let (status, counted) =
                Call::as_user(&shop, who).send("GET", "/reviews/count?status=published", None).await;
            assert_eq!(status, StatusCode::OK, "{counted}");
            assert_eq!(counted["data"]["count"], expected, "{who}: {counted}");
        }
    })
    .await
    .unwrap();
}
