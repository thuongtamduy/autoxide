//! Quyền đăng ký event, nâng cấp dữ liệu mã hoá secret, hình dạng thân gửi đi (hợp đồng với bên nhận), dọn lịch sử
//! khi module tắt.

use super::*;

/// Đăng ký webhook cũng đòi `stream_permission` của event như luồng event (SSE / WebSocket).
#[tokio::test]
async fn dang_ky_event_can_quyen_xem_event() {
    TestDatabase::run(async |test| {
        let setup = setup(test, false).await;
        let service = &setup.service;
        let root =
            autoxide_kernel::tenancy::root_of(autoxide_kernel::unstable::tenancy::DEFAULT_TENANT);
        let person = |permissions: &[&str]| {
            autoxide_kernel::access::Principal::with_grants(
                Uuid::from_u128(7),
                permissions.iter().map(|permission| {
                    (
                        (*permission).to_owned(),
                        autoxide_kernel::access::Grant::new(
                            root,
                            autoxide_kernel::access::Scope::Tenant,
                        ),
                    )
                }),
            )
        };
        let new = |events: Vec<String>| NewEndpoint {
            org_id: None,
            url: "https://example.com/h".to_owned(),
            description: String::new(),
            events,
        };
        let manager = person(&["webhooks.manage"]);
        let reader = person(&["webhooks.manage", "demo.read", "demo.read_personal"]);
        for events in [vec![PRIVATE_EVENT.to_owned()], vec!["*".to_owned()]] {
            let error =
                service.create(&setup.tenant, &manager, new(events.clone())).await.unwrap_err();
            assert_eq!(error.code(), "permission_denied", "{events:?}");
            service.create(&setup.tenant, &reader, new(events)).await.unwrap();
        }
        // Payload mang dữ liệu cá nhân: `webhooks.manage` (kể cả có quyền đọc khác) không đủ để chuyển nó ra ngoài.
        let catalog = EventCatalog::new(vec![(
            "demo",
            vec![
                EventInfo::new(DEMO_EVENT, "Something happened."),
                EventInfo::new(PRIVATE_EVENT, "Something only readers see.").streamable(DEMO_READ),
                EventInfo::new(PERSONAL_EVENT, "A person was added (with their email).")
                    .personal(DEMO_PERSONAL),
            ],
        )])
        .unwrap();
        let secrets = autoxide_kernel::secret::SecretKey::new(setup.database.clone(), None);
        let outbox = Outbox::standalone("webhooks", crate::events::all());
        let service = &WebhookService::new(secrets, outbox, catalog, false, false);
        let no_personal = person(&["webhooks.manage", "demo.read"]);
        for events in [vec![PERSONAL_EVENT.to_owned()], vec!["*".to_owned()]] {
            let error =
                service.create(&setup.tenant, &no_personal, new(events.clone())).await.unwrap_err();
            assert_eq!(
                (error.code(), error.to_string().contains("demo.read_personal")),
                ("permission_denied", true),
                "{events:?}"
            );
        }
        service.create(&setup.tenant, &reader, new(vec![PERSONAL_EVENT.to_owned()])).await.unwrap();
        // Event không có `stream_permission`: như trước.
        service.create(&setup.tenant, &manager, new(vec![DEMO_EVENT.to_owned()])).await.unwrap();
    })
    .await
    .unwrap();
}

/// Data upgrade `u0001_seal_secrets`: secret chữ thường của bản cũ được mã hoá, chạy lại không mã hoá
/// chồng; `down` đưa về chữ thường để bản cũ đọc được. Quét mọi khách của database qua `UpgradeContext::all_tenants`.
#[tokio::test]
async fn nang_cap_ma_hoa_secret_chay_lai_duoc_va_dao_nguoc() {
    use autoxide_kernel::migration::UpgradeContext;
    TestDatabase::run(async |test| {
        let setup = setup(test, true).await;
        let plain = "whsec_plain_old_secret";
        let id = Uuid::now_v7();
        let row = EndpointRow {
            id,
            tenant_id: TenantKey::new(setup.tenant.id()),
            url: "https://example.com/hook".to_owned(),
            description: String::new(),
            secret: plain.to_owned(),
            events: "[\"*\"]".to_owned(),
            disabled_at: None,
            created_at: Timestamp::now(),
            updated_at: Timestamp::now(),
            org_id: None,
            owner_id: None,
            owner_credential: None,
            owner_limit: None,
            paused_reason: None,
        };
        let transaction = all_tenants(&setup.database).begin_write().await.unwrap();
        transaction.insert(row).exec().await.unwrap();
        transaction.commit().await.unwrap();
        let stored = async || {
            let rows = all_tenants(&setup.database).read().find::<EndpointRow>().all().await;
            rows.unwrap().into_iter().map(|row| row.secret).collect::<Vec<_>>()
        };
        let secrets = autoxide_kernel::secret::SecretKey::new(setup.database.clone(), None);
        let context = UpgradeContext::new(setup.database.clone(), secrets);
        let upgrade = crate::migration::upgrades().remove(0);
        assert_eq!(upgrade.name(), "u0001_seal_secrets");

        upgrade.up(&context).await.unwrap();
        let sealed = stored().await;
        assert!(sealed[0].starts_with("sealed:v1:"), "{sealed:?}");
        assert!(!sealed[0].contains(plain));
        upgrade.up(&context).await.unwrap();
        assert_eq!(stored().await, sealed, "chạy lại không mã hoá chồng");

        upgrade.down(&context).await.unwrap();
        assert_eq!(stored().await, [plain]);
        upgrade.down(&context).await.unwrap();
        assert_eq!(stored().await, [plain], "chạy lại down không đổi gì");
    })
    .await
    .unwrap();
}

/// Thân gửi đi dựng từ kiểu `WebhookEvent` (cũng là schema trong mục `webhooks` của OpenAPI) đúng từng byte như bản
/// dựng bằng `json!` (chữ ký và bên nhận dựa vào nó; G17 thêm `sandbox`), và tài liệu chung có mục `webhooks.event`.
#[tokio::test]
async fn than_gui_di_giu_nguyen_va_co_trong_openapi() {
    TestDatabase::run(async |test| {
        let app =
            TestApp::builder(test).module(Demo).module(crate::module()).build().await.unwrap();
        let happened = event(app.database(), DEMO_EVENT);
        let before = json!({
            "type": happened.name,
            "timestamp": happened.occurred_at,
            "sandbox": false,
            "data": {
                "id": happened.id,
                "module": happened.module,
                "subject": happened.subject,
                "actor": {
                    "user_id": happened.actor.user_id,
                    "api_key_id": happened.actor.api_key_id,
                    "kind": happened.actor.kind(),
                },
                "payload": happened.payload,
            },
        });
        assert_eq!(crate::delivery::body(&happened).unwrap(), before.to_string());

        let document = serde_json::to_value(app.openapi()).unwrap();
        let operation = &document["webhooks"]["event"]["post"];
        assert_eq!(
            operation["requestBody"]["content"]["application/json"]["schema"]["$ref"],
            "#/components/schemas/WebhookEvent"
        );
        let names: Vec<&str> = operation["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| p["name"].as_str())
            .collect();
        assert_eq!(
            names,
            ["webhook-id", "webhook-timestamp", "webhook-signature", "Autoxide-Sandbox"]
        );
        for schema in ["WebhookEvent", "WebhookEventData", "WebhookActor"] {
            assert!(document["components"]["schemas"].get(schema).is_some(), "{schema}");
        }
    })
    .await
    .unwrap();
}

/// Thân lưu trước khi có trường `sandbox`: thêm trường trước khi ký; thân đã có trường giữ nguyên từng byte.
#[test]
fn than_cu_duoc_them_co_sandbox() {
    let old = r#"{"data":{"id":"x"},"timestamp":"t","type":"demo.thing_happened"}"#;
    let added: Value =
        serde_json::from_str(&crate::delivery::with_sandbox_flag(old, true)).unwrap();
    assert_eq!(added["sandbox"], true);
    assert_eq!(added["type"], "demo.thing_happened");
    let current = r#"{"data":{},"sandbox":false,"timestamp":"t","type":"x"}"#;
    assert_eq!(crate::delivery::with_sandbox_flag(current, true), current);
}

/// Module tắt vẫn dọn lịch sử gửi theo hạn (`DormantContext::retention_job`): worker chạy `webhooks.cleanup` theo lịch
/// của nó ở database có bảng của `webhooks` — lần gửi đã xong quá `KEEP_DELIVERIES_DAYS` bị xoá (thân event có thể
/// chứa dữ liệu cá nhân), lần gửi còn chờ hay còn mới giữ nguyên.
#[tokio::test]
async fn module_tat_van_don_lich_su_gui_theo_han() {
    use autoxide_kernel::job::JobStatus;
    use autoxide_kernel::unstable::module::Modules;

    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module_turned_off(crate::module())
            // Database chưa từng có bảng của `webhooks`: worker bỏ qua nó, không lỗi.
            .placement("spare")
            .build()
            .await
            .unwrap();
        let migrator = Modules::new(vec![Box::new(crate::module())]).unwrap().migrator().unwrap();
        migrator.up(app.database()).await.unwrap();
        let tenant = app.default_tenant();
        let now = Timestamp::now();
        let long_ago = now - Duration::from_hours(24 * 400);
        let endpoint = EndpointRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            url: "https://hooks.example.com/in".into(),
            description: String::new(),
            secret: "sealed:v1:x".into(),
            events: "[]".into(),
            disabled_at: None,
            created_at: now,
            updated_at: now,
            org_id: None,
            owner_id: None,
            owner_credential: None,
            owner_limit: None,
            paused_reason: None,
        };
        let delivery = |status: &str, at: Timestamp| DeliveryRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            endpoint_id: endpoint.id,
            event_id: Uuid::now_v7(),
            event_name: "orders.order_placed".into(),
            body: "{}".into(),
            status: status.into(),
            attempts: 1,
            response_status: Some(200),
            last_error: None,
            created_at: at,
            last_attempt_at: Some(at),
            delivered_at: Some(at),
        };
        let old_done = delivery("delivered", long_ago);
        let old_pending = delivery("pending", long_ago);
        let recent = delivery("delivered", now);
        let keep: Vec<Uuid> = vec![old_pending.id, recent.id];
        let transaction = tenant.db().begin_write().await.unwrap();
        transaction.insert(endpoint.clone()).exec().await.unwrap();
        for row in [old_done, old_pending, recent] {
            transaction.insert(row).exec().await.unwrap();
        }
        transaction.commit().await.unwrap();

        let worker = app.modules().worker(1).unwrap();
        worker.run_once().await.unwrap();
        let done = worker.list("webhooks", JobStatus::Completed, 10).await.unwrap();
        assert!(done.iter().any(|job| job.kind == "webhooks.cleanup"), "{done:?}");
        assert!(worker.list("webhooks", JobStatus::Failed, 10).await.unwrap().is_empty());

        let mut left: Vec<Uuid> = tenant
            .db()
            .read()
            .find::<DeliveryRow>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        let mut keep = keep;
        left.sort();
        keep.sort();
        assert_eq!(left, keep);
    })
    .await
    .unwrap();
}
