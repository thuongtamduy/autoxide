//! Việc AI chạy thay người yêu cầu khi bộ xác thực LỖI (database của `auth` bận, không phải "người dùng không còn"):
//! lượt trang AI, bộ nháp chiến dịch và yêu cầu dịch (lần chạy cuối) kết thúc `failed` mang mã lỗi đó — không kẹt
//! `queued`, không chạy thay ai, mô hình không được gọi.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::ai::Prompt;
use autoxide_kernel::unstable::tenancy::TenantHint;
use autoxide_testkit::ai::{FakeEmbedder, FakeTextModel};

use super::*;
use crate::ai::pages::TurnKind;
use crate::entity::ai_turn::AiTurnRow;
use crate::entity::campaign_draft::CampaignDraftRow;
use crate::entity::translation_request::TranslationRequestRow;
use crate::service::ContentService;
use crate::testing::service_with;

/// Bộ xác thực mà mọi lần tra đều lỗi (như database của `auth` không trả lời).
struct Broken;

fn broken() -> Error {
    Error::internal("the authenticator's database is down")
}

#[autoxide_kernel::async_trait]
impl Authenticator for Broken {
    async fn authenticate(&self, _: Option<&str>, _: &TenantHint) -> Result<Principal, Error> {
        Err(broken())
    }

    async fn principal_of(&self, _: &TenantContext, _: Uuid) -> Result<Option<Principal>, Error> {
        Err(broken())
    }

    async fn acting_principal_of(
        &self,
        _: &TenantContext,
        _: Uuid,
    ) -> Result<Option<Principal>, Error> {
        Err(broken())
    }

    async fn credential_active(&self, _: &TenantContext, _: Uuid) -> Result<bool, Error> {
        Err(broken())
    }
}

/// Service thật (bộ xác thực của danh bạ giả) để xếp việc, và một service trên cùng database với bộ xác thực lỗi
/// để chạy việc.
async fn services(
    test: &TestDatabase,
    ai: Arc<FakeTextModel>,
) -> (Arc<ContentService>, ContentService, Database) {
    let embedder = || Arc::new(FakeEmbedder::disabled());
    let (content, _, database) = service_with(test, config(&[]), ai.clone(), embedder()).await;
    let (other, _, _) = service_with(test, config(&[]), ai, embedder()).await;
    let failing =
        Arc::into_inner(other).unwrap().with_access(Some(Arc::new(Broken)), Default::default());
    (content, failing, database)
}

#[tokio::test]
async fn bo_xac_thuc_loi_thi_viec_ai_ket_thuc_failed() {
    TestDatabase::run(async |test| {
        let ai = Arc::new(FakeTextModel::new(|_: &Prompt| Ok(json!({}))));
        let (content, failing, database) = services(test, ai.clone()).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let rows = autoxide_testkit::all_tenants(&database);

        // Lượt trang AI.
        let made = content.create(&tenant, &ada, page("Sale", None)).await.unwrap();
        let turn = content
            .request_ai_page(&tenant, &ada, made.id, TurnKind::Compose, "Trang sale", None)
            .await
            .unwrap();
        failing.run_ai_page(&tenant, turn.id).await.unwrap();
        let after = rows
            .read()
            .find::<AiTurnRow>()
            .filter(AiTurnRow::ID.eq(turn.id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (after.status.as_str(), after.error_code.as_deref()),
            ("failed", Some("internal_error"))
        );

        // Bộ nháp chiến dịch (dòng xếp sẵn; tạo qua REST cần module `promotions`, xem test HTTP).
        let id = Uuid::now_v7();
        let write = tenant.db().begin_write().await.unwrap();
        write
            .insert(CampaignDraftRow {
                id,
                tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
                org_id: None,
                promotion_id: Uuid::now_v7(),
                locale: "vi".to_owned(),
                channels: json!(["page"]).to_string(),
                instruction: String::new(),
                banner_placement: None,
                newsletter_list_id: None,
                status: "queued".to_owned(),
                tries: 0,
                error_code: None,
                results: None,
                principal: serde_json::to_string(&ada.snapshot()).unwrap(),
                requested_by: ada.user_id(),
                created_at: autoxide_kernel::time::Timestamp::now(),
                finished_at: None,
            })
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        failing.run_campaign_drafts(&tenant, id).await.unwrap();
        let after = rows
            .read()
            .find::<CampaignDraftRow>()
            .filter(CampaignDraftRow::ID.eq(id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (after.status.as_str(), after.error_code.as_deref()),
            ("failed", Some("internal_error"))
        );

        // Yêu cầu dịch, lần chạy cuối (lần trước còn được thử lại: lỗi tạm thời).
        let source = content.create(&tenant, &ada, post("Hello")).await.unwrap();
        let queued = content.request_translation(&tenant, &ada, source.id, "vi").await.unwrap();
        let last = crate::ai::translate::MAX_ATTEMPTS;
        failing.run_translation(&tenant, queued.id, last).await.unwrap();
        let after = rows
            .read()
            .find::<TranslationRequestRow>()
            .filter(TranslationRequestRow::ID.eq(queued.id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (after.status.as_str(), after.error_code.as_deref()),
            ("failed", Some("internal_error"))
        );
        assert_eq!(ai.calls(), 0, "nobody is acted for: the model is never called");
    })
    .await
    .unwrap();
}

/// Lịch đăng khi bộ xác thực lỗi: mỗi lần chạy trả lỗi để job thử lại (lịch còn chờ); job bỏ cuộc (`gave_up`, hết lần
/// thử, quá giờ hay worker chết) thì lịch `failed` `content.schedule_gave_up` — không kẹt `scheduled` chặn mọi lịch
/// mới cùng loại.
#[tokio::test]
async fn bo_xac_thuc_loi_thi_lich_dang_ket_thuc_khi_job_bo_cuoc() {
    TestDatabase::run(async |test| {
        use crate::publishing::schedules::{Action, RUN, RunSchedule, Runner};
        use autoxide_kernel::job::{JobContext, JobHandler};
        let ai = Arc::new(FakeTextModel::disabled());
        let (content, failing, database) = services(test, ai).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let entry = content.create(&tenant, &ada, post("Later")).await.unwrap();
        let at = autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_hours(1);
        let schedule = content
            .create_schedule(&tenant, &ada, entry.id, Action::Publish, at, None)
            .await
            .unwrap();
        let failing = Runner(Arc::new(failing));
        let payload = serde_json::to_value(RunSchedule { schedule_id: schedule.id }).unwrap();
        let status = async || {
            let rows = content
                .list_schedules(&tenant, &ada, entry.id, &Default::default())
                .await
                .unwrap()
                .data;
            (rows[0].status.clone(), rows[0].error_code.clone())
        };
        let job = JobContext::for_tenant(tenant.clone(), RUN, payload, 1);
        assert_eq!(failing.run(&job).await.unwrap_err().code(), "internal_error");
        assert_eq!(status().await, ("scheduled".to_owned(), None));
        failing.gave_up(&job, "internal_error").await;
        assert_eq!(
            status().await,
            ("failed".to_owned(), Some("content.schedule_gave_up".to_owned()))
        );
        assert_eq!(content.get(&tenant, &ada, entry.id).await.unwrap().status, "draft");
    })
    .await
    .unwrap();
}

/// Bộ xác thực tra được lúc đầu, rồi lỗi từ khi mô hình được gọi (database của `auth` ngắt giữa chừng).
struct Flaky {
    inner: Arc<dyn Authenticator>,
    broken: Arc<std::sync::atomic::AtomicBool>,
}

impl Flaky {
    fn up(&self) -> Result<(), Error> {
        if self.broken.load(std::sync::atomic::Ordering::SeqCst) { Err(broken()) } else { Ok(()) }
    }
}

#[autoxide_kernel::async_trait]
impl Authenticator for Flaky {
    async fn authenticate(
        &self,
        token: Option<&str>,
        hint: &TenantHint,
    ) -> Result<Principal, Error> {
        self.up()?;
        self.inner.authenticate(token, hint).await
    }

    async fn principal_of(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<Option<Principal>, Error> {
        self.up()?;
        self.inner.principal_of(tenant, user).await
    }

    async fn acting_principal_of(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<Option<Principal>, Error> {
        self.up()?;
        self.inner.acting_principal_of(tenant, user).await
    }

    async fn credential_active(&self, tenant: &TenantContext, key: Uuid) -> Result<bool, Error> {
        self.up()?;
        self.inner.credential_active(tenant, key).await
    }
}

/// Bố cục hợp lệ mà mô hình giả trả cho lượt trang AI (không khối nào: service của test không có sổ khối).
fn layout() -> Value {
    json!({"layout_json": json!({"type": "layout", "schema": 1, "sections": []}).to_string()})
}

/// Kiểm lại người yêu cầu NGAY TRƯỚC khi ghi: mất quyền hay bộ xác thực lỗi trong lúc mô hình làm thì lượt kết thúc
/// `failed` (không kẹt `queued`) và không ghi bản nháp nào — dù mô hình đã trả bố cục hợp lệ.
#[tokio::test]
async fn luot_trang_ai_kiem_lai_nguoi_yeu_cau_truoc_khi_ghi() {
    TestDatabase::run(async |test| {
        let broken = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let gone: Arc<std::sync::Mutex<Option<String>>> = Default::default();
        let (switch, leaving) = (broken.clone(), gone.clone());
        let ai = Arc::new(FakeTextModel::new(move |_: &Prompt| {
            // Mô hình đang làm: bộ xác thực ngắt, hay người yêu cầu bị xoá khỏi danh bạ.
            if let Some(user) = leaving.lock().unwrap().take() {
                crate::testing::directory().remove(&user);
            } else {
                switch.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(layout())
        }));
        let embedder = || Arc::new(FakeEmbedder::disabled());
        let (content, _, database) = service_with(test, config(&[]), ai.clone(), embedder()).await;
        let (other, _, _) = service_with(test, config(&[]), ai.clone(), embedder()).await;
        let flaky = Flaky { inner: crate::testing::directory().authenticator(), broken };
        let flaky =
            Arc::into_inner(other).unwrap().with_access(Some(Arc::new(flaky)), Default::default());
        let tenant = TenantContext::default_on(database.clone());
        let rows = autoxide_testkit::all_tenants(&database);
        let turn_of = async |id: Uuid| {
            let read = rows.read();
            read.find::<AiTurnRow>().filter(AiTurnRow::ID.eq(id)).one().await.unwrap().unwrap()
        };

        // Bộ xác thực lỗi sau khi mô hình trả lời.
        let ada = editor();
        let made = content.create(&tenant, &ada, page("Sale", None)).await.unwrap();
        let turn = content
            .request_ai_page(&tenant, &ada, made.id, TurnKind::Compose, "Trang sale", None)
            .await
            .unwrap();
        flaky.run_ai_page(&tenant, turn.id).await.unwrap();
        let after = turn_of(turn.id).await;
        assert_eq!(
            (after.status.as_str(), after.error_code.as_deref(), after.revision_id),
            ("failed", Some("internal_error"), None)
        );
        assert_eq!(ai.calls(), 1, "the model answered before the check failed");

        // Người yêu cầu bị xoá khi mô hình đang làm.
        let bob = editor();
        *gone.lock().unwrap() = Some(bob.user_id().to_string());
        let made = content.create(&tenant, &bob, page("Sale 2", None)).await.unwrap();
        let turn = content
            .request_ai_page(&tenant, &bob, made.id, TurnKind::Compose, "Trang sale", None)
            .await
            .unwrap();
        content.run_ai_page(&tenant, turn.id).await.unwrap();
        let after = turn_of(turn.id).await;
        assert_eq!(
            (after.status.as_str(), after.error_code.as_deref(), after.revision_id),
            ("failed", Some("content.ai_requester_gone"), None)
        );
        assert_eq!(ai.calls(), 2);
        let page = content.get(&tenant, &editor(), made.id).await.unwrap();
        assert!(!page.ai_assisted, "nothing written");
    })
    .await
    .unwrap();
}

/// Bộ xác thực mà lần tra thứ `at` xoá tài khoản (event `privacy::USER_DELETED` qua `forget`), rồi vẫn trả người đó:
/// như tài khoản bị xoá ngay SAU lần kiểm lại trước khi ghi của job.
struct DeletesAt {
    inner: Arc<dyn Authenticator>,
    forget: Arc<ContentService>,
    calls: std::sync::atomic::AtomicUsize,
    at: usize,
}

#[autoxide_kernel::async_trait]
impl Authenticator for DeletesAt {
    async fn authenticate(
        &self,
        token: Option<&str>,
        hint: &TenantHint,
    ) -> Result<Principal, Error> {
        self.inner.authenticate(token, hint).await
    }

    async fn principal_of(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<Option<Principal>, Error> {
        self.inner.principal_of(tenant, user).await
    }

    async fn acting_principal_of(
        &self,
        tenant: &TenantContext,
        user: Uuid,
    ) -> Result<Option<Principal>, Error> {
        use autoxide_kernel::event::EventHandler as _;
        let found = self.inner.acting_principal_of(tenant, user).await?;
        if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == self.at {
            let deleted = autoxide_kernel::event::Delivered::new(
                tenant.clone(),
                "auth",
                autoxide_kernel::privacy::USER_DELETED.to_owned(),
                json!({"before": {"id": user}}),
            );
            self.forget.handle(&deleted).await?;
        }
        Ok(found)
    }

    async fn credential_active(&self, tenant: &TenantContext, key: Uuid) -> Result<bool, Error> {
        self.inner.credential_active(tenant, key).await
    }
}

/// Tài khoản bị xoá trong lúc job AI đang ghi (sau lần kiểm lại cuối): kết quả của việc xoá (`failed`,
/// `content.ai_requester_gone`, không còn người yêu cầu) đứng nguyên — job không ghi đè thành `succeeded`, không phát
/// event "bản nháp AI đã sẵn" mang ID người đã xoá.
#[tokio::test]
async fn xoa_tai_khoan_giua_luc_job_ai_ghi_khong_bi_ghi_de() {
    TestDatabase::run(async |test| {
        let ai = Arc::new(FakeTextModel::new(|_: &Prompt| Ok(layout())));
        let embedder = || Arc::new(FakeEmbedder::disabled());
        let (content, _, database) = service_with(test, config(&[]), ai.clone(), embedder()).await;
        let (forget, _, _) = service_with(test, config(&[]), ai.clone(), embedder()).await;
        let (other, _, _) = service_with(test, config(&[]), ai.clone(), embedder()).await;
        // Lần tra thứ hai: lần kiểm lại ngay trước khi ghi (lần đầu là lúc bắt đầu chạy).
        let deletes = DeletesAt {
            inner: crate::testing::directory().authenticator(),
            forget,
            calls: Default::default(),
            at: 2,
        };
        let racing = Arc::into_inner(other)
            .unwrap()
            .with_access(Some(Arc::new(deletes)), Default::default());
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let made = content.create(&tenant, &ada, page("Sale", None)).await.unwrap();
        let turn = content
            .request_ai_page(&tenant, &ada, made.id, TurnKind::Compose, "Trang sale", None)
            .await
            .unwrap();
        racing.run_ai_page(&tenant, turn.id).await.unwrap();

        let rows = autoxide_testkit::all_tenants(&database);
        let read = rows.read();
        let after = read
            .find::<AiTurnRow>()
            .filter(AiTurnRow::ID.eq(turn.id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (after.status.as_str(), after.error_code.as_deref(), after.requested_by),
            ("failed", Some("content.ai_requester_gone"), Uuid::nil())
        );
        assert!(after.principal.is_empty());
        assert!(
            !events(&database).await.contains(&"content.ai_draft_ready".to_owned()),
            "no event carries the deleted person"
        );
        // Không ghi bản nháp sau khi lượt đã kết thúc: không revision nào mang ID người đã xoá, trang không đổi.
        let revisions = read
            .find::<crate::entity::revision::RevisionRow>()
            .filter(crate::entity::revision::RevisionRow::CREATED_BY.eq(Some(ada.user_id())));
        assert_eq!(revisions.count().await.unwrap(), 0);
        let page =
            read.find::<crate::entries::Entry>().filter(crate::entries::Entry::ID.eq(made.id));
        assert!(!page.one().await.unwrap().unwrap().ai_assisted, "the draft was not written");
    })
    .await
    .unwrap();
}
