//! Đơn vị chờ duyệt: người không có quyền quản lý tạo thì đơn vị mới đứng chờ, và số liệu tổng quan đếm nó cho đúng
//! người duyệt.

use super::*;

/// Con số `organizations.pending_units` của `who`; `None` khi nó không hiện.
async fn pending_units(app: &TestApp, who: &str, query: &str) -> Option<i64> {
    let path = format!("/api/v1/kernel/figures{query}");
    let body = app.get(&path).token(who).send().await.unwrap().json();
    let figures = body["data"].as_array().unwrap_or_else(|| panic!("{body}"));
    let figure = figures.iter().find(|figure| figure["id"] == "organizations.pending_units")?;
    Some(figure["count"].as_i64().unwrap_or_else(|| panic!("{body}")))
}

#[tokio::test]
async fn nut_moi_cho_duyet_khi_khong_co_quyen_quan_ly() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let (r1, r2) = (tree.r1.clone(), tree.r2.clone());
        let app = build(test, move |builder| {
            let approve = [
                ("organizations.units.read", Scope::Subtree),
                ("organizations.units.manage", Scope::Subtree),
            ];
            let builder = builder.member("north", 6, org(&r1), &approve);
            let builder = builder.member("south", 7, org(&r2), &approve);
            // Duyệt được cả nhánh nhưng chỉ xem được đúng nút R1; và người không xem được đơn vị nào.
            let narrow = [
                ("organizations.units.read", Scope::Unit),
                ("organizations.units.manage", Scope::Subtree),
            ];
            let builder = builder.member("narrow", 8, org(&r1), &narrow);
            let builder = builder.member("blind", 9, org(&r1), &narrow[1..]);
            builder.member(
                "writer",
                5,
                org(&r1),
                &[
                    ("organizations.units.read", Scope::Subtree),
                    ("organizations.units.write", Scope::Subtree),
                ],
            )
        })
        .await;
        let body = json!({"parent_id": tree.r1, "unit_type": "store", "name": "Store new"});
        let created =
            expect(&app, "POST", "/units", "writer", Some(body), StatusCode::CREATED).await;
        assert_eq!(created["data"]["status"], "pending");
        let pending = id(&created);
        // Số liệu tổng quan `organizations.pending_units`: người duyệt của đúng nhánh thấy; nhánh khác thấy 0 của mình và
        // không thấy gì khi hỏi nhánh kia; người không duyệt được thì không có con số.
        assert_eq!(pending_units(&app, "admin", "").await, Some(1));
        assert_eq!(pending_units(&app, "north", "").await, Some(1));
        assert_eq!(pending_units(&app, "south", "").await, Some(0));
        assert_eq!(pending_units(&app, "south", &format!("?org_id={}", tree.r1)).await, None);
        assert_eq!(pending_units(&app, "writer", "").await, None);
        for who in ["narrow", "blind"] {
            assert_eq!(
                pending_units(&app, who, "").await,
                Some(0),
                "{who}: không đếm thứ không xem được"
            );
        }
        // Nút chờ duyệt chưa ghi được: không thêm nút con được, kể cả admin.
        let child = json!({"parent_id": pending, "unit_type": "store", "name": "Child"});
        let (status, body) = call(&app, "POST", "/units", "admin", Some(child.clone())).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("org_frozen")),
            "{body}"
        );
        // Người viết không tạo được ở nhánh khác (403, vì họ tự nêu nút cha).
        let outside = json!({"parent_id": tree.r2, "unit_type": "store", "name": "Elsewhere"});
        let (status, body) = call(&app, "POST", "/units", "writer", Some(outside)).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("org_out_of_scope")),
            "{body}"
        );
        // Người viết không duyệt được.
        let approve = json!({"status": "active"});
        let (status, _) = call(
            &app,
            "POST",
            &format!("/units/{pending}/status"),
            "writer",
            Some(approve.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        expect(
            &app,
            "POST",
            &format!("/units/{pending}/status"),
            "admin",
            Some(approve),
            StatusCode::OK,
        )
        .await;
        assert_eq!(pending_units(&app, "admin", "").await, Some(0), "duyệt xong thì hết chờ");
        expect(&app, "POST", "/units", "admin", Some(child), StatusCode::CREATED).await;
    })
    .await
    .unwrap();
}

/// Từ chối đơn vị chờ duyệt qua REST và MCP: nút thành lưu trữ kèm lý do, trả chỗ hạn mức, có event mang trạng thái cũ
/// `pending`; người không quản lý không từ chối được.
#[tokio::test]
async fn tu_choi_don_vi_cho_duyet() {
    use super::quota::{Slots, app_with, assert_ledger, tool_refused};
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let slots = Slots::new(5, &[]);
        let (app, root) = app_with(test, &slots).await;
        let propose = async |name: &str| {
            let body = json!({"parent_id": root, "unit_type": "store", "name": name});
            let created =
                expect(&app, "POST", "/units", "writer", Some(body), StatusCode::CREATED).await;
            assert_eq!(created["data"]["status"], "pending");
            id(&created)
        };
        let (first, second) = (propose("One").await, propose("Two").await);
        let reject = json!({"status": "archived", "reason": "Duplicate"});
        let path = format!("/units/{first}/status");
        let (status, _) = call(&app, "POST", &path, "writer", Some(reject.clone())).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let done = expect(&app, "POST", &path, "admin", Some(reject), StatusCode::OK).await;
        assert_eq!(
            (done["data"]["status"].as_str(), done["data"]["status_reason"].as_str()),
            (Some("archived"), Some("Duplicate"))
        );
        let input = json!({"id": second, "status": "archived"});
        assert!(!tool_refused(&app, "admin", "organizations.change_unit_status", input).await);
        assert_ledger(&app, &slots).await;
        assert_eq!(slots.confirmed().len(), 0, "nút bị từ chối không tính vào hạn mức");

        let sql = "SELECT payload FROM organizations_events \
                   WHERE name = 'organizations.unit_status_changed'";
        let rows: Vec<(String,)> =
            autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
        let events: Vec<Value> =
            rows.iter().map(|(payload,)| serde_json::from_str(payload).unwrap()).collect();
        assert!(
            events.iter().any(|event| event["before"]["status"] == "pending"
                && event["after"]["status"] == "archived"
                && event["after"]["reason"] == "Duplicate"
                && event["after"]["org_id"] == first.as_str()),
            "{events:?}"
        );
    })
    .await
    .unwrap();
}
