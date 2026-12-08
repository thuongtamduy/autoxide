//! Bộ nháp chiến dịch từ một chương trình khuyến mại (bước 67): `promotions` và `newsletter` là module
//! giả khai đúng tên tool thật (`content` gọi chúng qua sổ tool của kernel, không phụ thuộc crate).
//! Kết quả: trang nháp + lượt AI dựng bố cục, banner nháp link tới chương trình, chiến dịch nháp gắn
//! nhãn quảng cáo; số bịa trong chữ bị gọi lại; thiếu quyền / module thì báo rõ; hạn mức theo gói.
//! Gate chạy trên cả SQLite và Postgres.

use std::sync::Mutex;

use autoxide_kernel::access::Permission;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::module::Manifest;
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::unstable::ai::Prompt;
use autoxide_kernel::unstable::resource::{Resource, ResourceResolver};
use serde::Deserialize;

use super::*;

// Mô tả mượn câu đã dịch của `content.read` / `content.write`: `cargo xtask check` đòi bản dịch cho mọi
// câu trong `src/`, kể cả module thử.
const PROMOTIONS_READ: Permission =
    Permission::new("promotions.read", "Read drafts, revisions and schedules of posts and pages.");
const NEWSLETTER_MANAGE: Permission = Permission::new(
    "newsletter.manage",
    "Create posts and pages, edit drafts, add translations, restore revisions, make preview links.",
);

#[derive(Debug, Deserialize, Validate, Schema)]
struct PromotionId {
    id: Uuid,
}

#[derive(Debug, Deserialize, Validate, Schema)]
struct CampaignInput {
    list_id: Uuid,
    subject: String,
    preheader: Option<String>,
    body_text: String,
    locale: Option<String>,
    advertising: Option<bool>,
}

struct Promotions {
    id: Uuid,
}

/// Sổ đối tượng: chương trình đang chạy, công khai (banner link tới nó).
struct PromotionResolver;

#[autoxide_kernel::async_trait]
impl ResourceResolver for PromotionResolver {
    async fn resolve(&self, _: &TenantContext, _: &str) -> Result<Option<Resource>, Error> {
        Ok(Some(Resource::new("Sale cuối tháng").public(true)))
    }
}

impl Module for Promotions {
    fn manifest(&self) -> Manifest {
        Manifest::new("promotions", "").permissions([PROMOTIONS_READ])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.resource_type("promotions.promotion", Arc::new(PromotionResolver))?;
        context.tools({
let known = self.id;
        vec![
            Tool::new(
                "get_promotion",
                "Get a promotion.",
                move |_: TenantContext, _: Principal, input: PromotionId| async move {
                    if input.id != known {
                        // Mã của module giả phải mang tiền tố `content.` (`cargo xtask check`).
                        return Err(crate::service::entry_not_found(input.id));
                    }
                    Ok(json!({
                        "id": known, "status": "active",
                        "rule": {"kind": "flash_sale", "value_bp": 2000, "ends_at": "2026-11-30T17:00:00Z", "org_id": "0192"},
                        "texts": [{"locale": "vi", "title": "Sale cuối tháng", "terms": "Áp dụng tới 30/11."}],
                        "usage_count": 7,
                    }))
                },
            )
            .requires(PROMOTIONS_READ)
            .read_only(),
        ]
})?;
        Ok(())
    }
}

struct Newsletter {
    sent: Arc<Mutex<Vec<Value>>>,
}

impl Module for Newsletter {
    fn manifest(&self) -> Manifest {
        Manifest::new("newsletter", "").permissions([NEWSLETTER_MANAGE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.tools({
            let sent = self.sent.clone();
            vec![
                Tool::new(
                    "create_campaign",
                    "Write a draft campaign.",
                    move |_: TenantContext, _: Principal, input: CampaignInput| {
                        let sent = sent.clone();
                        async move {
                            sent.lock().unwrap().push(json!({
                                "list_id": input.list_id, "subject": input.subject,
                                "preheader": input.preheader, "body_text": input.body_text,
                                "locale": input.locale, "advertising": input.advertising,
                            }));
                            Ok::<_, Error>(
                                json!({"id": Uuid::now_v7(), "status": "draft", "version": "1"}),
                            )
                        }
                    },
                )
                .requires(NEWSLETTER_MANAGE),
            ]
        })?;
        Ok(())
    }
}

fn layout() -> Value {
    json!({"layout_json": json!({"type": "layout", "schema": 1, "sections": [
        {"id": "hero", "block": "content.hero", "props": {"heading": "Sale cuối tháng", "text": "Đồ mới mỗi tuần."}}
    ]}).to_string()})
}

/// Mô hình giả: trả bố cục cho lượt dựng trang; chữ chiến dịch theo kịch bản (lần đầu có số bịa).
fn model(copies: Vec<Value>, prompts: Arc<Mutex<Vec<String>>>) -> FakeTextModel {
    let copies = Mutex::new(copies);
    FakeTextModel::new(move |prompt: &Prompt| {
        let text: Vec<String> = prompt.input.iter().map(|part| format!("{part:?}")).collect();
        prompts.lock().unwrap().push(format!("{} {}", prompt.purpose, text.join(" ")));
        if prompt.purpose == "content.ai_page" {
            return Ok(layout());
        }
        let mut list = copies.lock().unwrap();
        Ok(if list.len() > 1 { list.remove(0) } else { list[0].clone() })
    })
}

fn copy(title: &str) -> Value {
    json!({
        "banner": {"title": title, "subtitle": "Tới 30/11", "cta_label": "Mua ngay"},
        "newsletter": {"subject": "Sale cuối tháng", "preheader": "Giảm 20%", "body_text": "Giảm 20% tới 30/11."},
    })
}

const ADMIN: [&str; 7] = [
    "content.read",
    "content.write",
    "content.publish",
    "content.banners",
    "content.manage",
    "promotions.read",
    "newsletter.manage",
];
const WRITER: [&str; 3] = ["content.read", "content.write", "promotions.read"];
/// API key của `writer` (token `writer-key`).
const WRITER_KEY: Uuid = Uuid::from_u128(0xc0de);

async fn campaign_app(
    test: &TestDatabase,
    model: FakeTextModel,
    promotion: Uuid,
    sent: &Arc<Mutex<Vec<Value>>>,
    with_newsletter: bool,
) -> TestApp {
    let media: Arc<dyn Media> = Arc::new(FakeMedia::default());
    let text: Arc<dyn TextModel> = Arc::new(model);
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::disabled());
    let mut builder = TestApp::builder(test)
        .user("admin", 1, &ADMIN)
        .user("writer", 2, &WRITER)
        .user("stranger", 3, &["content.read", "content.write_own", "promotions.read"])
        // `writer` gọi qua API key `WRITER_KEY` (cùng người).
        .principal(
            "writer-key",
            Principal::new(Uuid::from_u128(2), WRITER.map(str::to_owned)).via_api_key(WRITER_KEY),
        )
        // Job AI tra lại người yêu cầu lúc chạy: module thấy người dùng giả.
        .publish_users()
        .provide::<dyn Media>(media)
        .provide::<dyn TextModel>(text)
        .provide::<dyn Embedder>(embedder)
        .module(crate::module())
        .module(Promotions { id: promotion });
    if with_newsletter {
        builder = builder.module(Newsletter { sent: sent.clone() });
    }
    let app = builder.build().await.unwrap();
    presets(&app).await;
    app
}

/// Nạp các vị trí banner mẫu (có `top_strip`, vị trí chữ).
async fn presets(app: &TestApp) {
    let seeded = send(app, "POST", "/placements/presets", Some("admin"), &[], None).await;
    assert!(seeded.status_code().is_success(), "{}", seeded.json());
}

async fn run_jobs(app: &TestApp) {
    let worker = app.modules().worker(2).unwrap();
    while worker.run_once().await.unwrap() > 0 {}
}

#[tokio::test]
async fn bo_nhap_chien_dich_tao_ba_ban_nhap_va_khong_bia_so() {
    TestDatabase::run(async |test| {
        let promotion = Uuid::now_v7();
        let prompts = Arc::new(Mutex::new(Vec::new()));
        // Lần đầu: banner ghi "Giảm 50%" (không có trong chương trình) → bị gọi lại kèm lỗi.
        let fake = model(vec![copy("Giảm 50% hôm nay"), copy("Giảm 20% cuối tháng")], prompts.clone());
        let sent = Arc::new(Mutex::new(Vec::new()));
        let app = campaign_app(test, fake, promotion, &sent, true).await;
        let list = Uuid::now_v7();
        let body = json!({
            "promotion_id": promotion, "locale": "vi",
            "channels": ["page", "banner", "newsletter"],
            "banner_placement": "top_strip", "newsletter_list_id": list,
        });

        // Thiếu `content.banners` / `newsletter.manage`: không được xin kênh đó.
        let refused = send(&app, "POST", "/campaign-drafts", Some("writer"), &[], Some(body.clone())).await;
        assert_eq!(refused.status_code(), StatusCode::FORBIDDEN, "{}", refused.json());
        // Kênh lạ, thiếu vị trí banner và danh sách: báo một lần.
        let wrong = send(&app, "POST", "/campaign-drafts", Some("admin"), &[],
            Some(json!({"promotion_id": promotion, "channels": ["page", "sms", "banner", "newsletter"]}))).await;
        assert_eq!(wrong.status_code(), StatusCode::UNPROCESSABLE_ENTITY);
        let fields: Vec<String> = wrong.json()["errors"].as_array().unwrap().iter()
            .map(|error| error["field"].as_str().unwrap().to_owned()).collect();
        assert_eq!(fields, ["channels[1]", "banner_placement", "newsletter_list_id"]);
        // Chương trình không có: lỗi của `promotions`, trước khi xếp hàng.
        let missing = send(&app, "POST", "/campaign-drafts", Some("admin"), &[],
            Some(json!({"promotion_id": Uuid::now_v7(), "channels": ["page"]}))).await;
        assert_eq!(missing.status_code(), StatusCode::NOT_FOUND);
        assert_eq!(missing.json()["code"], "content.not_found");

        let queued = send(&app, "POST", "/campaign-drafts", Some("admin"), &[], Some(body)).await;
        assert_eq!(queued.status_code(), StatusCode::ACCEPTED, "{}", queued.json());
        assert_eq!(queued.json()["data"]["status"], "queued");
        let id = queued.json()["data"]["id"].as_str().unwrap().to_owned();
        run_jobs(&app).await;

        let done = send(&app, "GET", &format!("/campaign-drafts/{id}"), Some("admin"), &[], None).await;
        assert_eq!(done.status_code(), StatusCode::OK, "{}", done.json());
        let data = done.json()["data"].clone();
        assert_eq!(data["status"], "succeeded", "{data}");
        assert_eq!(data["tries"], 2);
        let results = data["results"].as_array().unwrap();
        assert_eq!(results.len(), 3);
        assert!(results.iter().all(|result| result["status"] == "created"), "{data}");

        // Trang: bản nháp có bố cục do AI dựng, không tự đăng.
        let page = &results[0];
        assert_eq!(page["kind"], "content.entry");
        let entry = send(&app, "GET", &format!("/entries/{}", page["id"].as_str().unwrap()), Some("admin"), &[], None).await;
        assert_eq!(entry.json()["data"]["status"], "draft");
        assert_eq!(entry.json()["data"]["ai_assisted"], true);
        assert_eq!(entry.json()["data"]["title"], "Sale cuối tháng");
        let turn = send(&app, "GET", &format!("/entries/{}/ai/thread", page["id"].as_str().unwrap()), Some("admin"), &[], None).await;
        assert_eq!(turn.json()["data"][0]["status"], "succeeded", "{}", turn.json());
        let entry = send(&app, "GET", &format!("/entries/{}", page["id"].as_str().unwrap()), Some("admin"), &[], None).await;
        assert_eq!(entry.json()["data"]["body"]["type"], "layout");

        // Banner: nháp, chữ không bịa số, link tới chương trình.
        let banner = send(&app, "GET", &format!("/banners/{}", results[1]["id"].as_str().unwrap()), Some("admin"), &[], None).await;
        assert_eq!(banner.status_code(), StatusCode::OK, "{}", banner.json());
        let banner = banner.json()["data"].clone();
        assert_eq!(banner["status"], "draft");
        assert_eq!(banner["title"], "Giảm 20% cuối tháng");
        assert_eq!(banner["ai_assisted"], true);
        assert_eq!(banner["link"]["kind"], "promotions.promotion", "{banner}");

        // Chiến dịch: nháp gắn nhãn quảng cáo, đúng danh sách.
        let mail = sent.lock().unwrap()[0].clone();
        assert_eq!(mail["list_id"], json!(list));
        assert_eq!(mail["advertising"], true);
        assert_eq!(mail["locale"], "vi");

        // Mô hình chỉ thấy dữ liệu của chương trình, không thấy ID nội bộ hay bộ đếm.
        let seen = prompts.lock().unwrap().join("\n");
        assert!(seen.contains("unknown_number") || seen.contains("not in the promotion facts"), "{seen}");
        assert!(!seen.contains("usage_count"));
        assert!(!seen.contains("\"0192\""));

        // Người khác chỉ có `content.write_own`: không thấy yêu cầu của admin.
        let hidden = send(&app, "GET", &format!("/campaign-drafts/{id}"), Some("stranger"), &[], None).await;
        assert_eq!(hidden.status_code(), StatusCode::NOT_FOUND);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn bo_nhap_chien_dich_bao_ro_khi_thieu_module_hay_chu_hong() {
    TestDatabase::run(async |test| {
        let promotion = Uuid::now_v7();
        let prompts = Arc::new(Mutex::new(Vec::new()));
        // Chữ luôn có số bịa: hết lượt thử → kênh banner thất bại, trang vẫn tạo được.
        let fake = model(vec![json!({"banner": copy("Giảm 70%")["banner"]})], prompts);
        let sent = Arc::new(Mutex::new(Vec::new()));
        let app = campaign_app(test, fake, promotion, &sent, false).await;
        let no_newsletter = send(&app, "POST", "/campaign-drafts", Some("admin"), &[],
            Some(json!({"promotion_id": promotion, "channels": ["newsletter"], "newsletter_list_id": Uuid::now_v7()}))).await;
        assert_eq!(no_newsletter.status_code(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(no_newsletter.json()["code"], "content.campaign_module_unavailable");

        let queued = send(&app, "POST", "/campaign-drafts", Some("admin"), &[],
            Some(json!({"promotion_id": promotion, "channels": ["page", "banner"], "banner_placement": "top_strip"}))).await;
        assert_eq!(queued.status_code(), StatusCode::ACCEPTED, "{}", queued.json());
        let id = queued.json()["data"]["id"].as_str().unwrap().to_owned();
        run_jobs(&app).await;
        let data = send(&app, "GET", &format!("/campaign-drafts/{id}"), Some("admin"), &[], None).await.json()["data"].clone();
        assert_eq!(data["status"], "partial", "{data}");
        assert_eq!(data["tries"], 3);
        assert_eq!(data["results"][0]["status"], "created");
        assert_eq!(data["results"][1]["status"], "failed");
        assert_eq!(data["results"][1]["error_code"], "content.campaign_copy_invalid");
    })
    .await
    .unwrap();
}

/// Job bộ nháp chạy bằng quyền LÚC CHẠY của người yêu cầu: key đã dùng bị thu hồi, bị hạ quyền, tài khoản bị khoá
/// → yêu cầu thất bại `content.ai_requester_gone`, không tạo nháp nào, mô hình không được gọi.
#[tokio::test]
async fn bo_nhap_chien_dich_khong_chay_thay_nguoi_da_mat_quyen() {
    TestDatabase::run(async |test| {
        let promotion = Uuid::now_v7();
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let fake = model(vec![copy("Giảm 20% cuối tháng")], prompts.clone());
        let sent = Arc::new(Mutex::new(Vec::new()));
        let app = campaign_app(test, fake, promotion, &sent, false).await;
        let body = json!({"promotion_id": promotion, "channels": ["page"]});
        let ask = async |who: &str| {
            let queued = send(&app, "POST", "/campaign-drafts", Some(who), &[], Some(body.clone())).await;
            assert_eq!(queued.status_code(), StatusCode::ACCEPTED, "{}", queued.json());
            queued.json()["data"]["id"].as_str().unwrap().to_owned()
        };
        let refused = async |id: &str| {
            let data = send(&app, "GET", &format!("/campaign-drafts/{id}"), Some("admin"), &[], None).await.json()["data"].clone();
            assert_eq!((data["status"].as_str(), data["error_code"].as_str()), (Some("failed"), Some("content.ai_requester_gone")), "{data}");
            assert_eq!(data["results"], json!([]), "no draft made");
        };

        let keyed = ask("writer-key").await;
        app.users().revoke(WRITER_KEY);
        run_jobs(&app).await;
        refused(&keyed).await;

        let demoted = ask("writer").await;
        app.users().set("writer", Principal::new(Uuid::from_u128(2), ["content.read".to_owned(), "promotions.read".to_owned()]));
        run_jobs(&app).await;
        refused(&demoted).await;

        app.users().set("writer", Principal::new(Uuid::from_u128(2), WRITER.map(str::to_owned)));
        let locked = ask("writer").await;
        app.users().remove("writer");
        app.users().remove("writer-key");
        run_jobs(&app).await;
        refused(&locked).await;
        assert!(prompts.lock().unwrap().is_empty(), "the model is never called for someone gone");

        // Mất riêng quyền của một kênh (`content.banners`): kênh đó thất bại, mô hình không viết chữ cho nó.
        let banner = json!({"promotion_id": promotion, "channels": ["banner"], "banner_placement": "top_strip"});
        let queued = send(&app, "POST", "/campaign-drafts", Some("admin"), &[], Some(banner)).await;
        assert_eq!(queued.status_code(), StatusCode::ACCEPTED, "{}", queued.json());
        let id = queued.json()["data"]["id"].as_str().unwrap().to_owned();
        let without_banners = ADMIN.iter().filter(|name| **name != "content.banners").map(|name| (*name).to_owned());
        app.users().set("admin", Principal::new(Uuid::from_u128(1), without_banners));
        run_jobs(&app).await;
        app.users().set("admin", Principal::new(Uuid::from_u128(1), ADMIN.map(str::to_owned)));
        let data = send(&app, "GET", &format!("/campaign-drafts/{id}"), Some("admin"), &[], None).await.json()["data"].clone();
        assert_eq!(data["status"], "failed", "{data}");
        assert_eq!(data["results"][0]["error_code"], "content.ai_requester_gone", "{data}");
        assert!(prompts.lock().unwrap().is_empty());

        // Còn quyền: chạy như cũ.
        let kept = ask("admin").await;
        run_jobs(&app).await;
        let data = send(&app, "GET", &format!("/campaign-drafts/{kept}"), Some("admin"), &[], None).await.json()["data"].clone();
        assert_eq!(data["status"], "succeeded", "{data}");
    })
    .await
    .unwrap();
}

/// Tài khoản bị khoá ĐÚNG lúc mô hình đang viết chữ banner: kiểm lại ngay trước khi ghi → kênh thất bại
/// `content.ai_requester_gone`, không có banner nháp nào (mô hình đã được gọi).
#[tokio::test]
async fn bo_nhap_chien_dich_bi_khoa_trong_luc_mo_hinh_viet_thi_khong_ghi() {
    TestDatabase::run(async |test| {
        let promotion = Uuid::now_v7();
        let users: Arc<std::sync::OnceLock<autoxide_testkit::FakeUsers>> = Arc::default();
        let during = users.clone();
        let calls = Arc::new(Mutex::new(0));
        let counted = calls.clone();
        let fake = FakeTextModel::new(move |prompt: &Prompt| {
            if prompt.purpose == "content.ai_page" {
                return Ok(layout());
            }
            *counted.lock().unwrap() += 1;
            if let Some(users) = during.get() {
                users.remove("admin");
            }
            // Chỉ kênh banner được xin: chỉ phần `banner`.
            Ok(json!({"banner": copy("Giảm 20% cuối tháng")["banner"].clone()}))
        });
        let sent = Arc::new(Mutex::new(Vec::new()));
        let app = campaign_app(test, fake, promotion, &sent, false).await;
        assert!(users.set(app.users().clone()).is_ok());
        let body = json!({"promotion_id": promotion, "channels": ["banner"], "banner_placement": "top_strip"});
        let queued = send(&app, "POST", "/campaign-drafts", Some("admin"), &[], Some(body)).await;
        assert_eq!(queued.status_code(), StatusCode::ACCEPTED, "{}", queued.json());
        let id = queued.json()["data"]["id"].as_str().unwrap().to_owned();
        run_jobs(&app).await;
        assert_eq!(*calls.lock().unwrap(), 1, "the model wrote the copy");
        app.users().set("admin", Principal::new(Uuid::from_u128(1), ADMIN.map(str::to_owned)));
        let data = send(&app, "GET", &format!("/campaign-drafts/{id}"), Some("admin"), &[], None).await.json()["data"].clone();
        assert_eq!(data["status"], "failed", "{data}");
        assert_eq!(data["results"][0]["error_code"], "content.ai_requester_gone", "{data}");
        assert_eq!(data["results"][0]["status"], "failed", "{data}");
        let banners = send(&app, "GET", "/banners?limit=50", Some("admin"), &[], None).await;
        assert_eq!(banners.status_code(), StatusCode::OK, "{}", banners.json());
        assert_eq!(banners.json()["data"], json!([]), "no banner draft");
    })
    .await
    .unwrap();
}

/// Kiểm lại quyền ngay trước khi ghi: người yêu cầu bị khoá trong lúc mô hình viết chữ → không tạo banner, không tạo
/// chiến dịch nháp; yêu cầu vẫn kết thúc (không kẹt `queued`), từng kênh mang `content.ai_requester_gone`.
#[tokio::test]
async fn bo_nhap_chien_dich_kiem_lai_quyen_truoc_khi_ghi() {
    TestDatabase::run(async |test| {
        let promotion = Uuid::now_v7();
        // Danh bạ của app chỉ có sau khi dựng app: mô hình giả khoá người yêu cầu khi được gọi.
        let users: Arc<Mutex<Option<autoxide_testkit::FakeUsers>>> = Default::default();
        let locks = users.clone();
        let fake = FakeTextModel::new(move |_: &Prompt| {
            if let Some(users) = locks.lock().unwrap().as_ref() {
                users.remove("admin");
            }
            Ok(copy("Giảm 20% cuối tháng"))
        });
        let sent = Arc::new(Mutex::new(Vec::new()));
        let app = campaign_app(test, fake, promotion, &sent, true).await;
        *users.lock().unwrap() = Some(app.users().clone());
        let body = json!({
            "promotion_id": promotion, "locale": "vi", "channels": ["banner", "newsletter"],
            "banner_placement": "top_strip", "newsletter_list_id": Uuid::now_v7(),
        });
        let queued = send(&app, "POST", "/campaign-drafts", Some("admin"), &[], Some(body)).await;
        assert_eq!(queued.status_code(), StatusCode::ACCEPTED, "{}", queued.json());
        let id = queued.json()["data"]["id"].as_str().unwrap().to_owned();
        run_jobs(&app).await;

        app.users().set("admin", Principal::new(Uuid::from_u128(1), ADMIN.map(str::to_owned)));
        let data = send(&app, "GET", &format!("/campaign-drafts/{id}"), Some("admin"), &[], None)
            .await
            .json()["data"]
            .clone();
        assert_eq!(data["status"], "failed", "{data}");
        let codes: Vec<&str> = data["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|result| result["error_code"].as_str().unwrap())
            .collect();
        assert_eq!(codes, ["content.ai_requester_gone", "content.ai_requester_gone"], "{data}");
        assert!(sent.lock().unwrap().is_empty(), "no draft campaign");
        let banners = send(&app, "GET", "/banners?limit=50", Some("admin"), &[], None).await;
        assert_eq!(banners.json()["data"], json!([]), "no draft banner");
    })
    .await
    .unwrap();
}

/// Bộ xác thực của job (thay bộ của app): lần tra thứ `at` xoá tài khoản (event `privacy::USER_DELETED` qua một
/// service trên cùng database), rồi vẫn trả người đó — như tài khoản bị xoá ngay SAU lần kiểm lại trước khi ghi.
struct DeletesAt {
    users: autoxide_testkit::FakeUsers,
    forget: Mutex<Option<Arc<crate::service::ContentService>>>,
    calls: std::sync::atomic::AtomicUsize,
    at: usize,
}

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::access::Authenticator for DeletesAt {
    async fn authenticate(
        &self,
        token: Option<&str>,
        hint: &autoxide_kernel::unstable::tenancy::TenantHint,
    ) -> Result<Principal, Error> {
        self.users.authenticator().authenticate(token, hint).await
    }

    async fn principal_of(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<Option<Principal>, Error> {
        self.users.authenticator().principal_of(tenant, user).await
    }

    async fn acting_principal_of(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<Option<Principal>, Error> {
        use autoxide_kernel::event::EventHandler as _;
        let found = self.users.authenticator().acting_principal_of(tenant, user).await?;
        if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == self.at {
            let forget = self.forget.lock().unwrap().clone();
            if let Some(forget) = forget {
                let deleted = autoxide_kernel::event::Delivered::new(
                    tenant.clone(),
                    "auth",
                    autoxide_kernel::privacy::USER_DELETED.to_owned(),
                    json!({"before": {"id": user}}),
                );
                forget.handle(&deleted).await?;
            }
        }
        Ok(found)
    }

    async fn credential_active(&self, tenant: &TenantContext, key: Uuid) -> Result<bool, Error> {
        self.users.authenticator().credential_active(tenant, key).await
    }
}

/// Tài khoản người yêu cầu bị xoá trong lúc bộ nháp chiến dịch đang tạo nháp (sau lần kiểm lại cuối): kết quả của
/// việc xoá đứng nguyên (`failed`, `content.ai_requester_gone`, `requested_by: null`) — job không ghi đè; banner nháp
/// và trang nháp vừa tạo không giữ ID người đã xoá; lượt AI dựng trang cũng kết thúc, không chạy thay ai.
#[tokio::test]
async fn xoa_tai_khoan_giua_luc_tao_nhap_chien_dich_khong_bi_ghi_de() {
    TestDatabase::run(async |test| {
        let promotion = Uuid::now_v7();
        let admin = Principal::new(Uuid::from_u128(1), ADMIN.map(str::to_owned));
        let users = autoxide_testkit::FakeUsers::default();
        users.set("admin", admin.clone());
        // Lần tra thứ hai: lần kiểm lại ngay trước khi tạo banner (lần đầu là lúc bắt đầu chạy).
        let deletes =
            Arc::new(DeletesAt { users, forget: Mutex::new(None), calls: Default::default(), at: 2 });
        let text: Arc<dyn TextModel> = Arc::new(model(
            vec![json!({"banner": {"title": "Giảm 20% cuối tháng", "subtitle": "Tới 30/11", "cta_label": "Mua ngay"}})],
            Default::default(),
        ));
        let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::disabled());
        let app = TestApp::builder(test)
            .user("admin", 1, &ADMIN)
            .provide::<dyn autoxide_kernel::unstable::access::Authenticator>(deletes.clone())
            .provide::<dyn Media>(Arc::new(FakeMedia::default()))
            .provide::<dyn TextModel>(text.clone())
            .provide::<dyn Embedder>(embedder.clone())
            .module(crate::module())
            .module(Promotions { id: promotion })
            .build()
            .await
            .unwrap();
        presets(&app).await;
        let (forget, _, _) =
            crate::testing::service_in(test, crate::testing::config(&[]), text, embedder, &app).await;
        *deletes.forget.lock().unwrap() = Some(forget);
        let body = json!({
            "promotion_id": promotion, "locale": "vi", "channels": ["page", "banner"],
            "banner_placement": "top_strip",
        });
        let queued = send(&app, "POST", "/campaign-drafts", Some("admin"), &[], Some(body)).await;
        assert_eq!(queued.status_code(), StatusCode::ACCEPTED, "{}", queued.json());
        let id = queued.json()["data"]["id"].as_str().unwrap().to_owned();
        run_jobs(&app).await;

        let data = send(&app, "GET", &format!("/campaign-drafts/{id}"), Some("admin"), &[], None)
            .await
            .json()["data"]
            .clone();
        assert_eq!(
            (&data["status"], &data["error_code"], &data["requested_by"]),
            (&json!("failed"), &json!("content.ai_requester_gone"), &Value::Null),
            "{data}"
        );
        let all = autoxide_testkit::all_tenants(app.database());
        let creators: Vec<(Option<Uuid>,)> = all
            .read()
            .sql("SELECT created_by FROM content_banners UNION ALL SELECT created_by FROM content_entries")
            .all()
            .await
            .unwrap();
        assert!(creators.len() >= 2, "a draft banner and a draft page were made: {creators:?}");
        assert!(creators.iter().all(|(by,)| by.is_none()), "{creators:?}");
        let turns: Vec<(String, Uuid)> =
            all.read().sql("SELECT status, requested_by FROM content_ai_turns").all().await.unwrap();
        assert_eq!(turns, [("failed".to_owned(), Uuid::nil())]);
    })
    .await
    .unwrap();
}
