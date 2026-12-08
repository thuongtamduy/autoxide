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
