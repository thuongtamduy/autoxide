//! Importer mẫu `notes.notes` qua khung nhập của kernel (`/api/v1/kernel/imports`): dry run báo lỗi đúng dòng và không
//! ghi, nhập thật ghi đúng ghi chú (qua cùng hàm ghi của REST: event, nút, người sở hữu), nhập lại cùng file không
//! trùng, không có `notes.write` thì bị từ chối, khách khác không thấy lượt nhập. Trên database gate đang chọn (gate
//! chạy cả SQLite và Postgres).

use autoxide_kernel::access::Scope;
use autoxide_kernel::tenancy::root_of;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::{Method, StatusCode};
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::Value;

use crate::tests::rest;

const BASE: &str = "/api/v1/kernel/imports";

/// Chạy job tới khi hết việc tới hạn (worker test chạy một job mỗi lượt; lịch của kernel cũng chiếm lượt).
async fn drain(app: &TestApp) {
    for _ in 0..20 {
        if app.run_jobs().await.unwrap() == 0 {
            return;
        }
    }
    panic!("jobs keep running");
}

async fn app(test: &TestDatabase) -> TestApp {
    let root = root_of(DEFAULT_TENANT);
    TestApp::builder(test)
        .member("ada", 0xada, root, &[("notes.read", Scope::Own), ("notes.write", Scope::Own)])
        .member("reader", 0x4ead, root, &[("notes.read", Scope::Tenant)])
        .module(crate::module())
        .tenant("beta")
        .user_in("beta", "eve", 0xe7e, &["notes.write", "kernel.imports.manage"])
        // Lượt nhập kiểm lại người nhập trước mỗi lô qua bộ xác thực của module.
        .publish_users()
        .build()
        .await
        .unwrap()
}

/// Bắt đầu nhập `csv` bằng importer `notes.notes`, chạy job, trả lượt nhập.
async fn import(app: &TestApp, who: &str, csv: &str, dry_run: bool) -> Value {
    let answer = app
        .request(Method::POST, &format!("{BASE}?importer=notes.notes&dry_run={dry_run}"))
        .token(who)
        .bytes(csv.as_bytes().to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
    let id = answer.json()["data"]["id"].as_str().unwrap().to_owned();
    drain(app).await;
    let answer = app.request(Method::GET, &format!("{BASE}/{id}")).token(who).send().await.unwrap();
    assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    answer.json()["data"].clone()
}

/// Lỗi của lượt `id`: (dòng, cột, mã).
async fn errors(app: &TestApp, who: &str, id: &str) -> Vec<(i64, Option<String>, String)> {
    let answer =
        app.request(Method::GET, &format!("{BASE}/{id}/errors")).token(who).send().await.unwrap();
    answer.json()["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|error| {
            (
                error["row"].as_i64().unwrap(),
                error["column"].as_str().map(str::to_owned),
                error["code"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

async fn titles(app: &TestApp, who: &str) -> Vec<String> {
    let (status, page) = rest(app, "GET", "?order=asc", who, None).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| note["title"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn nhap_ghi_chu_tu_csv() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let long = "x".repeat(201);
        let stranger = uuid::Uuid::now_v7();
        let csv = format!(
            "Title,Body,org_id\nĐi chợ,\"Sữa, trứng\",\n,không tên,\n{long},quá dài,\nHọp,Thứ hai,{stranger}\nĐọc sách,,\n"
        );

        // Dry run: lỗi đúng dòng (tiêu đề là dòng 1), không ghi gì.
        let checked = import(&app, "ada", &csv, true).await;
        assert_eq!(checked["status"], "succeeded", "{checked}");
        assert_eq!((checked["rows_valid"].as_i64(), checked["rows_failed"].as_i64()), (Some(2), Some(3)));
        assert_eq!(checked["rows_written"], 0);
        let found = errors(&app, "ada", checked["id"].as_str().unwrap()).await;
        assert_eq!(found[0], (3, Some("title".to_owned()), "required".to_owned()));
        assert_eq!(found[1], (4, Some("title".to_owned()), "length".to_owned()));
        // Nút không thuộc phạm vi của người nhập: cả dòng bị từ chối như REST từ chối.
        assert_eq!(found[2].0, 5);
        assert_eq!(found[2].1, None);
        assert!(titles(&app, "ada").await.is_empty());

        // Nhập thật: hai ghi chú hợp lệ được ghi, của người nhập, ở nút gốc.
        let done = import(&app, "ada", &csv, false).await;
        assert_eq!(done["rows_written"], 2, "{done}");
        assert_eq!(titles(&app, "ada").await, ["Đi chợ", "Đọc sách"]);
        let (_, page) = rest(&app, "GET", "?order=asc", "ada", None).await;
        assert_eq!(page["data"][0]["body"], "Sữa, trứng");

        // Nhập lại cùng file: không trùng — tên đã có thì báo `notes.title_taken`, không ghi thêm.
        let again = import(&app, "ada", &csv, false).await;
        assert_eq!(again["rows_written"], 0, "{again}");
        let repeated = errors(&app, "ada", again["id"].as_str().unwrap()).await;
        assert!(repeated.contains(&(2, None, "notes.title_taken".to_owned())), "{repeated:?}");
        assert!(repeated.contains(&(6, None, "notes.title_taken".to_owned())), "{repeated:?}");
        assert_eq!(titles(&app, "ada").await.len(), 2);

        // Hai dòng cùng tên trong một file: dòng sau bị từ chối lúc ghi, dòng trước vẫn vào.
        let twins = import(&app, "ada", "title\nSổ tay\nSổ tay\n", false).await;
        assert_eq!((twins["rows_written"].as_i64(), twins["rows_failed"].as_i64()), (Some(1), Some(1)), "{twins}");
        let twin_errors = errors(&app, "ada", twins["id"].as_str().unwrap()).await;
        assert_eq!(twin_errors, [(3, None, "notes.title_taken".to_owned())]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_co_quyen_ghi_hay_khac_khach_thi_khong_duoc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        // Không có `notes.write`: không thấy importer, không bắt đầu được.
        let answer = app
            .request(Method::GET, &format!("{BASE}/importers"))
            .token("reader")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.json()["data"], serde_json::json!([]));
        let answer = app
            .request(Method::POST, &format!("{BASE}?importer=notes.notes"))
            .token("reader")
            .bytes(b"title\nx\n".to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::FORBIDDEN, "{}", answer.text());
        assert_eq!(answer.json()["code"], "permission_denied");

        // Khách khác (kể cả quản trị nhập của khách đó) không thấy lượt nhập, không thấy ghi chú đã nhập.
        let done = import(&app, "ada", "title\nRiêng tư\n", false).await;
        let id = done["id"].as_str().unwrap();
        let answer =
            app.request(Method::GET, &format!("{BASE}/{id}")).token("eve").send().await.unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
        let answer = app.request(Method::GET, BASE).token("eve").send().await.unwrap();
        assert_eq!(answer.json()["data"], serde_json::json!([]));
        let answer = app
            .request(Method::GET, &format!("{BASE}/{id}/errors/download"))
            .token("eve")
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), StatusCode::NOT_FOUND);
        let eve = import(&app, "eve", "title\nCủa beta\n", false).await;
        assert_eq!(eve["rows_written"], 1, "{eve}");
        assert_eq!(titles(&app, "ada").await, ["Riêng tư"]);
    })
    .await
    .unwrap();
}
