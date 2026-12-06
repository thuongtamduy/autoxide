//! Che dữ liệu cá nhân của bài gửi (bước 54 P8, rủi ro còn lại): `forms.read_personal` chỉ có hiệu lực ở đơn vị nó được
//! trao, phiên cần xác nhận lại báo rõ thay vì che lặng lẽ, địa chỉ trang / referrer / dấu vân tay mạng bị che.

use autoxide_kernel::access::{Grant, Scope};
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::access::StepUp;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;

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
        assert_eq!(masked.row.page_url.as_deref(), Some("https://example.com"));
        assert_eq!(masked.row.referrer.as_deref(), Some("https://news.example"));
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
        // Tìm theo chữ (lộ câu trả lời) ở đơn vị B: 403 nêu permission thiếu ở đó (form thì họ thấy rồi).
        let search = InboxFilter { search: Some("Ada".to_owned()), ..InboxFilter::default() };
        let refused = service.list_submissions(&tenant, &reader, form_b, &search, &page()).await;
        assert_eq!(refused.unwrap_err().code(), "org_out_of_scope");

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

/// Đo (rủi ro còn lại "audit mở `begin_write` mỗi lần đọc"): đọc bài gửi đầy đủ ghi một event audit trong một
/// transaction ghi riêng; trên SQLite chỉ có một kết nối ghi. So 200 lần đọc đầy đủ (có audit) với 200 lần đọc bản che
/// (không audit), tuần tự và 8 luồng cùng lúc. Số đo in ra stderr (`--nocapture`).
///
/// Đo 05/12/2026 (máy cloud 4 CPU): SQLite thêm ~0,27 ms/lần (1 luồng) và ~0,19 ms/lần (8 luồng); Postgres ~0,46 ms
/// và ~0,33 ms. Không nghẽn khi đọc song song: giữ một transaction ghi ngắn cho mỗi lần đọc (ghi audit lỗi thì không
/// trả dữ liệu nhạy cảm — Luật 91/2025/QH15 đòi nhật ký xử lý).
#[tokio::test]
async fn do_chi_phi_audit_moi_lan_doc() {
    TestDatabase::run(async |test| {
        const READS: usize = 200;
        let (service, _, database) = service(test, FormsConfig::default()).await;
        let tenant = TenantContext::default_on(database.clone());
        service.create_form(&tenant, &admin(), contact("contact")).await.unwrap();
        let id = send(&tenant, &service, "contact", &visitor("203.0.113.9"), answers("Ada", "ada@example.com"))
            .await
            .unwrap()
            .id;
        let full = admin();
        let masked = user(&["read"]);
        let timed = async |who: &Principal, parallel: usize| {
            let started = std::time::Instant::now();
            let mut tasks = Vec::new();
            for _ in 0..parallel {
                let (service, tenant, who) = (service.clone(), tenant.clone(), who.clone());
                tasks.push(tokio::spawn(async move {
                    for _ in 0..READS / parallel {
                        service.get_submission(&tenant, &who, id).await.unwrap();
                    }
                }));
            }
            for task in tasks {
                task.await.unwrap();
            }
            started.elapsed()
        };
        let _ = timed(&full, 1).await;
        for parallel in [1, 8] {
            let audited = timed(&full, parallel).await;
            let plain = timed(&masked, parallel).await;
            eprintln!(
                "[đo] {:?}, {parallel} luồng: {READS} lần đọc có audit {audited:?}, không audit {plain:?} \
                 (thêm {:?}/lần)",
                test.backend(),
                audited.saturating_sub(plain) / u32::try_from(READS).unwrap()
            );
            assert!(audited.as_secs() < 20, "{audited:?}");
        }
    })
    .await
    .unwrap();
}
