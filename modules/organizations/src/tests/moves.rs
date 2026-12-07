//! Dời nút không nới quyền của chính người dời (kể cả qua nút con dời theo). Cả SQLite và Postgres.

use super::*;

/// Dời nút không cho người dời nhận thêm phạm vi: người có `organizations.units.manage` chỉ ở nhánh R2 không dời S1
/// (ở R1) vào R2 để có quyền đó trên S1 — dù được ghi cây ở cả hai nơi.
#[tokio::test]
async fn doi_nut_khong_noi_rong_quyen_cua_nguoi_doi() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let r2 = tree.r2.clone();
        let app = build(test, move |builder| {
            let root = org(&root());
            let grants = [
                ("organizations.units.read", root, Scope::Subtree),
                ("organizations.units.write", root, Scope::Subtree),
                ("organizations.units.manage", org(&r2), Scope::Subtree),
            ]
            .map(|(name, at, scope)| {
                (name.to_owned(), autoxide_kernel::access::Grant::new(at, scope))
            });
            let mover = autoxide_kernel::access::Principal::with_grants(Uuid::from_u128(7), grants);
            builder.principal("mover", mover)
        })
        .await;
        let (status, body) = call(
            &app,
            "POST",
            &format!("/units/{}/move", tree.s1),
            "mover",
            Some(json!({"parent_id": tree.r2})),
        )
        .await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("organizations.move_widens_access")),
            "{body}"
        );
        // Dời trong phạm vi các quyền đã có (R2 → dưới R1, quyền `manage` không phủ thêm nút nào): được.
        expect(
            &app,
            "POST",
            &format!("/units/{}/move", tree.r2),
            "mover",
            Some(json!({"parent_id": tree.r1})),
            StatusCode::OK,
        )
        .await;
    })
    .await
    .unwrap();
}

/// Như trên khi nút dời có nút con: quyền chỉ ở độ sâu `unit` tại chính nút không phủ nút con, nên dời vào nhánh mà
/// người dời có quyền đó độ sâu `subtree` là nới quyền trên nút con — bị từ chối.
#[tokio::test]
async fn doi_nut_co_nut_con_khong_noi_rong_quyen_qua_nut_con() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let body = json!({"parent_id": tree.s1, "unit_type": "store", "name": "Counter"});
        expect(&app, "POST", "/units", "admin", Some(body), StatusCode::CREATED).await;
        let (s1, r2) = (tree.s1.clone(), tree.r2.clone());
        let app = build(test, move |builder| {
            let root = org(&root());
            let grants = [
                ("organizations.units.read", root, Scope::Subtree),
                ("organizations.units.write", root, Scope::Subtree),
                ("organizations.units.manage", org(&s1), Scope::Unit),
                ("organizations.units.manage", org(&r2), Scope::Subtree),
            ]
            .map(|(name, at, scope)| {
                (name.to_owned(), autoxide_kernel::access::Grant::new(at, scope))
            });
            let mover = autoxide_kernel::access::Principal::with_grants(Uuid::from_u128(8), grants);
            builder.principal("mover", mover)
        })
        .await;
        let (status, body) = call(
            &app,
            "POST",
            &format!("/units/{}/move", tree.s1),
            "mover",
            Some(json!({"parent_id": tree.r2})),
        )
        .await;
        assert_eq!(
            (status, body["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("organizations.move_widens_access")),
            "{body}"
        );
    })
    .await
    .unwrap();
}
