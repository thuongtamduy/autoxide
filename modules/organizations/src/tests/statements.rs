//! Số câu SQL của lệnh tạo nút, và kiểm "ghi được" của lệnh tạo / dời khi đã giữ khoá cây.
//!
//! Lệnh đổi cây khoá độc quyền dòng gốc trước (`OrgTree::lock`), rồi kiểm ghi bằng `require_write_at_unlocked`: không
//! khoá chia sẻ lại dòng gốc và nhánh. `kernel_org_units` chỉ còn được đọc ba lần khi tạo nút: khoá gốc, đọc nhánh cha
//! (cờ ghi được), khoá gốc + đọc cha khi thêm (`OrgTree::insert`). Nhánh đóng băng vẫn bị từ chối như trước.

use super::*;

/// Câu SQL đọc (không ghi) bảng cây của kernel.
fn reads_tree(statements: &[String]) -> usize {
    statements
        .iter()
        .filter(|sql| sql.starts_with("SELECT") && sql.contains("FROM \"kernel_org_units\""))
        .count()
}

#[tokio::test]
async fn tao_nut_doc_cay_ba_lan() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let body = json!({"parent_id": tree.r1, "unit_type": "store", "name": "Store 2"});
        let (answer, statements) = app
            .statements(app.post("/api/v1/organizations/units").token("admin").json(body).send())
            .await;
        let answer = answer.unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
        // Trước: 4 lần (khoá gốc, khoá chia sẻ lại gốc, đọc nhánh, khoá gốc + đọc cha), 11 câu.
        assert_eq!(reads_tree(&statements), 3, "{statements:#?}");
        assert_eq!(statements.len(), 10, "{statements:#?}");
    })
    .await
    .unwrap();
}

/// Dời vào nhánh đóng băng, hay dời một nút trong nhánh đóng băng: `org_frozen`, cây không đổi.
#[tokio::test]
async fn doi_nut_vao_hay_ra_nhanh_dong_bang_bi_tu_choi() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let suspend = json!({"status": "suspended", "reason": "Inventory check"});
        let path = format!("/units/{}/status", tree.r1);
        expect(&app, "POST", &path, "admin", Some(suspend), StatusCode::OK).await;
        let r2_store = json!({"parent_id": tree.r2, "unit_type": "store", "name": "Store South"});
        let r2_store =
            id(&expect(&app, "POST", "/units", "admin", Some(r2_store), StatusCode::CREATED).await);

        for (unit, parent) in [(&r2_store, &tree.r1), (&r2_store, &tree.s1), (&tree.s1, &tree.r2)] {
            let (status, body) = call(
                &app,
                "POST",
                &format!("/units/{unit}/move"),
                "admin",
                Some(json!({"parent_id": parent})),
            )
            .await;
            assert_eq!(
                (status, body["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("org_frozen")),
                "{unit} → {parent}: {body}"
            );
        }
        let s1 = expect(&app, "GET", &format!("/units/{}", tree.s1), "admin", None, StatusCode::OK)
            .await;
        assert_eq!(s1["data"]["parent_id"], tree.r1.as_str());
        let moved =
            expect(&app, "GET", &format!("/units/{r2_store}"), "admin", None, StatusCode::OK).await;
        assert_eq!(moved["data"]["parent_id"], tree.r2.as_str());

        // Mở lại nhánh: dời được.
        let path = format!("/units/{}/status", tree.r1);
        expect(&app, "POST", &path, "admin", Some(json!({"status": "active"})), StatusCode::OK)
            .await;
        let path = format!("/units/{r2_store}/move");
        let body = json!({"parent_id": tree.s1});
        expect(&app, "POST", &path, "admin", Some(body), StatusCode::OK).await;
    })
    .await
    .unwrap();
}
