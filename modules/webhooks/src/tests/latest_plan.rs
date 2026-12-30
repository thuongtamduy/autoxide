//! Lần gửi mới nhất của mỗi endpoint trên trang `GET /webhooks` (`Find::newest_per`: một `UNION ALL`, mỗi nhánh
//! `ORDER BY created_at DESC, id DESC LIMIT 1`) đi theo index `webhooks_delivery_endpoint_latest_idx`
//! `(tenant_id, endpoint_id, created_at, id)`: mỗi nhánh tra index đọc một dòng, không quét theo số lần gửi đã tích
//! tụ và KHÔNG sắp lại (b-tree tạm ở mỗi nhánh làm các request song song tranh lock của SQLite — từng làm danh sách
//! này chậm gấp nhiều lần các danh sách khác). Câu chỉ đọc các cột `last_delivery` hiện, không đọc thân request hay
//! phản hồi. Trang giữ hai câu (endpoint, lần gửi mới
//! nhất) dù có nhiều endpoint và nhiều lần gửi, kể cả endpoint chưa có lần gửi nào. Kế hoạch đọc trên cả hai database
//! (Postgres: sau `ANALYZE`); số đo ở `docs/BENCHMARKS.md`.

use super::*;
use autoxide_kernel::config::DatabaseBackend;

const DELIVERIES: usize = 2000;

#[tokio::test]
async fn lan_gui_moi_nhat_doc_qua_index() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("admin", 1, &["webhooks.manage"])
            .module(Demo)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let mut endpoints = Vec::new();
        for url in ["https://example.com/a", "https://example.com/b", "https://example.com/c"] {
            let body = json!({"url": url, "events": [DEMO_EVENT]});
            let answer =
                app.post("/api/v1/webhooks").token("admin").json(body).send().await.unwrap();
            assert_eq!(answer.status_code(), StatusCode::CREATED, "{}", answer.text());
            endpoints.push(answer.json()["data"]["id"].as_str().unwrap().parse::<Uuid>().unwrap());
        }
        // Hai endpoint đầu có nhiều lần gửi; lần mới nhất của mỗi bên mang mã riêng. Endpoint thứ ba không có lần nào.
        let tenant = app.default_tenant();
        let start = Timestamp::now() - Duration::from_hours(1);
        let transaction = tenant.db().begin_write().await.unwrap();
        for index in 0..DELIVERIES {
            let endpoint = endpoints[index % 2];
            let newest = index >= DELIVERIES - 2;
            let row = DeliveryRow {
                tenant_id: TenantKey::new(tenant.id()),
                id: Uuid::now_v7(),
                endpoint_id: endpoint,
                event_id: Uuid::now_v7(),
                event_name: DEMO_EVENT.to_owned(),
                body: "{}".to_owned(),
                status: if newest { "succeeded" } else { "failed" }.to_owned(),
                attempts: 1,
                response_status: Some(if newest {
                    200 + i32::try_from(index % 2).unwrap()
                } else {
                    500
                }),
                last_error: None,
                response_body: None,
                created_at: start + Duration::from_millis(i64::try_from(index).unwrap()),
                last_attempt_at: None,
                delivered_at: None,
                retry_from: None,
                body_kept_since: None,
                event_org_id: None,
                endpoint_version: None,
            };
            transaction.insert(row).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();

        let (answer, statements) =
            app.statements(app.get("/api/v1/webhooks?order=asc").token("admin").send()).await;
        let page = answer.unwrap().json();
        let rows = page["data"].as_array().unwrap();
        assert_eq!(rows.len(), 3, "{page}");
        assert_eq!(rows[0]["last_delivery"]["response_status"], 200, "{page}");
        assert_eq!(rows[1]["last_delivery"]["response_status"], 201, "{page}");
        assert!(rows[2]["last_delivery"].is_null(), "{page}");
        assert_eq!(statements.len(), 2, "{statements:#?}");

        let reads: Vec<&String> = statements
            .iter()
            .filter(|sql| sql.starts_with("SELECT") && sql.contains("webhooks_delivery"))
            .collect();
        assert_eq!(reads.len(), 1, "{statements:#?}");
        let sql = reads[0];
        assert!(sql.contains("UNION ALL"), "not `newest_per`: {sql}");
        for column in ["\"body\"", "\"response_body\"", "\"last_error\""] {
            assert!(!sql.contains(column), "the latest-delivery query reads {column}: {sql}");
        }
        match test.backend() {
            DatabaseBackend::Sqlite => sqlite_plan(app.database(), sql).await,
            DatabaseBackend::Postgres => {
                postgres_plan(app.database(), sql, tenant.id().as_uuid(), &endpoints).await;
            }
        }
    })
    .await
    .unwrap();
}

/// Đúng một lần tra index cho mỗi endpoint trên trang, không nhánh nào sắp lại, không quét bảng.
async fn sqlite_plan(database: &Database, sql: &str) {
    let plan = all_tenants(database)
        .read()
        .sql(&format!("EXPLAIN QUERY PLAN {sql}"))
        .all::<(i64, i64, i64, String)>()
        .await
        .unwrap();
    let details: Vec<&str> = plan.iter().map(|(_, _, _, detail)| detail.as_str()).collect();
    let seeks = details
        .iter()
        .filter(|detail| {
            detail.contains("webhooks_delivery_endpoint_latest_idx (tenant_id=? AND endpoint_id=?)")
        })
        .count();
    assert_eq!(seeks, 3, "one seek of the latest-delivery index per endpoint: {details:#?}");
    assert!(
        details.iter().all(|detail| !detail.contains("TEMP B-TREE")),
        "a branch of the latest-delivery query sorts instead of reading the index in order: {details:#?}"
    );
    assert!(
        details.iter().all(|detail| !detail.starts_with("SCAN webhooks_delivery")),
        "the latest-delivery query scans webhooks_delivery: {details:#?}"
    );
}

/// Như [`sqlite_plan`] trên Postgres, sau `ANALYZE`, với tham số điền sẵn. Index thiếu `id` thì mỗi nhánh có nút
/// `Incremental Sort` và Postgres được chọn đi ngược index `created_at` rồi lọc theo endpoint — ở kế hoạch chung của
/// câu đã prepare, đó là đọc cả bảng cho endpoint chưa có lần gửi.
async fn postgres_plan(database: &Database, sql: &str, tenant: Uuid, endpoints: &[Uuid]) {
    // Tham số theo đúng thứ tự trong câu: `tenant_id` của câu ngoài, rồi mỗi nhánh `tenant_id`, `endpoint_id`, `LIMIT`.
    let mut arguments = vec![format!("'{tenant}'::uuid")];
    for endpoint in endpoints {
        arguments.extend([
            format!("'{tenant}'::uuid"),
            format!("'{endpoint}'::uuid"),
            "1".to_owned(),
        ]);
    }
    let count = arguments.len();
    assert!(
        sql.contains(&format!("${count}")) && !sql.contains(&format!("${}", count + 1)),
        "the statement does not bind {count} values: {sql}"
    );
    // Thay từ số lớn xuống: `$1` là đầu của `$10`.
    let inlined =
        arguments.iter().enumerate().rev().fold(sql.to_owned(), |text, (index, value)| {
            text.replace(&format!("${}", index + 1), value)
        });
    let transaction = all_tenants(database).begin_write().await.unwrap();
    transaction.sql("ANALYZE webhooks_delivery").execute().await.unwrap();
    let plan: Vec<String> = transaction
        .sql(&format!("EXPLAIN {inlined}"))
        .all::<(String,)>()
        .await
        .unwrap()
        .into_iter()
        .map(|(line,)| line)
        .collect();
    transaction.commit().await.unwrap();
    let seeks = plan
        .iter()
        .filter(|line| line.contains("using webhooks_delivery_endpoint_latest_idx"))
        .count();
    assert_eq!(seeks, 3, "one seek of the latest-delivery index per endpoint: {plan:#?}");
    assert!(
        plan.iter()
            .all(|line| !line.contains("Sort") && !line.contains("Seq Scan on webhooks_delivery")),
        "a branch of the latest-delivery query does not read the index in order: {plan:#?}"
    );
}

/// Câu `UNION ALL` của `newest_per` lọc `tenant_id` ở từng nhánh: khách khác truyền đúng id endpoint của khách này vẫn không
/// thấy lần gửi nào (và khách này thấy lần mới nhất, không phải lần cũ hơn).
#[tokio::test]
async fn lan_gui_moi_nhat_khong_lo_sang_khach_khac() {
    use autoxide_kernel::tenancy::{TenantContext, TenantId};
    use autoxide_kernel::unstable::tenancy::TenantStatus;

    TestDatabase::run(async |test| {
        let setup = setup(test, false).await;
        let input = NewEndpoint {
            org_id: None,
            url: "https://example.com/a".to_owned(),
            description: String::new(),
            events: vec!["*".to_owned()],
            headers: Default::default(),
        };
        let endpoint =
            setup.service.create(&setup.tenant, &admin(), input).await.unwrap().endpoint.id;
        let start = Timestamp::now() - Duration::from_hours(1);
        let transaction = setup.tenant.db().begin_write().await.unwrap();
        for index in 0..3 {
            let row = DeliveryRow {
                tenant_id: TenantKey::new(setup.tenant.id()),
                id: Uuid::now_v7(),
                endpoint_id: endpoint,
                event_id: Uuid::now_v7(),
                event_name: DEMO_EVENT.to_owned(),
                body: "{}".to_owned(),
                status: "failed".to_owned(),
                attempts: 1,
                response_status: Some(500 + index),
                last_error: None,
                response_body: None,
                created_at: start + Duration::from_secs(i64::from(index)),
                last_attempt_at: None,
                delivered_at: None,
                retry_from: None,
                body_kept_since: None,
                event_org_id: None,
                endpoint_version: None,
            };
            transaction.insert(row).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();

        let mine = setup.service.last_deliveries(&setup.tenant, &[endpoint]).await.unwrap();
        assert_eq!(mine[&endpoint].response_status, Some(502), "{mine:?}");

        let other = TenantContext::new(
            TenantId::from_uuid(Uuid::now_v7()),
            "other",
            "Other",
            TenantStatus::Active,
            setup.database.clone(),
        );
        let theirs = setup.service.last_deliveries(&other, &[endpoint]).await.unwrap();
        assert!(theirs.is_empty(), "{theirs:?}");
    })
    .await
    .unwrap();
}
