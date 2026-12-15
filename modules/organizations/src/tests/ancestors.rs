//! Chuỗi nút cha chỉ lộ id, tên, loại: chi tiết (mã, trạng thái, lý do, thời gian) chỉ có khi người gọi
//! đọc được chính nút đó. Cả REST và MCP, cả SQLite và Postgres.

use super::*;

const DETAIL_FIELDS: [&str; 5] = ["parent_id", "code", "status", "status_reason", "created_at"];

fn only_crumb_fields(page: &Value) {
    for item in page["data"].as_array().unwrap() {
        let keys: Vec<&str> = item.as_object().unwrap().keys().map(String::as_str).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, ["id", "name", "unit_type"], "{item}");
        for field in DETAIL_FIELDS {
            assert!(item.get(field).is_none(), "{field} lộ ở {item}");
        }
    }
}

fn ids(page: &Value) -> Vec<String> {
    page["data"].as_array().unwrap().iter().map(|u| u["id"].as_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn chuoi_nut_cha_chi_lo_id_ten_loai() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        // Nút cha có mã và lý do trạng thái: thứ không được lộ cho người chỉ đọc nút con.
        expect(
            &app,
            "PATCH",
            &format!("/units/{}", tree.r1),
            "admin",
            Some(json!({"code": "SECRET-CODE"})),
            StatusCode::OK,
        )
        .await;
        let leaf = tree.s1.clone();
        let app = build(test, move |builder| {
            let at = |unit: &str| org(unit);
            let grants = |unit: &str| {
                [(
                    "organizations.units.read".to_owned(),
                    autoxide_kernel::access::Grant::new(at(unit), Scope::Unit),
                )]
            };
            builder
                .principal(
                    "leaf",
                    autoxide_kernel::access::Principal::with_grants(
                        Uuid::from_u128(8),
                        grants(&leaf),
                    ),
                )
                .principal(
                    "top",
                    autoxide_kernel::access::Principal::with_grants(
                        Uuid::from_u128(9),
                        [(
                            "organizations.units.read".to_owned(),
                            autoxide_kernel::access::Grant::new(
                                OrgId::from_uuid(root_of(DEFAULT_TENANT).as_uuid()),
                                Scope::Subtree,
                            ),
                        )],
                    ),
                )
        })
        .await;
        let uri = format!("/units/{}/ancestors", tree.s1);
        let expected = [tree.r1.clone(), root()];

        // REST: người chỉ đọc được nút con vẫn có đường dẫn, nhưng chỉ id / tên / loại.
        let rest = expect(&app, "GET", &uri, "leaf", None, StatusCode::OK).await;
        assert_eq!(ids(&rest), expected);
        only_crumb_fields(&rest);
        assert!(!rest.to_string().contains("SECRET-CODE"), "{rest}");
        assert_eq!(rest["data"][0]["name"], "Region North");
        assert_eq!(rest["data"][0]["unit_type"], "region");
        // Muốn chi tiết của nút cha thì phải đọc chính nó: không được.
        expect(&app, "GET", &format!("/units/{}", tree.r1), "leaf", None, StatusCode::NOT_FOUND)
            .await;

        // MCP: cùng kết quả.
        let client = app.mcp("leaf").await.unwrap();
        let result = client
            .call_tool(tool("organizations.list_unit_ancestors", json!({"id": tree.s1})))
            .await
            .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        let mcp = result.structured_content.unwrap();
        assert_eq!(ids(&mcp), expected);
        only_crumb_fields(&mcp);
        assert!(!mcp.to_string().contains("SECRET-CODE"), "{mcp}");

        // Người có quyền ở gốc: cùng đường dẫn như trước (cùng id, tên, thứ tự), đọc nút cha để lấy chi tiết.
        let top = expect(&app, "GET", &uri, "top", None, StatusCode::OK).await;
        assert_eq!(ids(&top), expected);
        let detail =
            expect(&app, "GET", &format!("/units/{}", tree.r1), "top", None, StatusCode::OK).await;
        assert_eq!(detail["data"]["code"], "SECRET-CODE");
    })
    .await
    .unwrap();
}
