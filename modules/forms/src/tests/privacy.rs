//! Che dữ liệu cá nhân của bài gửi (bước 54 P8, rủi ro còn lại): `forms.read_personal` chỉ có hiệu lực ở đơn vị nó được
//! trao, phiên cần xác nhận lại báo rõ thay vì che lặng lẽ, địa chỉ trang / referrer / dấu vân tay mạng bị che.

use autoxide_kernel::access::{Grant, Scope, StepUp};
use autoxide_kernel::tenancy::{DEFAULT_TENANT, OrgId, OrgTree, root_of};

use super::*;

/// Gửi một bài vào form `key`, kèm địa chỉ trang và referrer có phần query mang dữ liệu cá nhân.
async fn send_from_page(tenant: &TenantContext, service: &FormsService, key: &str) -> Uuid {
    let input = PublicSubmission {
        data: answers("Ada", "ada@example.com"),
        locale: Some("vi".to_owned()),
        page_url: Some("https://example.com/contact?email=ada@example.com#form".to_owned()),
        referrer: Some("https://ada:secret@news.example/issue/7?u=0901234567".to_owned()),
        form_token: Some(token(tenant, service, key).await),
        ..PublicSubmission::default()
    };
    service.submit(tenant, key, None, &visitor("203.0.113.9"), input).await.unwrap().id
}

#[tokio::test]
async fn read_personal_theo_nut_step_up_bao_ro_va_che_dia_chi_trang() {
    TestDatabase::run(async |test| {
        let (service, _, database) = service(test, FormsConfig::default()).await;
        let tenant = TenantContext::default_on(database.clone());
        let (a, b) = (OrgId::from_uuid(Uuid::now_v7()), OrgId::from_uuid(Uuid::now_v7()));
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let root = OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, a, root, 8).await.unwrap();
        OrgTree::insert(&write, DEFAULT_TENANT, b, root, 8).await.unwrap();
        write.commit().await.unwrap();

        let mut at_a = contact("at-a");
        at_a.org_id = Some(a.as_uuid());
        let mut at_b = contact("at-b");
        at_b.org_id = Some(b.as_uuid());
        let form_a = service.create_form(&tenant, &admin(), at_a).await.unwrap().row.id;
        let form_b = service.create_form(&tenant, &admin(), at_b).await.unwrap().row.id;
        let in_a = send_from_page(&tenant, &service, "at-a").await;
        let in_b = send_from_page(&tenant, &service, "at-b").await;

        // Đọc bài của cả khách, thấy dữ liệu cá nhân chỉ ở đơn vị A.
        let reader = Principal::with_grants(
            Uuid::now_v7(),
            [
                ("forms.read".to_owned(), Grant::new(root_of(DEFAULT_TENANT), Scope::Tenant)),
                ("forms.read_personal".to_owned(), Grant::new(a, Scope::Subtree)),
            ],
        );
        let full = service.get_submission(&tenant, &reader, in_a).await.unwrap();
        assert_eq!(full.row.email.as_deref(), Some("ada@example.com"));
        assert_eq!(full.data["name"], "Ada");
        assert!(full.row.page_url.as_deref().is_some_and(|url| url.contains("email=")));

        let masked = service.get_submission(&tenant, &reader, in_b).await.unwrap();
        assert_eq!(
            masked.row.email.as_deref(),
            Some("a•••@example.com"),
            "unit B is outside read_personal"
        );
        assert_eq!(masked.data["name"], "•••");
        assert_eq!(masked.row.page_url.as_deref(), Some("https://example.com/contact"));
        assert_eq!(masked.row.referrer.as_deref(), Some("https://news.example/issue/7"));
        assert_eq!(masked.row.ip_fingerprint.as_deref(), Some("•••"));
        assert_eq!(masked.consent.as_ref().unwrap()["ip_fingerprint"], "•••");
        let text = serde_json::to_string(&masked.consent).unwrap();
        assert!(!text.contains("ada"), "{text}");

        // Danh sách theo form: cùng luật.
        let listed = service
            .list_submissions(&tenant, &reader, form_b, &InboxFilter::default(), &page())
            .await
            .unwrap();
        assert_eq!(listed.data[0].row.email.as_deref(), Some("a•••@example.com"));
        let listed = service
            .list_submissions(&tenant, &reader, form_a, &InboxFilter::default(), &page())
            .await
            .unwrap();
        assert_eq!(listed.data[0].row.email.as_deref(), Some("ada@example.com"));
        // Tìm theo chữ (lộ câu trả lời) ở đơn vị B: bị từ chối như form không có.
        let search = InboxFilter { search: Some("Ada".to_owned()), ..InboxFilter::default() };
        let refused = service.list_submissions(&tenant, &reader, form_b, &search, &page()).await;
        assert!(refused.is_err());

        // Khách đánh dấu `forms.read_personal` cần xác nhận lại, phiên đã cũ: lỗi rõ, không che lặng lẽ.
        let window = autoxide_kernel::time::Duration::from_mins(15);
        let stale = admin().with_step_up(
            StepUp::new(None, window).with_marked(["forms.read_personal".to_owned()]),
        );
        let error = service.get_submission(&tenant, &stale, in_a).await.unwrap_err();
        assert_eq!(error.code(), "step_up_required");
        // Không có quyền thì vẫn đọc được bản đã che (không có gì để xác nhận lại).
        let plain = user(&["read"]).with_step_up(
            StepUp::new(None, window).with_marked(["forms.read_personal".to_owned()]),
        );
        let masked = service.get_submission(&tenant, &plain, in_a).await.unwrap();
        assert_eq!(masked.row.email.as_deref(), Some("a•••@example.com"));
    })
    .await
    .unwrap();
}
