//! Lọc danh sách nút theo cả nhánh (`under`): mọi nút dưới một nút, mọi độ sâu, không gồm chính nó; vẫn trong phạm vi
//! đọc của người gọi. REST và MCP, cả SQLite và Postgres.

use super::*;

fn names(page: &Value) -> Vec<String> {
    let mut names: Vec<String> = page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|unit| unit["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn loc_ca_nhanh_duoi_mot_nut() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        // S1 (dưới R1) có thêm một quầy: sâu hai tầng dưới R1.
        let body = json!({"parent_id": tree.s1, "unit_type": "store", "name": "Kiosk"});
        expect(&app, "POST", "/units", "admin", Some(body), StatusCode::CREATED).await;
        let r2 = tree.r2.clone();
        let app = build(test, move |builder| {
            let grants = [("organizations.units.read", org(&r2), Scope::Subtree)].map(
                |(name, at, scope)| {
                    (name.to_owned(), autoxide_kernel::access::Grant::new(at, scope))
                },
            );
            builder.principal(
                "south",
                autoxide_kernel::access::Principal::with_grants(Uuid::from_u128(11), grants),
            )
        })
        .await;

        let under = format!("/units?under={}", tree.r1);
        let page = expect(&app, "GET", &under, "admin", None, StatusCode::OK).await;
        assert_eq!(names(&page), ["Kiosk", "Store Hà Nội"], "{page}");
        // `parent_id` vẫn chỉ con trực tiếp.
        let direct = format!("/units?parent_id={}", tree.r1);
        let page = expect(&app, "GET", &direct, "admin", None, StatusCode::OK).await;
        assert_eq!(names(&page), ["Store Hà Nội"], "{page}");
        // Gốc: mọi nút trừ gốc; kèm lọc loại.
        let page = expect(
            &app,
            "GET",
            &format!("/units?under={}&type=store", root()),
            "admin",
            None,
            StatusCode::OK,
        )
        .await;
        assert_eq!(names(&page), ["Kiosk", "Store Hà Nội"], "{page}");
        // Người không đọc được R1: trang rỗng, không lộ nút nào.
        let page = expect(&app, "GET", &under, "south", None, StatusCode::OK).await;
        assert_eq!(page["data"], json!([]), "{page}");

        let client = app.mcp("admin").await.unwrap();
        let result = client
            .call_tool(tool("organizations.list_units", json!({"under": tree.r1})))
            .await
            .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        assert_eq!(names(&result.structured_content.unwrap()), ["Kiosk", "Store Hà Nội"]);
    })
    .await
    .unwrap();
}
