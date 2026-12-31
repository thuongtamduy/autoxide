//! Lọc file theo bản ghi (`GET /files?attached_to=…`, tool `list_files`; cả hai database): chỉ trả lời cho người xem được bản ghi, theo
//! đúng luật của `usages`. Người không xem được nhận câu trả lời giống hệt câu của một bản ghi không có file nào.

use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};

use super::tests::{app, attach};
use crate::edit::tests::{picture, tool};

/// Câu trả lời của danh sách lọc theo `record`: trạng thái và thân nguyên chữ.
async fn listed(app: &TestApp, who: &str, record: &str, more: &str) -> (StatusCode, String) {
    let path = format!("/api/v1/files?attached_to={record}{more}");
    let answer = app.get(&path).token(who).send().await.unwrap();
    (answer.status_code(), answer.text())
}

/// ID các file trong một câu trả lời 200.
fn ids((status, body): (StatusCode, String)) -> Vec<String> {
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    let id = |file: &Value| file["id"].as_str().unwrap().to_owned();
    body["data"].as_array().unwrap().iter().map(id).collect()
}

#[tokio::test]
async fn khong_do_duoc_ban_ghi_qua_bo_loc() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.tenant("a").await.unwrap();
        let mine = picture(&app, "ada", "a.png").await;
        let hers = picture(&app, "eve", "b.png").await;
        // `shop.item:1` ai có quyền đọc hàng cũng thấy; `secret` chỉ `founder` thấy; `gone` không còn; `care.case` không ai đăng ký
        // loại. Bản ghi `shop.item:empty` xem được mà không có file nào: mốc để so.
        let hidden = ["shop.item:secret", "shop.item:gone", "care.case:7"];
        for record in hidden.iter().chain(&["shop.item:1"]) {
            attach(&app, &tenant, record, &mine).await;
            attach(&app, &tenant, record, &hers).await;
        }
        let labels = app.patch(&format!("/api/v1/files/{mine}/labels")).token("ada");
        let labelled = labels.json(json!({"add": ["tea"]})).send().await.unwrap();
        assert_eq!(labelled.status_code(), StatusCode::OK, "{}", labelled.text());
        // Con trỏ thật của một danh sách không lọc: đi tiếp từ đó cũng phải như nhau.
        let first = app.get("/api/v1/files?limit=1").token("boss").send().await.unwrap().json();
        let cursor = first["pagination"]["next_cursor"].as_str().unwrap();
        let queries = [
            String::new(),
            "&count=true".to_owned(),
            "&count=true&limit=1&order=asc".to_owned(),
            "&q=a&content_type=image/&count=true".to_owned(),
            "&label=tea&count=true".to_owned(),
            format!("&owner_id={}&count=true", uuid::Uuid::from_u128(0xada)),
            format!("&limit=1&cursor={cursor}"),
            "&cursor=broken".to_owned(),
            "&limit=0&scan_status=odd".to_owned(),
        ];
        for more in &queries {
            let empty = listed(&app, "boss", "shop.item:empty", more).await;
            assert!(
                more.contains("broken") || more.contains("odd") || ids(empty.clone()).is_empty()
            );
            // Bản ghi có file mà người gọi không xem được, và bản ghi của module không có thật: như mốc, từng chữ. `boss` có
            // `files.manage`: xem được mọi file, vẫn không hỏi được bản ghi mình không xem được. `eve`: hàng xem được, hàng kín thì không.
            for record in hidden.iter().chain(&["nope.thing:1"]) {
                assert_eq!(listed(&app, "boss", record, more).await, empty, "{record} {more}");
                let own = listed(&app, "eve", "shop.item:empty", more).await;
                assert_eq!(listed(&app, "eve", record, more).await, own, "{record} {more}");
            }
            // `ada` không có quyền đọc hàng: mọi khoá đều như nhau, kể cả bản ghi đang dùng ảnh của ada.
            for record in hidden.iter().chain(&["shop.item:1", "shop.item:empty"]) {
                assert_eq!(listed(&app, "ada", record, more).await, empty, "{record} {more}");
            }
        }
        // Người quản lý file mà quyền đọc hàng chỉ ở một nhánh, hay của key chỉ cho vài bản ghi: chưa phải xem được.
        let empty = listed(&app, "boss", "shop.item:empty", "&count=true").await;
        for who in ["branch", "fenced"] {
            for record in ["shop.item:1", "shop.item:empty"] {
                assert_eq!(listed(&app, who, record, "&count=true").await, empty, "{who} {record}");
            }
        }
        let count = listed(&app, "ada", "shop.item:1", "&count=true").await.1;
        assert_eq!(serde_json::from_str::<Value>(&count).unwrap()["pagination"]["total"], 0);

        // Xem được bản ghi: file của mình; người quản lý: file của mọi người.
        assert_eq!(ids(listed(&app, "eve", "shop.item:1", "").await), [hers.as_str()]);
        assert_eq!(
            ids(listed(&app, "boss", "shop.item:1", "").await),
            [hers.clone(), mine.clone()]
        );
        assert_eq!(ids(listed(&app, "founder", hidden[0], "&q=a").await), [mine.as_str()]);

        // Tool MCP: cùng câu trả lời.
        for (who, record, found) in [
            ("ada", "shop.item:1", vec![]),
            ("boss", "shop.item:secret", vec![]),
            ("boss", "care.case:7", vec![]),
            ("eve", "shop.item:1", vec![hers.clone()]),
            ("founder", "shop.item:secret", vec![hers.clone(), mine.clone()]),
        ] {
            let ask = async |record: &str| {
                let input = json!({"attached_to": record, "count": true});
                tool(&app, who, "list_files", input).await.unwrap()
            };
            let answer = ask(record).await;
            assert_eq!(ids((StatusCode::OK, answer.to_string())), found, "{who} {record}");
            if found.is_empty() {
                assert_eq!(answer, ask("shop.item:empty").await, "{who} {record}");
            }
        }

        // Thiếu quyền ở `files` là 403 trước mọi thứ; khoá sai dạng là 422, xem được gì cũng vậy.
        assert_eq!(listed(&app, "nobody", "shop.item:1", "").await.0, StatusCode::FORBIDDEN);
        for who in ["ada", "boss"] {
            let (status, body) = listed(&app, who, "nope", "").await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert!(body.contains("attached_to"), "{body}");
        }
    })
    .await
    .unwrap();
}

/// Hai khách có bản ghi cùng khoá: mỗi bên chỉ thấy file của mình.
#[tokio::test]
async fn hai_khach_cung_khoa_ban_ghi() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let (a, c) = (app.tenant("a").await.unwrap(), app.tenant("c").await.unwrap());
        let ours = picture(&app, "ada", "a.png").await;
        let theirs = picture(&app, "cat", "a.png").await;
        attach(&app, &a, "shop.item:1", &ours).await;
        assert!(ids(listed(&app, "cat", "shop.item:1", "").await).is_empty());
        attach(&app, &c, "shop.item:1", &theirs).await;
        assert_eq!(ids(listed(&app, "cat", "shop.item:1", "").await), [theirs]);
        assert_eq!(ids(listed(&app, "boss", "shop.item:1", "").await), [ours]);
    })
    .await
    .unwrap();
}

/// Số câu truy vấn không theo số file, và bằng nhau dù bản ghi xem được hay không.
#[tokio::test]
async fn so_truy_van_khong_theo_so_file() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let tenant = app.tenant("a").await.unwrap();
        for index in 0..4 {
            let id = picture(&app, "ada", &format!("{index}.png")).await;
            attach(&app, &tenant, "shop.item:many", &id).await;
            attach(&app, &tenant, "shop.item:secret", &id).await;
            if index == 0 {
                attach(&app, &tenant, "shop.item:one", &id).await;
            }
        }
        // Lượt đầu làm ấm các bản nhớ của app, không tính.
        ids(listed(&app, "boss", "shop.item:one", "").await);
        let mut counts = Vec::new();
        for (record, files) in [("one", 1), ("many", 4), ("empty", 0), ("secret", 0)] {
            let record = format!("shop.item:{record}");
            let (answer, run) = test.statements(listed(&app, "boss", &record, "")).await;
            assert_eq!(ids(answer).len(), files, "{record}");
            counts.push(run.iter().filter(|sql| sql.contains("files_")).count());
        }
        assert_eq!(counts, [1; 4]);
    })
    .await
    .unwrap();
}
