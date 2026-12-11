//! Đổi loại nút (cả SQLite và Postgres): REST và MCP, luật loại (gốc, `tenant`, loại không có), hạn mức theo loại
//! (giữ chỗ loại mới trước, trả chỗ loại cũ sau), quyền, event, và lệnh song song.

use autoxide_kernel::unstable::db::SqlQueries as _;

use super::quota::{GENERAL, Slots, app_with, assert_ledger, new_unit_of, tool_refused};
use super::*;

async fn retype(app: &TestApp, who: &str, unit: &str, unit_type: &str) -> (StatusCode, Value) {
    let body = json!({"unit_type": unit_type});
    call(app, "PATCH", &format!("/units/{unit}"), who, Some(body)).await
}

fn kiosks(slots: &Slots) -> usize {
    slots.references(&format!("{GENERAL}.kiosk")).len()
}

fn stores(slots: &Slots) -> usize {
    slots.references(&format!("{GENERAL}.store")).len()
}

#[tokio::test]
async fn doi_loai_nut_doi_cho_theo_loai_va_ghi_event() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(5, &[]);
        let (app, root) = app_with(test, &slots).await;
        let unit = id(&new_unit_of(&app, &root, "store", "One", StatusCode::CREATED).await);
        let (status, body) = retype(&app, "admin", &unit, "kiosk").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["unit_type"], "kiosk");
        assert_eq!((stores(&slots), kiosks(&slots)), (0, 1));
        // Mức chung không đổi: vẫn đúng chỗ giữ lúc tạo nút.
        assert_eq!(slots.confirmed(), vec![format!("organizations.unit:{unit}")]);
        assert_ledger(&app, &slots).await;
        // Đổi lại qua MCP, cùng service.
        let client = app.mcp("admin").await.unwrap();
        let input = json!({"id": unit, "unit_type": "store"});
        let result = client.call_tool(tool("organizations.update_unit", input)).await.unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        assert_eq!(result.structured_content.unwrap()["data"]["unit_type"], "store");
        assert_eq!((stores(&slots), kiosks(&slots)), (1, 0));
        assert_ledger(&app, &slots).await;
        // Cùng loại: không đụng hạn mức.
        let calls = slots.calls_about(&unit);
        assert_eq!(retype(&app, "admin", &unit, "store").await.0, StatusCode::OK);
        assert_eq!(slots.calls_about(&unit), calls);
        // Audit thấy đổi loại: event `unit_updated` mang loại trước và sau.
        let sql =
            "SELECT payload FROM organizations_events WHERE name = 'organizations.unit_updated'";
        let rows: Vec<(String,)> =
            autoxide_testkit::all_tenants(app.database()).read().sql(sql).all().await.unwrap();
        let changes: Vec<(String, String)> = rows
            .iter()
            .map(|(payload,)| serde_json::from_str::<Value>(payload).unwrap())
            .map(|value| {
                let side = |name: &str| value[name]["unit_type"].as_str().unwrap().to_owned();
                (side("before"), side("after"))
            })
            .collect();
        assert!(changes.contains(&("store".to_owned(), "kiosk".to_owned())), "{changes:?}");
        assert!(changes.contains(&("kiosk".to_owned(), "store".to_owned())), "{changes:?}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_loai_bi_tu_choi_khong_cham_han_muc() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(5, &[]);
        let (app, root) = app_with(test, &slots).await;
        let unit = id(&new_unit_of(&app, &root, "store", "One", StatusCode::CREATED).await);
        let calls = slots.calls_about(&unit);
        // Loại không có trong khách.
        let (status, body) = retype(&app, "admin", &unit, "depot").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["code"], "organizations.unit_type_not_found", "{body}");
        // `tenant` dành cho gốc.
        let (status, body) = retype(&app, "admin", &unit, "tenant").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["errors"][0]["field"], "unit_type", "{body}");
        // Không có quyền sửa nút, hay có nhưng ở nhánh khác (REST và MCP).
        for (who, refused, code) in [
            ("reader", StatusCode::FORBIDDEN, "permission_denied"),
            ("elsewhere", StatusCode::NOT_FOUND, "organizations.unit_not_found"),
        ] {
            let (status, body) = retype(&app, who, &unit, "kiosk").await;
            assert_eq!((status, body["code"].as_str()), (refused, Some(code)), "{who}: {body}");
            let input = json!({"id": unit, "unit_type": "kiosk"});
            assert!(tool_refused(&app, who, "organizations.update_unit", input).await, "{who}");
        }
        assert_eq!(slots.calls_about(&unit), calls, "lệnh bị từ chối không đụng hạn mức");
        // Gốc giữ loại `tenant`.
        let (status, body) = retype(&app, "admin", &root, "kiosk").await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "org_root_immutable", "{body}");
        assert!(slots.calls_about(&root) == 0);
        let (_, now) = call(&app, "GET", &format!("/units/{unit}"), "admin", None).await;
        assert_eq!(now["data"]["unit_type"], "store");
        assert_ledger(&app, &slots).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn het_cho_loai_moi_thi_khong_doi_loai() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(5, &[("kiosk", 1)]);
        let (app, root) = app_with(test, &slots).await;
        let unit = id(&new_unit_of(&app, &root, "store", "One", StatusCode::CREATED).await);
        new_unit_of(&app, &root, "kiosk", "Two", StatusCode::CREATED).await;
        let (status, body) = retype(&app, "admin", &unit, "kiosk").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "limit_exceeded", "{body}");
        let (_, now) = call(&app, "GET", &format!("/units/{unit}"), "admin", None).await;
        assert_eq!(now["data"]["unit_type"], "store");
        assert_ledger(&app, &slots).await;
    })
    .await
    .unwrap();
}

/// Hai lệnh đổi loại cùng một nút cùng lúc (cùng đích và khác đích): mỗi lệnh 200 hay 409 `unit_changed`, sổ hạn mức
/// khớp loại cuối cùng của nút.
#[tokio::test]
async fn hai_lenh_doi_loai_dong_thoi() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(5, &[]);
        let (app, root) = app_with(test, &slots).await;
        let body = json!({"code": "depot", "name": "Depot"});
        expect(&app, "POST", "/unit-types", "admin", Some(body), StatusCode::CREATED).await;
        let unit = id(&new_unit_of(&app, &root, "store", "One", StatusCode::CREATED).await);
        for targets in [["kiosk", "kiosk"], ["depot", "store"], ["kiosk", "depot"]] {
            let (a, b) = tokio::join!(
                retype(&app, "admin", &unit, targets[0]),
                retype(&app, "admin", &unit, targets[1]),
            );
            for (status, body) in [a, b] {
                assert!(
                    status == StatusCode::OK
                        || (status == StatusCode::CONFLICT
                            && body["code"] == "organizations.unit_changed"),
                    "{targets:?}: {status} {body}"
                );
            }
            assert_ledger(&app, &slots).await;
        }
    })
    .await
    .unwrap();
}

/// Còn đúng một chỗ loại `kiosk`: đổi một nút sang `kiosk` và tạo nút `kiosk` cùng lúc — đúng một lệnh được.
#[tokio::test]
async fn doi_loai_va_tao_nut_cung_loai_khi_gan_het_cho() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(10, &[("kiosk", 1)]);
        let (app, root) = app_with(test, &slots).await;
        let unit = id(&new_unit_of(&app, &root, "store", "One", StatusCode::CREATED).await);
        let create = async {
            let body = json!({"parent_id": root, "unit_type": "kiosk", "name": "Two"});
            call(&app, "POST", "/units", "admin", Some(body)).await
        };
        let (changed, created) = tokio::join!(retype(&app, "admin", &unit, "kiosk"), create);
        let won = [changed.0 == StatusCode::OK, created.0 == StatusCode::CREATED];
        assert_eq!(won.iter().filter(|won| **won).count(), 1, "{changed:?} {created:?}");
        for (status, body) in [&changed, &created] {
            assert!(status.is_success() || body["code"] == "limit_exceeded", "{status} {body}");
        }
        assert_eq!(kiosks(&slots), 1);
        assert_ledger(&app, &slots).await;
    })
    .await
    .unwrap();
}

/// Đổi loại song song với lưu trữ / bỏ lưu trữ cùng nút: sổ hạn mức khớp dữ liệu dù thứ tự nào.
#[tokio::test]
async fn doi_loai_song_song_luu_tru() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(10, &[]);
        let (app, root) = app_with(test, &slots).await;
        let unit = id(&new_unit_of(&app, &root, "store", "One", StatusCode::CREATED).await);
        let status = async |target: &str| {
            let body = json!({"status": target});
            call(&app, "POST", &format!("/units/{unit}/status"), "admin", Some(body)).await
        };
        for target in ["kiosk", "store", "kiosk"] {
            let (changed, archived) =
                tokio::join!(retype(&app, "admin", &unit, target), status("archived"));
            for (status, body) in [changed, archived] {
                // Lưu trữ trước thì nút không ghi được nữa (`org_frozen`).
                assert!(
                    status == StatusCode::OK
                        || body["code"] == "org_frozen"
                        || body["code"] == "organizations.unit_changed",
                    "{status} {body}"
                );
            }
            assert_ledger(&app, &slots).await;
            assert_eq!(status("active").await.0, StatusCode::OK);
            assert_ledger(&app, &slots).await;
        }
    })
    .await
    .unwrap();
}

/// Đổi tên và đổi loại cùng một nút cùng lúc: cả hai khoá dòng gốc trước dòng nút, nên trên Postgres không deadlock;
/// cả hai đều được.
#[tokio::test]
async fn doi_ten_va_doi_loai_dong_thoi() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(10, &[]);
        let (app, root) = app_with(test, &slots).await;
        let unit = id(&new_unit_of(&app, &root, "store", "One", StatusCode::CREATED).await);
        for (round, target) in ["kiosk", "store", "kiosk", "store"].into_iter().enumerate() {
            let rename = async {
                let body = json!({"name": format!("Name {round}")});
                call(&app, "PATCH", &format!("/units/{unit}"), "admin", Some(body)).await
            };
            let (renamed, changed) = tokio::join!(rename, retype(&app, "admin", &unit, target));
            assert_eq!(renamed.0, StatusCode::OK, "{renamed:?}");
            assert_eq!(changed.0, StatusCode::OK, "{changed:?}");
            let (_, now) = call(&app, "GET", &format!("/units/{unit}"), "admin", None).await;
            assert_eq!(now["data"]["unit_type"], target);
            assert_eq!(now["data"]["name"], format!("Name {round}"));
            assert_ledger(&app, &slots).await;
        }
        // Loại rỗng: lỗi kiểm đầu vào, không phải "không có loại ``".
        let (status, body) = retype(&app, "admin", &unit, " ").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["errors"][0]["field"], "unit_type", "{body}");
    })
    .await
    .unwrap();
}

/// Đổi loại mà xác nhận chỗ loại mới lỗi: chỗ loại cũ vẫn được trả (không đếm đôi), lệnh đã ghi vẫn thành công.
#[tokio::test]
async fn loi_xac_nhan_loai_moi_van_tra_loai_cu() {
    TestDatabase::run(async |test| {
        let slots = Slots::new(5, &[]);
        let (app, root) = app_with(test, &slots).await;
        let unit = id(&new_unit_of(&app, &root, "store", "One", StatusCode::CREATED).await);
        slots.fail_next(&format!("confirm {GENERAL}.kiosk "));
        let (status, body) = retype(&app, "admin", &unit, "kiosk").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!((stores(&slots), kiosks(&slots)), (0, 1));
    })
    .await
    .unwrap();
}
