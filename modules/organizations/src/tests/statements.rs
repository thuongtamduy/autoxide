//! Số câu SQL của lệnh tạo nút, và kiểm "ghi được" của lệnh tạo / dời khi đã giữ khoá cây.
//!
//! Lệnh đổi cây khoá độc quyền dòng gốc trước (`OrgTree::lock`), rồi kiểm ghi bằng `require_write_at_unlocked`: không
//! khoá chia sẻ lại dòng gốc và nhánh. `kernel_org_units` được đọc bốn lần khi tạo nút: kiểm quyền trước khi giữ hạn mức
//! (cờ ghi được của nhánh cha), khoá gốc, kiểm lại nhánh cha, khoá gốc + đọc cha khi thêm (`OrgTree::insert`). Nhánh đóng băng vẫn bị từ chối như trước.

use super::*;

/// Câu SQL đọc (không ghi) bảng cây của kernel.
fn reads_tree(statements: &[String]) -> usize {
    statements
        .iter()
        .filter(|sql| sql.starts_with("SELECT") && sql.contains("FROM \"kernel_org_units\""))
        .count()
}

#[tokio::test]
async fn tao_nut_doc_cay_bon_lan() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let body = json!({"parent_id": tree.r1, "unit_type": "store", "name": "Store 2"});
        let (answer, statements) = app
            .statements(app.post("/api/v1/organizations/units").token("admin").json(body).send())
            .await;
        let answer = answer.unwrap();
        assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.json());
        assert_eq!(reads_tree(&statements), 4, "{statements:#?}");
        // Hai câu đầu (nhánh cha ghi được, loại nút có thật) chạy trước khi giữ hạn mức: người không được tạo không chiếm
        // chỗ. Gốc đã biết là có (nhớ sau lần hỏi đầu) nên khỏi query kiểm gốc.
        assert_eq!(statements.len(), 11, "{statements:#?}");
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

/// Đóng băng nhánh song song với tạo / dời nút vào nhánh đó: lệnh tạo / dời chờ khoá gốc, rồi đọc nhánh SAU khi lệnh
/// đóng băng commit, nên báo `org_frozen` — không có nút nào được thêm vào nhánh vừa đóng băng. Trên Postgres chứng minh
/// câu đọc nhánh (không khoá) chạy sau lúc chờ khoá gốc; trên SQLite lệnh chờ quyền ghi cả database.
#[tokio::test]
async fn dong_bang_song_song_voi_tao_va_doi_nut() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let r2_store = json!({"parent_id": tree.r2, "unit_type": "store", "name": "Store South"});
        let r2_store =
            id(&expect(&app, "POST", "/units", "admin", Some(r2_store), StatusCode::CREATED).await);
        let tenant = app.default_tenant();
        for attempt in ["create", "move"] {
            // Mở lại R1 cho lượt sau (lượt trước đã đóng băng nó).
            let transaction = tenant.db().begin_write().await.unwrap();
            OrgTree::set_writable(&transaction, tenant.id(), org(&tree.r1), true).await.unwrap();
            transaction.commit().await.unwrap();

            // Lệnh đóng băng giữ khoá gốc (như `POST /units/{id}/status`), chưa commit.
            let freeze = tenant.db().begin_write().await.unwrap();
            OrgTree::lock(&freeze, tenant.id()).await.unwrap();
            OrgTree::set_writable(&freeze, tenant.id(), org(&tree.r1), false).await.unwrap();
            let request = async {
                if attempt == "create" {
                    let body = json!({"parent_id": tree.s1, "unit_type": "store", "name": "Kiosk"});
                    call(&app, "POST", "/units", "admin", Some(body)).await
                } else {
                    let body = json!({"parent_id": tree.s1});
                    call(&app, "POST", &format!("/units/{r2_store}/move"), "admin", Some(body))
                        .await
                }
            };
            let release = async {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                freeze.commit().await.unwrap();
            };
            let ((status, body), ()) = tokio::join!(request, release);
            assert_eq!(
                (status, body["code"].as_str()),
                (StatusCode::FORBIDDEN, Some("org_frozen")),
                "{attempt}: {body}"
            );
        }
        let children = expect(
            &app,
            "GET",
            &format!("/units?parent_id={}", tree.s1),
            "admin",
            None,
            StatusCode::OK,
        )
        .await;
        assert_eq!(children["data"], json!([]), "{children}");
    })
    .await
    .unwrap();
}

/// Trang danh sách nút: số câu SQL không tăng theo số nút trên trang (không N+1 khi dựng từng dòng — loại, cha, phạm
/// vi). Đếm bằng `TestDatabase::statements`: mọi câu qua `Database` mở từ database của test, đọc lẫn ghi.
#[tokio::test]
async fn trang_danh_sach_nut_khong_tang_cau_sql_theo_so_dong() {
    TestDatabase::run(async |test| {
        let app = build(test, |builder| builder).await;
        let tree = tree(&app).await;
        let page = async || {
            // Lần đầu làm nóng (bộ nhớ đệm quyền, gốc đã biết); đo lần sau.
            let _ = call(&app, "GET", "/units?limit=100", "admin", None).await;
            let ((status, body), statements) =
                test.statements(call(&app, "GET", "/units?limit=100", "admin", None)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            (body["data"].as_array().unwrap().len(), statements)
        };
        let (few, small) = page().await;
        for n in 0..40 {
            let body =
                json!({"parent_id": tree.s1, "unit_type": "store", "name": format!("Kiosk {n}")});
            expect(&app, "POST", "/units", "admin", Some(body), StatusCode::CREATED).await;
        }
        let (many, large) = page().await;
        assert_eq!((few, many), (4, 44));
        assert!(!small.is_empty(), "the measurement saw no statement");
        assert_eq!(small.len(), large.len(), "{small:#?}\n{large:#?}");
    })
    .await
    .unwrap();
}
