//! Liên kết bản ghi, câu trả lời mẫu, chuyển khiếu nại, mức hài lòng (bước 53 mục 4).

use std::sync::{Arc, Mutex};

use autoxide_compliance::api::{CaseRef, ComplaintFromTicket, ComplaintIntake};
use autoxide_kernel::error::Error;
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::resource::{Resource, ResourceResolver};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::json;
use uuid::Uuid;

use super::{Harness, call, harness_with};

/// Khiếu nại giả: một vụ việc cho mỗi `source_ref`, như `compliance` thật.
#[derive(Default)]
pub(crate) struct FakeComplaints(pub Mutex<Vec<(String, Uuid)>>);

#[autoxide_kernel::async_trait]
impl ComplaintIntake for FakeComplaints {
    async fn open(
        &self,
        _: &TenantContext,
        complaint: ComplaintFromTicket,
    ) -> Result<CaseRef, Error> {
        let mut cases = self.0.lock().unwrap();
        if let Some((_, id)) = cases.iter().find(|(source, _)| *source == complaint.source_ref) {
            return Ok(CaseRef::new(*id, false));
        }
        let id = Uuid::now_v7();
        cases.push((complaint.source_ref, id));
        Ok(CaseRef::new(id, true))
    }
}

/// Module giả `shop` có đơn hàng `shop.order:1`.
struct Shop;

struct Orders;

#[autoxide_kernel::async_trait]
impl ResourceResolver for Orders {
    async fn resolve(&self, _: &TenantContext, id: &str) -> Result<Option<Resource>, Error> {
        Ok((id == "1").then(|| Resource::new("Order 1")))
    }
}

impl Module for Shop {
    fn manifest(&self) -> Manifest {
        Manifest::new("shop", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.resource_type("shop.order", Arc::new(Orders))
    }
}

async fn app(test: &TestDatabase) -> (Harness, Arc<FakeComplaints>) {
    let complaints = Arc::new(FakeComplaints::default());
    let provided = complaints.clone();
    let harness = harness_with(test, move |builder| {
        builder.provide::<dyn ComplaintIntake>(provided).module(Shop)
    })
    .await;
    (harness, complaints)
}

async fn open(app: &TestApp) -> String {
    let body = json!({"category": "order", "subject": "Hàng lỗi", "body": "Áo bị rách, tôi muốn khiếu nại.", "name": "An", "locale": "vi"});
    let (status, opened) = call(app, "POST", "/public/tickets", "buyer", Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "{opened}");
    opened["data"]["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn chuyen_khieu_nai_goi_lai_khong_tao_hai_vu_viec() {
    TestDatabase::run(async |test| {
        let (harness, complaints) = app(test).await;
        let app = &harness.app;
        let id = open(app).await;
        let path = format!("/tickets/{id}/escalate");
        let body = json!({"to": "consumer_complaint"});
        let (status, first) = call(app, "POST", &path, "agent", Some(body.clone())).await;
        assert_eq!(status, StatusCode::OK, "{first}");
        assert_eq!(
            (first["data"]["status"].as_str(), first["data"]["resolution"].as_str()),
            (Some("closed"), Some("escalated"))
        );
        let case = first["data"]["case_id"].clone();
        assert!(case.is_string());
        // Gọi lại: không vụ việc thứ hai, phiếu giữ nguyên vụ cũ.
        let (status, again) = call(app, "POST", &path, "agent", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{again}");
        assert_eq!(again["data"]["case_id"], case);
        assert_eq!(complaints.0.lock().unwrap().len(), 1);
        // Người mua không chuyển được.
        let (status, _) = call(app, "POST", &path, "buyer", Some(json!({"to": "platform"}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Lên sàn: phiếu vẫn mở, một lần.
        let other = open(app).await;
        let path = format!("/tickets/{other}/escalate");
        let (status, up) = call(app, "POST", &path, "agent", Some(json!({"to": "platform"}))).await;
        assert_eq!(status, StatusCode::OK, "{up}");
        assert_eq!(up["data"]["escalated_to_platform"], true);
        let (status, problem) =
            call(app, "POST", &path, "agent", Some(json!({"to": "platform"}))).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("support.already_escalated"))
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lien_ket_mau_cau_va_hai_long() {
    TestDatabase::run(async |test| {
        let (harness, _) = app(test).await;
        let app = &harness.app;
        let id = open(app).await;

        // Liên kết qua sổ đối tượng.
        let links = format!("/tickets/{id}/links");
        let (status, problem) =
            call(app, "POST", &links, "agent", Some(json!({"target": "shop.order:2"}))).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("support.link_not_found"))
        );
        let (status, linked) =
            call(app, "POST", &links, "agent", Some(json!({"target": "shop.order:1"}))).await;
        assert_eq!(status, StatusCode::OK, "{linked}");
        assert_eq!(linked["data"], json!(["shop.order:1"]));
        let (_, found) = call(app, "GET", "/tickets?link=shop.order:1", "agent", None).await;
        assert_eq!(found["data"].as_array().unwrap().len(), 1);
        let (_, detail) = call(app, "GET", &format!("/tickets/{id}"), "agent", None).await;
        assert_eq!(detail["data"]["links"], json!(["shop.order:1"]));
        let (status, left) =
            call(app, "DELETE", &format!("{links}/shop.order:1"), "agent", None).await;
        assert_eq!((status, left["data"].clone()), (StatusCode::OK, json!([])));

        // Câu trả lời mẫu có biến, theo ngôn ngữ của người mua.
        let root = app.default_tenant().id().as_uuid();
        let body = json!({"org_id": root, "name": "Đổi hàng", "bodies": {
            "vi": "Chào {customer_name}, phiếu {ticket_number} đã được ghi nhận.",
            "en": "Hello {customer_name}, ticket {ticket_number} is noted."}});
        let (status, saved) = call(app, "POST", "/macros", "agent", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{saved}");
        let macro_id = saved["data"]["id"].as_str().unwrap();
        let (status, rendered) =
            call(app, "POST", &format!("/tickets/{id}/macros/{macro_id}/render"), "agent", None)
                .await;
        assert_eq!(status, StatusCode::OK, "{rendered}");
        assert_eq!(rendered["data"]["body"], "Chào An, phiếu 000001 đã được ghi nhận.");
        let (_, listed) = call(app, "GET", &format!("/macros?org_id={root}"), "agent", None).await;
        assert_eq!(listed["data"].as_array().unwrap().len(), 1);

        // Hài lòng: chỉ khi đã xử lý.
        let rate = format!("/me/tickets/{id}/satisfaction");
        let (status, problem) = call(app, "POST", &rate, "buyer", Some(json!({"rating": 5}))).await;
        assert_eq!(
            (status, problem["code"].as_str()),
            (StatusCode::CONFLICT, Some("support.not_solved"))
        );
        call(app, "PATCH", &format!("/tickets/{id}"), "agent", Some(json!({"status": "solved"})))
            .await;
        let (status, _) = call(app, "POST", &rate, "buyer", Some(json!({"rating": 9}))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, rated) =
            call(app, "POST", &rate, "buyer", Some(json!({"rating": 4, "note": "Ổn"}))).await;
        assert_eq!(status, StatusCode::OK, "{rated}");
        assert_eq!(rated["data"]["satisfaction"], 4);
        let (status, _) = call(app, "POST", &rate, "other", Some(json!({"rating": 1}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

/// Câu trả lời mẫu có phân trang theo tên (bước 70 P9): tên có dấu tiếng Việt, hoa / thường — duyệt từng trang
/// nhỏ ra đúng như một trang lớn, không trùng, không sót (thứ tự theo tên do database quyết, khoá phụ ID). Không
/// còn trần đọc 500. Cursor của danh sách khác hay bị sửa: 422 ở ô `cursor`.
#[tokio::test]
async fn mau_cau_phan_trang_theo_ten_va_con_tro_sai() {
    TestDatabase::run(async |test| {
        let (harness, _) = app(test).await;
        let app = &harness.app;
        let root = app.default_tenant().id().as_uuid();
        // Tên trùng (hai "Ánh", hai "an") để có hoà; các cỡ trang khác nhau cắt qua nhiều ranh giới.
        for name in ["Đổi hàng", "an", "Ánh", "Zeta", "bánh", "Ẩn", "đơn", "Bánh", "Ánh", "an"]
        {
            let body = json!({"org_id": root, "name": name, "bodies": {"vi": "Chào bạn"}});
            let (status, saved) = call(app, "POST", "/macros", "agent", Some(body)).await;
            assert_eq!(status, StatusCode::CREATED, "{saved}");
        }
        let names = |page: &serde_json::Value| -> Vec<String> {
            page["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["name"].as_str().unwrap().to_owned())
                .collect()
        };
        let (_, whole) =
            call(app, "GET", &format!("/macros?org_id={root}&limit=200&count=true"), "agent", None)
                .await;
        assert_eq!(whole["pagination"]["total"], 10, "{whole}");
        let expected = names(&whole);
        let ids = |page: &serde_json::Value| -> Vec<String> {
            page["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_str().unwrap().to_owned())
                .collect()
        };
        let whole_ids = ids(&whole);
        for (order, limit) in [("asc", 3), ("desc", 3), ("asc", 2), ("desc", 2), ("asc", 1)] {
            let mut seen = Vec::new();
            let mut seen_ids = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                let mut uri = format!("/macros?org_id={root}&limit={limit}&order={order}");
                if let Some(cursor) = &cursor {
                    uri.push_str(&format!("&cursor={cursor}"));
                }
                let (status, page) = call(app, "GET", &uri, "agent", None).await;
                assert_eq!(status, StatusCode::OK, "{page}");
                seen.extend(names(&page));
                seen_ids.extend(ids(&page));
                match page["pagination"]["next_cursor"].as_str() {
                    Some(next) => cursor = Some(next.to_owned()),
                    None => break,
                }
            }
            let mut wanted = expected.clone();
            let mut wanted_ids = whole_ids.clone();
            if order == "desc" {
                wanted.reverse();
                wanted_ids.reverse();
            }
            assert_eq!(seen, wanted, "order={order} limit={limit}");
            assert_eq!(seen_ids, wanted_ids, "order={order} limit={limit}: ties ordered by id");
        }

        // Cursor của danh sách khác (cột sắp khác) và cursor bị sửa: lỗi rõ ở ô `cursor`, không 500.
        let (_, first) =
            call(app, "GET", &format!("/macros?org_id={root}&limit=1"), "agent", None).await;
        let cursor = first["pagination"]["next_cursor"].as_str().unwrap().to_owned();
        let tampered = format!("{cursor}x");
        let id = open(app).await;
        let drafts = format!("/tickets/{id}/reply-drafts?cursor={cursor}");
        for uri in [drafts, format!("/macros?org_id={root}&cursor={tampered}")] {
            let (status, problem) = call(app, "GET", &uri, "agent", None).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {problem}");
            assert_eq!(problem["errors"][0]["field"], "cursor", "{problem}");
        }
    })
    .await
    .unwrap();
}

/// Câu trả lời mẫu thuộc người tạo: độ sâu `own` của `support.settings.manage` chỉ sửa / xoá câu của mình (G20 B5b).
#[tokio::test]
async fn do_sau_own_chi_xoa_mau_cau_cua_minh() {
    use autoxide_kernel::access::{Grant, Principal, Scope};
    use autoxide_kernel::tenancy::root_of;
    TestDatabase::run(async |test| {
        let (harness, _) = app(test).await;
        let app = &harness.app;
        let service = super::service_of(app);
        let tenant = app.default_tenant();
        let root = root_of(tenant.id());
        let input = |name: &str| crate::extras::SavedReplyInput {
            org_id: root.as_uuid(),
            name: name.to_owned(),
            bodies: [("vi".to_owned(), "Chào {customer_name}".to_owned())].into(),
        };
        let boss = Principal::with_grants(
            Uuid::from_u128(77),
            [("support.settings.manage".to_owned(), Grant::new(root, Scope::Tenant))],
        );
        let theirs = service.save_reply(&tenant, &boss, None, input("Theirs")).await.unwrap();
        let own = Principal::with_grants(
            Uuid::from_u128(78),
            [("support.settings.manage".to_owned(), Grant::new(root, Scope::Own))],
        );
        let error = service.delete_reply(&tenant, &own, theirs.id).await.unwrap_err();
        assert_eq!(error.code(), "org_out_of_scope");
        let mine = service.save_reply(&tenant, &own, None, input("Mine")).await.unwrap();
        service.delete_reply(&tenant, &own, mine.id).await.unwrap();
    })
    .await
    .unwrap();
}
