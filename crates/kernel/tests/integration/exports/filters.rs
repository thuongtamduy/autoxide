//! Bộ lọc của lượt xuất: lọc đủ mọi trang, sai thì 422 báo hết một lần và không xếp lượt nào, giá trị chỉ người xuất thấy và không ra
//! event / job, exporter đổi khai báo thì lượt hỏng chứ không ra file rộng hơn. Chạy trên cả SQLite và Postgres.

use super::*;

const SECRET: &str = "Nguyễn Thị Ẩn";

async fn start(bench: &Bench, token: &str, filters: Value) -> (StatusCode, Value) {
    let body = json!({"exporter": "lab.items", "filters": filters});
    let answer = bench.app.post(BASE).token(token).json(body).send().await.unwrap();
    (answer.status_code(), answer.json())
}

#[tokio::test]
async fn loc_moi_trang_va_giu_bo_loc_cung_luot() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(250).await;
        bench.seed("acme", [(SECRET.to_owned(), None), ("other".to_owned(), None)]).await;
        bench.seed("beta", [(SECRET.to_owned(), None)]).await;

        let listed = bench.send(Method::GET, "ada", "/exporters").await.1;
        let filters = &listed["data"][0]["filters"];
        assert_eq!((&filters[0]["name"], &filters[0]["many"]), (&json!("name"), &json!(true)));
        assert_eq!(filters[1]["type"], "choice");
        assert_eq!(filters[1]["choices"], json!(["some", "none"]), "{listed}");

        // Nhiều trang: trang sau vẫn lọc.
        let (status, created) = start(&bench, "ada", json!({"stock": "some"})).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        bench.drain().await;
        let row = bench.row(created["data"]["id"].as_str().unwrap()).await.unwrap();
        assert_eq!((&row["status"], &row["rows"]), (&json!("succeeded"), &json!(250)), "{row}");

        // Loại job riêng: bản cũ không biết bộ lọc thì không giành được.
        let kind = "SELECT COUNT(*) FROM kernel_jobs WHERE kind = 'kernel.run_filtered_export'";
        assert_eq!(bench.count(kind).await, 1);

        // Hai bộ lọc cùng lúc: khớp cả hai. Khách khác không lọt vào.
        let given = json!({"name": [SECRET, "item-0001"], "stock": "none"});
        let (_, created) = start(&bench, "ada", given.clone()).await;
        assert_eq!(created["data"]["filters"], given, "{created}");
        bench.drain().await;
        let id = created["data"]["id"].as_str().unwrap();
        let (_, file) = bench.download("ada", id).await;
        assert_eq!(file, format!("\u{feff}name,qty,cost\r\n{SECRET},,7\r\n"));

        // Người xuất xem lại được; người quản lý lượt xuất thấy lượt, không thấy giá trị.
        let path = format!("/{id}");
        assert_eq!(bench.send(Method::GET, "ada", &path).await.1["data"]["filters"], given);
        let seen = bench.send(Method::GET, "boss", &path).await.1;
        assert_eq!(seen["data"]["filters"], Value::Null, "{seen}");
        let all = bench.send(Method::GET, "boss", "").await.1;
        assert!(!all.to_string().contains(SECRET), "{all}");

        // Người "xem như" ada, và key của ada thiếu quyền của exporter: thấy lượt, không thấy giá trị.
        for token in ["ada-viewed", "ada-weak"] {
            let seen = bench.send(Method::GET, token, &path).await.1;
            assert_eq!(seen["data"]["id"], id, "{token}: {seen}");
            assert_eq!(seen["data"]["filters"], Value::Null, "{token}: {seen}");
        }

        // Giá trị chỉ nằm ở dòng của lượt: không ở event, không ở job; bản dữ liệu cá nhân chỉ nêu tên bộ lọc.
        for (table, column) in [("kernel_events", "payload"), ("kernel_jobs", "payload")] {
            let sql = format!(
                "SELECT COUNT(*) FROM {table} WHERE CAST({column} AS text) LIKE '%{SECRET}%'"
            );
            assert_eq!(bench.count(&sql).await, 0, "{table}");
        }
        let tenant = bench.app.tenant("acme").await.unwrap();
        let person = Uuid::from_u128(ADA);
        let part = bench.app.modules().personal_data().export(&tenant, person).await.unwrap();
        assert_eq!(part["kernel"]["exports"][1]["filters"], json!(["name", "stock"]), "{part:?}");
        assert!(!format!("{part:?}").contains(SECRET));

        // Xoá lượt: bộ lọc đi cùng.
        assert_eq!(bench.send(Method::DELETE, "ada", &path).await.0, StatusCode::NO_CONTENT);
        let left = format!("SELECT COUNT(*) FROM kernel_exports WHERE filters LIKE '%{SECRET}%'");
        assert_eq!(bench.count(&left).await, 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bo_loc_sai_bi_tu_choi_o_rest_va_mcp() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        let wrong = json!({"stock": "maybe", "name": ["ok", ""], "tenant_id": "x"});
        let (status, body) = start(&bench, "ada", wrong.clone()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let fields = |body: &Value| -> Vec<(String, String)> {
            let text = |value: &Value| value.as_str().unwrap().to_owned();
            let errors = body["errors"].as_array().unwrap();
            errors.iter().map(|error| (text(&error["field"]), text(&error["code"]))).collect()
        };
        let expected = [
            ("filters.name[1]", "required"),
            ("filters.stock", "one_of"),
            ("filters.tenant_id", "unknown_filter"),
        ]
        .map(|(field, code)| (field.to_owned(), code.to_owned()));
        assert_eq!(fields(&body), expected, "{body}");
        // Thiếu quyền thì báo thiếu quyền, không kể exporter nhận bộ lọc nào.
        assert_eq!(start(&bench, "guest", wrong.clone()).await.0, StatusCode::FORBIDDEN);

        let mcp = bench.app.mcp("ada").await.unwrap();
        let input = json!({"exporter": "lab.items", "filters": wrong});
        let answer = mcp.call_tool(tool("kernel.create_export", input)).await.unwrap();
        assert_eq!(fields(&answer.structured_content.unwrap()), expected);
        assert_eq!(bench.count("SELECT COUNT(*) FROM kernel_exports").await, 0);

        let input = json!({"exporter": "lab.items", "filters": {"stock": "none"}});
        let answer = mcp.call_tool(tool("kernel.create_export", input)).await.unwrap();
        let created = answer.structured_content.unwrap();
        assert_eq!(created["data"]["filters"], json!({"stock": "none"}), "{created}");
        mcp.cancel().await.unwrap();
    })
    .await
    .unwrap();
}

/// Exporter bỏ một bộ lọc trong lúc lượt chờ (nâng cấp): lượt hỏng, không ra file thiếu bộ lọc đó.
#[tokio::test]
async fn exporter_doi_bo_loc_thi_luot_dang_cho_hong() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(3).await;
        for kept in ["{\"gone\":\"x\"}", "not json"] {
            let (_, created) = start(&bench, "ada", json!({"stock": "none"})).await;
            let id = created["data"]["id"].as_str().unwrap();
            let sql =
                format!("UPDATE kernel_exports SET filters = '{kept}' WHERE status = 'queued'");
            bench.execute(&sql).await;
            bench.drain().await;
            let row = bench.row(id).await.unwrap();
            assert_eq!(row["status"], "failed", "{row}");
            assert_eq!(row["error"], "export_filters_changed", "{row}");
        }
        assert!(bench.files().await.is_empty());
    })
    .await
    .unwrap();
}

/// Handler quên một bộ lọc đã gửi: lượt hỏng ngay, không ra file rộng hơn.
#[tokio::test]
async fn handler_quen_bo_loc_thi_luot_hong() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(3).await;
        let (status, created) = start(&bench, "ada", json!({"forgotten": true})).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        bench.drain().await;
        let row = bench.row(created["data"]["id"].as_str().unwrap()).await.unwrap();
        assert_eq!(row["status"], "failed", "{row}");
        assert_eq!(row["error"], "export_job_failed", "{row}");
        assert!(bench.files().await.is_empty());
    })
    .await
    .unwrap();
}

/// Handler chỉ đọc bộ lọc ở trang đầu: tới trang sau thì lượt hỏng, không ra file mà phần sau không lọc.
#[tokio::test]
async fn handler_quen_bo_loc_o_trang_sau_thi_luot_hong() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(3).await;
        // Một trang: đã đọc ở trang đó nên xong.
        for (more, status) in [(0, "succeeded"), (250, "failed")] {
            bench.numbered(more).await;
            let (_, created) = start(&bench, "ada", json!({"first_page": true})).await;
            bench.drain().await;
            let row = bench.row(created["data"]["id"].as_str().unwrap()).await.unwrap();
            assert_eq!(row["status"], status, "{row}");
        }
        assert_eq!(bench.files().await.len(), 1, "chỉ file của lượt đầu");
    })
    .await
    .unwrap();
}

/// API key "chỉ bản ghi đã chọn" hay chỉ một đơn vị của chính người xuất: thấy lượt, không thấy giá trị lọc, ở mọi đường — kể cả lượt
/// chính nó tạo. Key thường của cùng người, cùng quyền thì thấy.
#[tokio::test]
async fn key_hep_khong_thay_gia_tri_loc() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        let given = json!({"name": [SECRET]});
        let (status, created) = start(&bench, "ada", given.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["data"]["id"].as_str().unwrap().to_owned();
        let query = format!("{{ kernel_get_export(id: \"{id}\") {{ id filters }} }}");
        for (token, shown) in [("ada-key", true), ("ada-fenced", false), ("ada-unit", false)] {
            let expected = if shown { given.clone() } else { Value::Null };
            let one = bench.send(Method::GET, token, &format!("/{id}")).await.1;
            assert_eq!((&one["data"]["id"], &one["data"]["filters"]), (&json!(id), &expected));
            let all = bench.send(Method::GET, token, "").await.1;
            assert_eq!(all["data"][0]["filters"], expected, "{token}: {all}");

            let mcp = bench.app.mcp(token).await.unwrap();
            let seen = mcp.call_tool(tool("kernel.get_export", json!({"id": id}))).await.unwrap();
            let seen = seen.structured_content.unwrap();
            assert_eq!(seen["data"]["filters"], expected, "{token}: {seen}");
            let seen = mcp.call_tool(tool("kernel.list_exports", json!({}))).await.unwrap();
            let seen = seen.structured_content.unwrap();
            assert_eq!(seen["data"][0]["filters"], expected, "{token}: {seen}");
            mcp.cancel().await.unwrap();

            let asked = bench.app.post("/api/v1/graphql").token(token);
            let answer = asked.json(json!({"query": query})).send().await.unwrap().json();
            let found = &answer["data"]["kernel_get_export"];
            assert_eq!((&found["id"], &found["filters"]), (&json!(id), &expected), "{answer}");
        }
        for token in ["ada-fenced", "ada-unit"] {
            let (status, own) = start(&bench, token, given.clone()).await;
            assert_eq!(status, StatusCode::CREATED, "{own}");
            assert_eq!(own["data"]["filters"], Value::Null, "{own}");
        }
    })
    .await
    .unwrap();
}

/// Lỗi của handler chép giá trị lọc (tham số, câu, mã, nguyên nhân gốc): không chỗ nào giữ lại giá trị — dòng của lượt mà người quản lý
/// xem được, event, job.
#[tokio::test]
async fn loi_cua_handler_khong_mang_gia_tri_loc() {
    TestDatabase::run(async |test| {
        let bench = bench(test).await;
        bench.numbered(1).await;
        for (how, code) in [
            ("refused", Some("lab.name_not_found")),
            ("built", Some("export_handler_failed")),
            ("code", Some("export_handler_failed")),
            ("broken", None),
            ("down", None),
            // Tín hiệu cho hàng đợi: lượt chờ, không hỏng.
            ("moving", None),
            ("put_off", None),
        ] {
            let (status, created) =
                start(&bench, "ada", json!({"name": [SECRET], "fails": how})).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            // Lỗi của máy chủ: job còn chạy lại, lỗi của lần đầu nằm ở `last_error`.
            bench.drain().await;
            let id = created["data"]["id"].as_str().unwrap();
            assert_eq!(bench.row(id).await.unwrap()["error"], json!(code), "{how}");
            let seen = bench.send(Method::GET, "boss", &format!("/{id}")).await.1;
            assert!(!seen.to_string().contains(SECRET), "{how}: {seen}");
            if how == "refused" {
                assert_eq!(seen["data"]["error"]["message"], "There is no item `•••`.");
            }
            let end = format!("/{id}");
            assert_eq!(bench.send(Method::DELETE, "ada", &end).await.0, StatusCode::NO_CONTENT);
        }
        let failed = "SELECT COUNT(*) FROM kernel_jobs WHERE last_error IS NOT NULL";
        assert_eq!(bench.count(failed).await, 2, "hai lỗi máy chủ đã ghi vào job");
        for (table, column) in [("kernel_events", "payload"), ("kernel_jobs", "last_error")] {
            let sql = format!(
                "SELECT COUNT(*) FROM {table} WHERE CAST({column} AS text) LIKE '%{SECRET}%'"
            );
            assert_eq!(bench.count(&sql).await, 0, "{table}");
        }
    })
    .await
    .unwrap();
}
