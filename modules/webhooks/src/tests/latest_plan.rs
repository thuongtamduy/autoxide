//! Lần gửi mới nhất của mỗi endpoint trên trang `GET /webhooks` (`Find::newest_per`: một `UNION ALL`, mỗi nhánh
//! `ORDER BY created_at DESC LIMIT 1`) đi theo index `webhooks_delivery_endpoint_created_idx` `(tenant_id, endpoint_id,
//! created_at)`: mỗi nhánh tra index đọc một dòng, không quét theo số lần gửi đã tích tụ. Trang giữ hai câu (endpoint, lần gửi mới
//! nhất) dù endpoint có nhiều lần gửi. Kế hoạch chỉ đọc trên SQLite (Postgres: `EXPLAIN` khác, đo ở `docs/BENCHMARKS.md`); kết
//! quả kiểm trên cả hai database.

use super::*;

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
                response_status: Some(if newest { 200 + i32::try_from(index % 2).unwrap() } else { 500 }),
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

        if test.backend() == autoxide_kernel::config::DatabaseBackend::Sqlite {
            let reads: Vec<&String> = statements
                .iter()
                .filter(|sql| sql.starts_with("SELECT") && sql.contains("webhooks_delivery"))
                .collect();
            assert_eq!(reads.len(), 1, "{statements:#?}");
            for sql in reads {
                let plan = all_tenants(app.database())
                    .read()
                    .sql(&format!("EXPLAIN QUERY PLAN {sql}"))
                    .all::<(i64, i64, i64, String)>()
                    .await
                    .unwrap();
                let details: Vec<&str> = plan.iter().map(|(_, _, _, detail)| detail.as_str()).collect();
                if sql.contains("UNION ALL") {
                    assert!(
                        details.iter().any(|detail| detail.contains("webhooks_delivery_endpoint_created_idx")),
                        "the latest-delivery query does not use (tenant_id, endpoint_id, created_at): {details:#?}"
                    );
                }
                assert!(
                    details.iter().all(|detail| !detail.starts_with("SCAN webhooks_delivery")),
                    "the latest-delivery query scans webhooks_delivery: {details:#?}"
                );
            }
        }
    })
    .await
    .unwrap();
}

/// Câu `UNION ALL` của `newest_per` lọc `tenant_id` ở từng nhánh: khách khác truyền đúng id endpoint của khách này vẫn không
/// thấy lần gửi nào (và khách này thấy lần mới nhất, không phải lần cũ hơn).
#[tokio::test]
async fn lan_gui_moi_nhat_khong_lo_sang_khach_khac() {
    use autoxide_kernel::tenancy::{TenantContext, TenantId};
    use autoxide_kernel::unstable::tenancy::{MAIN_PLACEMENT, TenantStatus};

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
            MAIN_PLACEMENT,
            setup.database.clone(),
        );
        let theirs = setup.service.last_deliveries(&other, &[endpoint]).await.unwrap();
        assert!(theirs.is_empty(), "{theirs:?}");
    })
    .await
    .unwrap();
}
