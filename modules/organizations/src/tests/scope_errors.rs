//! Mã lỗi theo phạm vi khi sửa / dời nút: nút người gọi không đọc được thì 404 (không lộ nút có tồn tại); đọc được mà
//! không ghi được thì 403 `org_out_of_scope` (agent biết cần xin quyền, không tưởng nút đã mất). Cả SQLite và Postgres.

use super::*;

#[tokio::test]
async fn doc_duoc_khong_ghi_duoc_thi_403_khong_doc_duoc_thi_404() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let (r1, r2) = (tree.r1.clone(), tree.r2.clone());
        let app = build(test, move |builder| {
            // Đọc cả nhánh R1, ghi chỉ ở R2: S1 (dưới R1) đọc được mà không ghi được.
            let reader = [
                ("organizations.units.read", org(&r1), Scope::Subtree),
                ("organizations.units.write", org(&r2), Scope::Subtree),
            ]
            .map(|(name, at, scope)| {
                (name.to_owned(), autoxide_kernel::access::Grant::new(at, scope))
            });
            let reader =
                autoxide_kernel::access::Principal::with_grants(Uuid::from_u128(9), reader);
            // Không đọc được R1 chút nào.
            let outsider = [
                ("organizations.units.read", org(&r2), Scope::Subtree),
                ("organizations.units.write", org(&r2), Scope::Subtree),
            ]
            .map(|(name, at, scope)| {
                (name.to_owned(), autoxide_kernel::access::Grant::new(at, scope))
            });
            let outsider =
                autoxide_kernel::access::Principal::with_grants(Uuid::from_u128(10), outsider);
            // Chỉ quyền ghi ở R1, không quyền đọc: vẫn sửa được nút trong nhánh (không đòi thêm quyền đọc).
            let writer = [("organizations.units.write", org(&r1), Scope::Subtree)].map(
                |(name, at, scope)| {
                    (name.to_owned(), autoxide_kernel::access::Grant::new(at, scope))
                },
            );
            let writer =
                autoxide_kernel::access::Principal::with_grants(Uuid::from_u128(12), writer);
            builder
                .principal("reader", reader)
                .principal("outsider", outsider)
                .principal("writer", writer)
        })
        .await;
        let rename = Some(json!({"name": "Store renamed"}));
        let unit = format!("/units/{}", tree.s1);
        let moved = format!("/units/{}/move", tree.s1);
        let to_r2 = Some(json!({"parent_id": tree.r2}));
        let (status, answer) = call(&app, "PATCH", &unit, "writer", rename.clone()).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        for (method, uri, body) in [("PATCH", &unit, &rename), ("POST", &moved, &to_r2)] {
            let (status, answer) = call(&app, method, uri, "reader", body.clone()).await;
            assert_eq!(
                (status, answer["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("org_out_of_scope")),
                "{method} {uri}: {answer}"
            );
            let (status, answer) = call(&app, method, uri, "outsider", body.clone()).await;
            assert_eq!(
                (status, answer["code"].as_str()),
                (StatusCode::NOT_FOUND, Some("organizations.unit_not_found")),
                "{method} {uri}: {answer}"
            );
        }
    })
    .await
    .unwrap();
}
