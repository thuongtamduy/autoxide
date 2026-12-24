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

/// Kernel cho ghi bản ghi của mình (`own`) trong cả nhánh của nút giữ quyền: dời một cửa hàng vào nhánh mình có `own` là
/// nới, và từ `own` thành `subtree` cũng là nới. Nút tổ chức không có chủ, nên `own` trên permission của module này
/// chỉ là đúng một nút: không nới gì.
#[tokio::test]
async fn doi_nut_khong_noi_quyen_do_sau_own() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let (s1, r1, r2) = (org(&tree.s1), org(&tree.r1), org(&tree.r2));
        let app = build(test, move |builder| {
            let mover = |user: u128, extra: &[(&str, OrgId, Scope)]| {
                let tree = [
                    ("organizations.units.read", org(&root()), Scope::Subtree),
                    ("organizations.units.write", org(&root()), Scope::Subtree),
                ];
                let grants = tree.iter().chain(extra).map(|(name, at, scope)| {
                    ((*name).to_owned(), autoxide_kernel::access::Grant::new(*at, *scope))
                });
                autoxide_kernel::access::Principal::with_grants(Uuid::from_u128(user), grants)
            };
            let write = "demo.records.write";
            builder
                .principal("gains-own", mover(11, &[(write, r2, Scope::Own)]))
                .principal(
                    "own-to-all",
                    mover(12, &[(write, s1, Scope::Own), (write, r2, Scope::Subtree)]),
                )
                .principal(
                    "keeps-own",
                    mover(13, &[(write, r1, Scope::Own), (write, r2, Scope::Own)]),
                )
                .principal(
                    "unowned",
                    mover(14, &[("organizations.settings.write", r1, Scope::Own)]),
                )
        })
        .await;
        let path = format!("/units/{}/move", tree.s1);
        for who in ["gains-own", "own-to-all"] {
            let (status, body) =
                call(&app, "POST", &path, who, Some(json!({"parent_id": tree.r2}))).await;
            assert_eq!(
                (status, body["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("organizations.move_widens_access")),
                "{who}: {body}"
            );
        }
        for (who, parent) in [("keeps-own", &tree.r2), ("unowned", &tree.r1)] {
            let body = json!({"parent_id": parent});
            expect(&app, "POST", &path, who, Some(body), StatusCode::OK).await;
        }
    })
    .await
    .unwrap();
}

/// API key chỉ mang một phần quyền: dời bằng key xét theo quyền đầy đủ của chủ key; không tra được chủ key thì từ chối.
#[tokio::test]
async fn doi_bang_api_key_xet_quyen_cua_chu_key() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let r2 = org(&tree.r2);
        let app = build(test, move |builder| {
            let (read, write) = ("organizations.units.read", "organizations.units.write");
            let owner = |user: u128, extra: bool| {
                let files = extra.then_some(("files.manage", r2));
                let grants = [(read, org(&root())), (write, org(&root()))].into_iter().chain(files);
                autoxide_kernel::access::Principal::with_grants(
                    Uuid::from_u128(user),
                    grants.map(|(name, at)| {
                        (name.to_owned(), autoxide_kernel::access::Grant::new(at, Scope::Subtree))
                    }),
                )
            };
            let key = |owner: autoxide_kernel::access::Principal| {
                owner.only([read, write]).via_api_key(Uuid::now_v7())
            };
            builder
                .principal("wide", owner(21, true))
                .principal("wide-key", key(owner(21, true)))
                .principal("plain", owner(22, false))
                .principal("plain-key", key(owner(22, false)))
        })
        .await;
        let path = format!("/units/{}/move", tree.s1);
        for (who, code) in [
            ("wide", "organizations.move_widens_access"),
            ("wide-key", "organizations.move_widens_access"),
        ] {
            let (status, body) =
                call(&app, "POST", &path, who, Some(json!({"parent_id": tree.r2}))).await;
            assert_eq!(
                (status, body["code"].as_str()),
                (StatusCode::FORBIDDEN, Some(code)),
                "{who}: {body}"
            );
        }
        // App không có module nào trả lời được "người này có quyền gì".
        let blind = TestApp::builder(test)
            .principal(
                "key",
                autoxide_kernel::access::Principal::new(Uuid::from_u128(1), ALL.map(str::to_owned))
                    .via_api_key(Uuid::now_v7()),
            )
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let body = json!({"parent_id": tree.r2});
        let (status, refused) = call(&blind, "POST", &path, "key", Some(body.clone())).await;
        assert_eq!(
            (status, refused["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("organizations.move_needs_session")),
            "{refused}"
        );
        expect(&app, "POST", &path, "plain-key", Some(body), StatusCode::OK).await;
    })
    .await
    .unwrap();
}

/// Hai lệnh dời chéo cùng lúc (A dưới B ∥ B dưới A) nối đuôi nhau nhờ khoá cây: đúng một lệnh được, lệnh kia thấy
/// cây đã đổi và bị từ chối, cây không bao giờ có vòng.
#[tokio::test]
async fn doi_cheo_dong_thoi_khong_tao_vong() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let (a, b) = (tree.r1.clone(), tree.r2.clone());
        let (uri_a, uri_b) = (format!("/units/{a}/move"), format!("/units/{b}/move"));
        let (body_a, body_b) = (json!({"parent_id": b}), json!({"parent_id": a}));
        let (first, second) = tokio::join!(
            call(&app, "POST", &uri_a, "admin", Some(body_a)),
            call(&app, "POST", &uri_b, "admin", Some(body_b)),
        );
        let oks = [&first, &second].iter().filter(|(status, _)| *status == StatusCode::OK).count();
        assert_eq!(oks, 1, "đúng một lệnh dời được: {first:?} / {second:?}");
        let failed = if first.0 == StatusCode::OK { &second } else { &first };
        assert!(failed.0.is_client_error(), "lệnh thua bị từ chối, không lỗi máy chủ: {failed:?}");
        // Cây còn đi ngược lên gốc được từ cả hai nút (có vòng thì đường này không kết thúc / không tới gốc).
        for unit in [&a, &b] {
            let body = expect(
                &app,
                "GET",
                &format!("/units/{unit}/ancestors"),
                "admin",
                None,
                StatusCode::OK,
            )
            .await;
            let last = body["data"].as_array().unwrap().last().unwrap().clone();
            assert_eq!(last["id"], root().as_str(), "{body}");
        }
    })
    .await
    .unwrap();
}

/// `OrgNodes::has_node` quyết định một lần ghi (gắn tên miền) nên đọc bản mới nhất: nút vừa tạo sau khi bản sao đọc
/// đã đóng băng vẫn được thấy.
#[tokio::test]
async fn co_nut_doc_ban_moi_nhat() {
    use autoxide_kernel::unstable::tenancy::OrgNodes;
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        test.freeze_reads(app.database()).await.unwrap();
        let body = json!({"parent_id": tree.r1, "unit_type": "store", "name": "Late"});
        let created =
            expect(&app, "POST", "/units", "admin", Some(body), StatusCode::CREATED).await;
        let nodes = app.api::<dyn OrgNodes>().unwrap();
        let tenant = app.default_tenant();
        assert!(nodes.has_node(&tenant, org(&id(&created))).await.unwrap());
        assert!(!nodes.has_node(&tenant, OrgId::from_uuid(Uuid::now_v7())).await.unwrap());
    })
    .await
    .unwrap();
}
