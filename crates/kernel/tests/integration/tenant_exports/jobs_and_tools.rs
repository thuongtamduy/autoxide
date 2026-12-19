//! Xuất dữ liệu khách — job ghi bù event, huỷ lúc đang ghi file, tool MCP cùng quyền với REST. Dùng chung dựng sẵn
//! của `super`.

use super::*;

/// Người làm đầy đủ (người, API key, đường vào, loại) của các event `name` trong database của khách `tenant`.
async fn full_actors(tenant: &TenantContext, name: &str) -> Vec<String> {
    let select = Query::select()
        .columns(
            ["actor_user_id", "actor_api_key_id", "actor_access", "actor_access_id", "actor_kind"]
                .map(Alias::new),
        )
        .from(Alias::new("kernel_events"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
        .and_where(Expr::col(Alias::new("name")).eq(name))
        .to_owned();
    let rows = tenant.database().read().query_all(&select).await.unwrap();
    rows.iter()
        .map(|row| {
            let id = |column| row.try_get::<Option<Uuid>>("", column).unwrap();
            let text = |column| row.try_get::<Option<String>>("", column).unwrap();
            format!(
                "{:?} {:?} {:?} {:?} {:?}",
                id("actor_user_id"),
                id("actor_api_key_id"),
                text("actor_access"),
                id("actor_access_id"),
                text("actor_kind")
            )
        })
        .collect()
}

/// Xin xuất (database điều khiển) và ghi event `kernel.tenant_export_requested` (database của khách) là hai
/// transaction: ghi event lỗi sau khi lượt đã tạo thì job của lượt ghi bù đúng một event, đúng người xin (cùng người,
/// key, đường vào, loại như lúc xin; giữ đủ các trường qua payload có unit test ở `exports/run.rs`) — không phải người
/// xin lại sau. Trước bản vá event mất hẳn: khách không bao giờ thấy ai đã xin xuất dữ liệu.
#[tokio::test]
async fn job_ghi_bu_event_xin_xuat_bi_mat_dung_nguoi_xin() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let (status, export) = call(&app, Method::POST, &base, "ops", Some("acme")).await;
        assert_eq!(status, StatusCode::CREATED, "{export}");
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        let original = full_actors(&acme, "kernel.tenant_export_requested").await;
        assert_eq!(original.len(), 1);
        assert!(
            original[0].starts_with(&format!("{:?}", Some(Uuid::from_u128(1)))),
            "{original:?}"
        );

        // Như lần xin đã tạo lượt rồi ghi event lỗi.
        let lost = Query::delete()
            .from_table(Alias::new("kernel_events"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(acme.id().as_uuid()))
            .and_where(Expr::col(Alias::new("name")).eq("kernel.tenant_export_requested"))
            .to_owned();
        acme.database().write().execute(&lost).await.unwrap();

        // Người khác xin lại (hai lần cùng lúc): cùng lượt, không ghi tên họ.
        let (first, second) = tokio::join!(
            call(&app, Method::POST, &base, "owner", None),
            call(&app, Method::POST, &base, "owner", None),
        );
        for (status, body) in [first, second] {
            assert!(status.is_success(), "{status} {body}");
            assert_eq!(body["data"]["id"], id.as_str());
        }
        assert!(full_actors(&acme, "kernel.tenant_export_requested").await.is_empty());

        // Job của lượt ghi bù trước khi ghi file: đúng một event, đúng người xin với đủ đường vào.
        while worker.run_once().await.unwrap() > 0 {}
        let (_, after) =
            call(&app, Method::GET, &format!("{base}/{id}"), "ops", Some("acme")).await;
        assert_eq!(after["data"]["status"], "ready", "{after}");
        assert_eq!(full_actors(&acme, "kernel.tenant_export_requested").await, original);

        // Lượt mới ghi được ngay: job không ghi thêm bản nào.
        let (_, export) = call(&app, Method::POST, &base, "owner", None).await;
        assert_eq!(export["data"]["status"], "pending", "{export}");
        while worker.run_once().await.unwrap() > 0 {}
        assert_eq!(
            actors(&acme, "kernel.tenant_export_requested").await,
            [Some(Uuid::from_u128(1)), Some(Uuid::from_u128(2))]
        );
    })
    .await
    .unwrap();
}

/// Job xếp trước bản vá (payload chưa có người xin): lần xin đã ghi event, job không ghi thêm. Lượt chờ quá lâu (event
/// không còn ghi bù an toàn được — event đã giao bị xoá sau 7 ngày) mà chưa có event: lượt thất bại, không có file nào.
#[tokio::test]
async fn job_cu_khong_ghi_them_va_luot_qua_han_khong_xuat_ma_thieu_event() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(MemoryStorage::new());
        let app = app_with(test, storage.clone()).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let exported = async || {
            let keys = storage.keys().await.unwrap();
            keys.into_iter().filter(|key| key.contains("exports/")).count()
        };

        // Payload cũ: chỉ `export_id`.
        let (_, export) = call(&app, Method::POST, &base, "owner", None).await;
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        let old_payload = Query::update()
            .table(Alias::new("kernel_jobs"))
            .value(Alias::new("payload"), serde_json::json!({"export_id": id}).to_string())
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.export_tenant"))
            .and_where(Expr::col(Alias::new("completed_at")).is_null())
            .to_owned();
        app.database().write().execute(&old_payload).await.unwrap();
        // Bản trước ghi event bằng id ngẫu nhiên: id cố định không chặn được bản thứ hai nếu job cũ có ghi.
        let random_id = Query::update()
            .table(Alias::new("kernel_events"))
            .value(Alias::new("id"), Uuid::now_v7())
            .and_where(Expr::col(Alias::new("tenant_id")).eq(acme.id().as_uuid()))
            .and_where(Expr::col(Alias::new("name")).eq("kernel.tenant_export_requested"))
            .to_owned();
        acme.database().write().execute(&random_id).await.unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let (_, after) = call(&app, Method::GET, &format!("{base}/{id}"), "owner", None).await;
        assert_eq!(after["data"]["status"], "ready", "{after}");
        assert_eq!(
            actors(&acme, "kernel.tenant_export_requested").await,
            [Some(Uuid::from_u128(2))]
        );
        assert_eq!(exported().await, 1);

        // Lượt chờ quá lâu, event bị mất: thất bại, không xuất.
        let (_, export) = call(&app, Method::POST, &base, "owner", None).await;
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        let lost = Query::delete()
            .from_table(Alias::new("kernel_events"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(acme.id().as_uuid()))
            .and_where(Expr::col(Alias::new("name")).eq("kernel.tenant_export_requested"))
            .to_owned();
        acme.database().write().execute(&lost).await.unwrap();
        let waited = Query::update()
            .table(Alias::new("kernel_tenant_exports"))
            .value(
                Alias::new("created_at"),
                autoxide_kernel::time::Timestamp::now() - jiff::SignedDuration::from_hours(24 * 7),
            )
            .and_where(Expr::col(Alias::new("id")).eq(Uuid::parse_str(&id).unwrap()))
            .to_owned();
        app.database().write().execute(&waited).await.unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let (_, after) = call(&app, Method::GET, &format!("{base}/{id}"), "owner", None).await;
        assert_eq!(after["data"]["status"], "failed", "{after}");
        assert!(after["data"]["error"].as_str().unwrap().contains("audit event"), "{after}");
        assert_eq!(exported().await, 1, "lượt quá hạn không được ghi file");
        assert!(actors(&acme, "kernel.tenant_export_requested").await.is_empty());
    })
    .await
    .unwrap();
}

/// Nơi lưu mà `put` file của lượt xuất (`exports/…`) ghi một phần rồi treo (như tải lên chậm): để huỷ đúng lúc lượt
/// xuất đang ghi file. File khác (job lịch) ghi bình thường.
#[derive(Debug, Default)]
struct HangingStorage {
    inner: MemoryStorage,
    writing: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl Storage for HangingStorage {
    async fn put(
        &self,
        key: &str,
        content: autoxide_kernel::unstable::storage::ByteStream,
    ) -> Result<u64, autoxide_kernel::error::Error> {
        if !key.contains("exports/") {
            return self.inner.put(key, content).await;
        }
        self.inner.put_presigned(key, "partial");
        self.writing.notify_one();
        std::future::pending().await
    }

    async fn get(
        &self,
        key: &str,
    ) -> Result<Option<autoxide_kernel::unstable::storage::StoredFile>, autoxide_kernel::error::Error>
    {
        self.inner.get(key).await
    }

    async fn delete(&self, key: &str) -> Result<(), autoxide_kernel::error::Error> {
        self.inner.delete(key).await
    }

    async fn keys(&self) -> Result<Vec<String>, autoxide_kernel::error::Error> {
        self.inner.keys().await
    }
}

/// Huỷ khi lượt xuất đang ghi file: vòng kiểm (2 giây) thấy bị huỷ, bỏ việc ghi, xoá phần file đã ghi; lượt giữ
/// `cancelled`, không có kích thước, job không lỗi (không chạy lại).
#[tokio::test]
async fn huy_luc_luot_xuat_dang_ghi_file() {
    TestDatabase::run(async |test| {
        let storage = Arc::new(HangingStorage::default());
        let shared: Arc<dyn Storage> = storage.clone();
        let app = TestApp::builder(test)
            .provide::<dyn Storage>(shared)
            .tenant("acme")
            .user_in("acme", "owner", 2, &["kernel.data.export"])
            .build()
            .await
            .unwrap();
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let worker = app.modules().worker(4).unwrap();
        // Job lịch tới hạn ngay lúc đầu: chạy hết trước khi xin, để vòng sau chỉ còn lượt xuất.
        while worker.run_once().await.unwrap() > 0 {}

        let (_, export) = call(&app, Method::POST, &base, "owner", None).await;
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        let writing = storage.writing.notified();
        let running = tokio::spawn({
            let worker = app.modules().worker(4).unwrap();
            async move { worker.run_once().await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(30), writing).await.unwrap();
        let exported = async || {
            let keys = storage.inner.keys().await.unwrap();
            keys.into_iter().filter(|key| key.contains("exports/")).collect::<Vec<_>>()
        };
        assert_eq!(exported().await.len(), 1);
        let (_, during) = call(&app, Method::GET, &format!("{base}/{id}"), "owner", None).await;
        assert_eq!(during["data"]["status"], "running", "{during}");

        let (status, cancelled) =
            call(&app, Method::POST, &format!("{base}/{id}/cancel"), "owner", None).await;
        assert_eq!(status, StatusCode::OK, "{cancelled}");
        assert_eq!(cancelled["data"]["status"], "cancelled");
        tokio::time::timeout(std::time::Duration::from_secs(30), running)
            .await
            .expect("lượt xuất phải dừng trong vài giây sau khi bị huỷ")
            .unwrap()
            .unwrap();
        assert!(exported().await.is_empty(), "phần file đã ghi phải bị xoá");
        let (_, after) = call(&app, Method::GET, &format!("{base}/{id}"), "owner", None).await;
        assert_eq!(after["data"]["status"], "cancelled", "{after}");
        assert_eq!(after["data"]["size"], Value::Null, "{after}");
        assert_eq!(after["data"]["error"], Value::Null, "{after}");
        // Job đã xong (không lỗi, không hẹn chạy lại): không còn job xuất chưa xong.
        let jobs = Query::select()
            .expr(Expr::col(Alias::new("id")).count())
            .from(Alias::new("kernel_jobs"))
            .and_where(Expr::col(Alias::new("kind")).eq("kernel.export_tenant"))
            .and_where(Expr::col(Alias::new("completed_at")).is_null())
            .to_owned();
        let row = app.database().read().query_one(&jobs).await.unwrap().unwrap();
        assert_eq!(row.try_get_by_index::<i64>(0).unwrap(), 0);
    })
    .await
    .unwrap();
}

/// Tool MCP xuất dữ liệu đòi đúng tập permission như REST và cùng hàm kiểm khách: mỗi người gọi nhận cùng kết quả ở hai
/// đường (người chỉ có `kernel.data.export` chỉ xuất được khách của mình; nhân sự nền tảng chỉ có
/// `kernel.tenants.operate` xuất được khách nền tảng nhưng không xuất khách khác khi chưa vào).
#[tokio::test]
async fn tool_xuat_du_lieu_cung_quyen_voi_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let acme_id = acme.id().to_string();
        // (người gọi, khách đích, mã lỗi mong đợi; None là xin được)
        let cases = [
            ("owner", acme_id.as_str(), None),
            ("stranger", acme_id.as_str(), Some("tenant_not_found")),
            ("ops", acme_id.as_str(), Some("kernel.export_needs_tenant_access")),
            ("ops", "default", None),
        ];
        for (who, tenant, code) in cases {
            let (status, body) = call(
                &app,
                Method::POST,
                &format!("/api/v1/kernel/tenants/{tenant}/exports"),
                who,
                None,
            )
            .await;
            assert_eq!(body["code"].as_str(), code, "REST {who} → {tenant}: {status} {body}");

            let mcp = app.mcp(who).await.unwrap();
            let result = mcp
                .call_tool(autoxide_testkit::tool(
                    "kernel.export_tenant",
                    serde_json::json!({"tenant": tenant}),
                ))
                .await
                .unwrap();
            let shown = format!("{result:?}");
            match code {
                None => assert_ne!(result.is_error, Some(true), "MCP {who} → {tenant}: {shown}"),
                Some(code) => {
                    assert_eq!(result.is_error, Some(true), "MCP {who} → {tenant}: {shown}");
                    assert!(shown.contains(code), "MCP {who} → {tenant}: {shown}");
                }
            }
        }
    })
    .await
    .unwrap();
}

/// Tool danh sách lượt xuất và tạo link tải: cùng trang với REST, cùng chốt khách; link do tool tạo tải được file
/// (agent lấy nội dung lượt xuất qua link, không qua luồng nhị phân).
#[tokio::test]
async fn tool_danh_sach_va_link_tai_cung_rest() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let acme = app.tenant("acme").await.unwrap();
        let base = format!("/api/v1/kernel/tenants/{}/exports", acme.id());
        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let (_, export) = call(&app, Method::POST, &base, "owner", None).await;
        let id = export["data"]["id"].as_str().unwrap().to_owned();
        while worker.run_once().await.unwrap() > 0 {}

        let mcp = app.mcp("owner").await.unwrap();
        let tool_call =
            async |client: &autoxide_testkit::mcp::McpClient, name: &str, arguments: Value| {
                client
                    .call_tool(autoxide_testkit::tool(name, arguments))
                    .await
                    .unwrap()
                    .structured_content
                    .unwrap()
            };
        let listed =
            tool_call(&mcp, "kernel.list_tenant_exports", serde_json::json!({"limit": 5})).await;
        let (_, rest) = call(&app, Method::GET, &format!("{base}?limit=5"), "owner", None).await;
        assert_eq!(listed, rest);
        assert_eq!(listed["data"][0]["status"], "ready", "{listed}");

        let link = tool_call(
            &mcp,
            "kernel.create_tenant_export_link",
            serde_json::json!({"export_id": id}),
        )
        .await;
        let url = link["data"]["url"].as_str().unwrap().to_owned();
        let file = app.get(&url).send().await.unwrap();
        assert_eq!(file.status_code(), StatusCode::OK, "{}", file.text());
        assert!(file.text().lines().count() > 1, "header line, then the records");

        // Agent: link mang toàn bộ dữ liệu của khách nên chờ người duyệt, ở cả hai đường; không link nào được tạo.
        let agent = app.mcp("agent").await.unwrap();
        let held = tool_call(
            &agent,
            "kernel.create_tenant_export_link",
            serde_json::json!({"export_id": id}),
        )
        .await;
        assert_eq!(held["code"], "approval_required", "{held}");
        let (status, pending) =
            call(&app, Method::POST, &format!("{base}/{id}/link"), "agent", None).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{pending}");
        // Link do người tạo lúc trước vẫn là link đang dùng.
        let file = app.get(&url).send().await.unwrap();
        assert_eq!(file.status_code(), StatusCode::OK, "{}", file.text());

        // Người khác khách: như REST, không thấy khách này.
        let stranger = app.mcp("stranger").await.unwrap();
        let tenant = acme.id().to_string();
        let refused = tool_call(
            &stranger,
            "kernel.list_tenant_exports",
            serde_json::json!({"tenant": tenant}),
        )
        .await;
        assert_eq!(refused["code"], "tenant_not_found", "{refused}");
        let refused = tool_call(
            &stranger,
            "kernel.create_tenant_export_link",
            serde_json::json!({"tenant": tenant, "export_id": id}),
        )
        .await;
        assert_eq!(refused["code"], "tenant_not_found", "{refused}");
    })
    .await
    .unwrap();
}
