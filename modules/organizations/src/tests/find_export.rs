//! Tìm kiếm chung (`GET /kernel/find`) và xuất CSV (`organizations.units`): đúng những nút danh sách cho người đó xem.
//! Cả SQLite và Postgres.

use std::sync::Arc;

use autoxide_kernel::unstable::storage::Storage;
use autoxide_testkit::MemoryStorage;

use super::*;

/// App có `north` chỉ thấy nhánh R1 của cây mẫu.
async fn north(test: &TestDatabase) -> (TestApp, Tree) {
    let app = build(test, |builder| builder).await;
    let tree = tree(&app).await;
    let r1 = org(&tree.r1);
    let app = build(test, move |builder| {
        let read = [("organizations.units.read", Scope::Subtree)];
        builder
            .member("north", 5, r1, &read)
            .user("nobody", 6, &["organizations.groups.manage"])
            .provide::<dyn Storage>(Arc::new(MemoryStorage::new()))
            .publish_users()
    })
    .await;
    (app, tree)
}

async fn found(app: &TestApp, who: &str, query: &str) -> Vec<String> {
    let path = format!("/api/v1/kernel/find?q={query}");
    let answer = app.get(&path).token(who).send().await.unwrap();
    let body = answer.json();
    assert_eq!(answer.status_code(), StatusCode::OK, "{body}");
    let mut titles: Vec<String> = body["data"]["groups"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|group| group["kind"] == "organizations.unit")
        .flat_map(|group| group["items"].as_array().unwrap().clone())
        .map(|item| item["title"].as_str().unwrap().to_owned())
        .collect();
    titles.sort();
    titles
}

#[tokio::test]
async fn tim_kiem_chung_dung_pham_vi() {
    TestDatabase::run(async |test| {
        let (app, tree) = north(test).await;
        assert_eq!(found(&app, "admin", "region").await, ["Region North", "Region South"]);
        assert_eq!(found(&app, "north", "region").await, ["Region North"]);
        assert_eq!(found(&app, "north", "ha%20noi").await, ["Store Hà Nội"]);
        assert_eq!(found(&app, "nobody", "region").await, [""; 0]);
        // Đang chọn một đơn vị: chỉ trong nhánh đó.
        let query = format!("region&org_id={}", tree.r2);
        assert_eq!(found(&app, "admin", &query).await, ["Region South"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn xuat_csv_dung_pham_vi() {
    TestDatabase::run(async |test| {
        let (app, tree) = north(test).await;
        let export = async |who: &str, filters: Value| {
            let body = json!({"exporter": "organizations.units", "filters": filters});
            let created =
                app.post("/api/v1/kernel/exports").token(who).json(body).send().await.unwrap();
            if created.status_code() != StatusCode::CREATED {
                return (created.status_code(), created.text());
            }
            while app.run_jobs().await.unwrap() > 0 {}
            let id = created.json()["data"]["id"].as_str().unwrap().to_owned();
            let path = format!("/api/v1/kernel/exports/{id}/download");
            let file = app.get(&path).token(who).send().await.unwrap();
            (file.status_code(), file.text())
        };
        let (status, file) = export("north", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{file}");
        assert_eq!(file.trim().lines().count(), 3, "tên cột + R1 + S1: {file}");
        assert!(file.contains(&format!("{},{},store,Store Hà Nội,", tree.s1, tree.r1)), "{file}");
        assert!(!file.contains(&tree.r2) && !file.contains("Region South"), "{file}");
        // Bộ lọc chỉ làm hẹp: nhánh ngoài phạm vi, hay cả cây, không cho thấy thêm nút nào.
        for (filters, rows) in [
            (json!({"under": tree.r1}), 1),
            (json!({"under": tree.r2}), 0),
            (json!({"under": root()}), 2),
            (json!({"unit_type": "store", "status": "active"}), 1),
            (json!({"status": "archived"}), 0),
        ] {
            let (status, file) = export("north", filters.clone()).await;
            assert_eq!(status, StatusCode::OK, "{file}");
            assert_eq!(file.trim().lines().count(), rows + 1, "{filters}: {file}");
            assert!(!file.contains("Region South"), "{file}");
        }
        let (status, file) = export("nobody", json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{file}");
    })
    .await
    .unwrap();
}
