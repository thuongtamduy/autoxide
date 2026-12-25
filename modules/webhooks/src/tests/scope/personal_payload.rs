//! Thân lần gửi mang dữ liệu cá nhân che theo quyền Ở NÚT của event, và người quản lý webhook thiếu quyền đó không đưa được
//! event (mới hay đã ghi) về máy của mình.

use autoxide_kernel::job::JobHandler as _;

use super::rechecked::{mark_failed, run_pending};
use super::*;
use crate::delivery::{NOT_DECLARED, NOT_WANTED};
use crate::service::{WebhookService, Withheld};

const PERSONAL: &str = "demo.read_personal";

/// Service với danh mục có event cá nhân (danh mục của `setup` chỉ có event thường).
fn service_with_people(setup: &Setup) -> WebhookService {
    WebhookService::new(
        setup.sender.secrets.clone(),
        Outbox::standalone("webhooks", crate::events::all()),
        setup.sender.owners.catalog.clone(),
        false,
        false,
    )
}

fn moved(url: &str) -> EndpointChanges {
    EndpointChanges { url: Some(url.to_owned()), ..Default::default() }
}

#[tokio::test]
async fn che_theo_nut_cua_event() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let (service, tenant) = (service_with_people(&setup), &setup.tenant);
        let boss = staff(0x40, tree.root, Scope::Tenant, &[MANAGE, "demo.read", PERSONAL]);
        directory.set(&boss);
        service.create(tenant, &boss, new(None, &["*"])).await.unwrap();
        for org in [Some(tree.a1), Some(tree.b), None] {
            setup.fanout.handle(&event_at(&setup, PERSONAL_EVENT, org)).await.unwrap();
        }
        // Quản lý webhook cả khách, đọc dữ liệu cá nhân chỉ ở nhánh a.
        let mixed = Principal::with_grants(
            Uuid::from_u128(0x41),
            [
                (MANAGE.to_owned(), Grant::new(tree.root, Scope::Tenant)),
                (PERSONAL.to_owned(), Grant::new(tree.a, Scope::Subtree)),
            ],
        );
        let rows = deliveries(&setup.database).await;
        assert_eq!(rows.len(), 3);
        for row in rows {
            let shown = service.delivery(tenant, &mixed, row.id).await.unwrap();
            let seen = row.event_org_id == Some(tree.a1.as_uuid());
            assert_eq!(shown.withheld.is_none(), seen, "{:?}", row.event_org_id);
            assert_eq!(!shown.row.body.is_empty(), seen);
            if !seen {
                assert_eq!(shown.withheld, Some(Withheld::PersonalData(DEMO_PERSONAL)));
            }
            assert!(service.delivery(tenant, &boss, row.id).await.unwrap().withheld.is_none());
        }
    })
    .await
    .unwrap();
}

/// Đổi địa chỉ, thêm loại event, bật lại: cần quyền dữ liệu cá nhân của mọi event endpoint nhận. Bỏ event cá nhân khỏi danh
/// sách rồi trỏ về máy mình thì được, nhưng gửi lại lần gửi cũ không gửi đi. Endpoint đang chạy của người đủ quyền không đổi.
#[tokio::test]
async fn khong_dua_duoc_event_ca_nhan_ve_may_minh() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let (service, tenant) = (service_with_people(&setup), &setup.tenant);
        let boss = staff(0x40, tree.root, Scope::Tenant, &[MANAGE, "demo.read", PERSONAL]);
        let clerk = staff(0x41, tree.root, Scope::Tenant, &[MANAGE]);
        directory.set(&boss);
        directory.set(&clerk);
        let live =
            service.create(tenant, &boss, new(None, &[PERSONAL_EVENT])).await.unwrap().endpoint;
        let own = service.create(tenant, &clerk, new(None, &[DEMO_EVENT])).await.unwrap().endpoint;
        let denied = async |id: Uuid, changes: EndpointChanges| {
            let error = service.update(tenant, &clerk, id, changes, None).await.unwrap_err();
            assert_eq!(error.code(), "permission_denied", "{error:?}");
        };
        denied(live.id, moved("https://clerk.example/h")).await;
        let more = EndpointChanges {
            events: Some(vec![DEMO_EVENT.to_owned(), PERSONAL_EVENT.to_owned()]),
            ..Default::default()
        };
        denied(own.id, more).await;
        // Chỉ sửa mô tả: chủ và luồng event giữ nguyên.
        let note = EndpointChanges { description: Some("note".to_owned()), ..Default::default() };
        service.update(tenant, &clerk, live.id, note, None).await.unwrap();
        setup.fanout.handle(&event_at(&setup, PERSONAL_EVENT, None)).await.unwrap();
        let sent = deliveries(&setup.database).await;
        assert_eq!(sent.len(), 1, "endpoint của người đủ quyền vẫn nhận");
        assert_eq!(sent[0].endpoint_id, live.id);
        // Hai lần hỏng hẳn, một lần bị bỏ qua lúc endpoint tắt: ba đường gửi lại.
        setup.fanout.handle(&event_at(&setup, PERSONAL_EVENT, None)).await.unwrap();
        for row in deliveries(&setup.database).await {
            mark_failed(&setup, row.id).await;
        }
        let off = EndpointChanges { disabled: Some(true), ..Default::default() };
        service.update(tenant, &clerk, live.id, off, None).await.unwrap();
        setup.fanout.handle(&event_at(&setup, PERSONAL_EVENT, None)).await.unwrap();
        let on = || EndpointChanges { disabled: Some(false), ..Default::default() };
        denied(live.id, on()).await;

        let take = EndpointChanges {
            events: Some(vec![DEMO_EVENT.to_owned()]),
            url: Some("https://clerk.example/h".to_owned()),
            ..on()
        };
        service.update(tenant, &clerk, live.id, take, None).await.unwrap();
        service.redeliver(tenant, &clerk, sent[0].id).await.unwrap();
        let since = autoxide_kernel::time::Timestamp::now()
            - autoxide_kernel::time::Duration::from_hours(1);
        assert_eq!(service.recover(tenant, &clerk, live.id, since).await.unwrap().queued, 1);
        assert_eq!(service.replay_skipped(tenant, &clerk, live.id).await.unwrap().queued, 1);
        let after = run_pending(&setup, live.id).await;
        assert_eq!(after.len(), 3);
        for row in after {
            assert_eq!(row.last_error.as_deref(), Some(NOT_WANTED));
            assert_eq!(row.response_status, None);
        }
    })
    .await
    .unwrap();
}

/// Module của event đang tắt: danh mục không còn event đó để đòi quyền khi đổi địa chỉ endpoint `*` — lần gửi cũ của nó không
/// gửi lại được tới địa chỉ mới.
#[tokio::test]
async fn event_khong_ai_khai_khong_gui_lai() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let (service, tenant) = (service_with_people(&setup), &setup.tenant);
        let clerk = staff(0x41, tree.root, Scope::Tenant, &[MANAGE]);
        directory.set(&clerk);
        let plain = service.create(tenant, &clerk, new(None, &[DEMO_EVENT])).await.unwrap();
        let id = plain.endpoint.id;
        setup.fanout.handle(&event_at(&setup, DEMO_EVENT, None)).await.unwrap();
        let old = deliveries(&setup.database).await[0].id;
        mark_failed(&setup, old).await;
        // Như lần gửi ghi lúc module còn chạy, tới một endpoint nhận mọi event.
        let write = tenant.db().begin_write().await.unwrap();
        write
            .update::<crate::entity::DeliveryRow>()
            .set(crate::entity::DeliveryRow::EVENT_NAME, "gone.person_added".to_owned())
            .filter(crate::entity::DeliveryRow::ID.eq(old))
            .exec()
            .await
            .unwrap();
        write
            .update::<crate::entity::EndpointRow>()
            .set(crate::entity::EndpointRow::EVENTS, "[\"*\"]".to_owned())
            .filter(crate::entity::EndpointRow::ID.eq(id))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        service.redeliver(tenant, &clerk, old).await.unwrap();
        setup.sender.run(&crate::tests::job(&setup.database, old, 1)).await.unwrap();
        let row = deliveries(&setup.database).await.remove(0);
        assert_eq!(
            (row.status.as_str(), row.last_error.as_deref()),
            ("failed", Some(NOT_DECLARED))
        );
    })
    .await
    .unwrap();
}

/// Sandbox giữ lại lần gửi: hộp thư giả đọc bằng quyền khác nên không chép thân mang dữ liệu cá nhân, chỉ nêu lần gửi.
#[tokio::test]
async fn hop_thu_sandbox_khong_mang_than_ca_nhan() {
    TestDatabase::run(async |test| {
        let (setup, tree, directory) = tree_setup(test).await;
        let (service, tenant) = (service_with_people(&setup), &setup.tenant);
        let boss = staff(0x40, tree.root, Scope::Tenant, &[MANAGE, "demo.read", PERSONAL]);
        directory.set(&boss);
        service.create(tenant, &boss, new(None, &["demo.*"])).await.unwrap();
        for name in [PERSONAL_EVENT, DEMO_EVENT] {
            setup.fanout.handle(&event_at(&setup, name, Some(tree.a))).await.unwrap();
        }
        let sandbox = tenant
            .clone()
            .with_sandbox_of(autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7()), None);
        for row in deliveries(&setup.database).await {
            let context = autoxide_kernel::job::JobContext::for_tenant(
                sandbox.clone(),
                crate::delivery::SEND_KIND,
                json!({"delivery_id": row.id}),
                1,
            );
            setup.sender.run(&context).await.unwrap();
            let sql = format!(
                "SELECT body FROM kernel_sandbox_messages WHERE subject = '{}'",
                row.event_name
            );
            let kept: Vec<(String,)> = autoxide_kernel::unstable::db::SqlQueries::sql(
                &autoxide_testkit::all_tenants(&setup.database).read(),
                &sql,
            )
            .all()
            .await
            .unwrap();
            let kept: serde_json::Value = serde_json::from_str(&kept[0].0).unwrap();
            if row.event_name == PERSONAL_EVENT {
                assert_eq!(kept, json!({"delivery_id": row.id}));
            } else {
                assert!(kept["data"]["payload"].is_object(), "{kept}");
            }
        }
    })
    .await
    .unwrap();
}
