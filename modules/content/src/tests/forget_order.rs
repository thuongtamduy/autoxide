//! Xoá tài khoản chạy song song với job AI: thứ tự khoá và lượt xoá lần hai (`privacy.rs`).

use std::sync::Arc;
use std::time::Duration as Wait;

use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::ai::{FakeEmbedder, FakeTextModel};

use super::*;
use crate::ai::campaign::ChannelResult;
use crate::ai::pages::TurnKind;
use crate::entity::ai_turn::AiTurnRow;
use crate::entity::banner::BannerRow;
use crate::entity::campaign_draft::CampaignDraftRow;
use crate::service::ContentService;

async fn ai_service(test: &TestDatabase) -> (Arc<ContentService>, Database) {
    let ai = Arc::new(FakeTextModel::new(|_| Ok(json!({}))));
    let embedder = Arc::new(FakeEmbedder::disabled());
    let (content, _, database) =
        crate::testing::service_with(test, config(&[]), ai, embedder).await;
    (content, database)
}

fn deleted(tenant: &TenantContext, user: Uuid) -> Delivered {
    Delivered::new(
        tenant.clone(),
        "auth",
        autoxide_kernel::privacy::USER_DELETED.to_owned(),
        json!({"before": {"id": user}}),
    )
}

/// Bộ nháp chiến dịch đang chờ của `principal`, ghi thẳng (tạo qua REST cần module `promotions`).
async fn queued_draft(
    tenant: &TenantContext,
    principal: &autoxide_kernel::access::Principal,
) -> CampaignDraftRow {
    let row = CampaignDraftRow {
        id: Uuid::now_v7(),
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
        principal: serde_json::to_string(&principal.snapshot()).unwrap(),
        requested_by: principal.user_id(),
        created_at: autoxide_kernel::time::Timestamp::now(),
        finished_at: None,
    };
    let write = tenant.db().begin_write().await.unwrap();
    write.insert(row.clone()).exec().await.unwrap();
    write.commit().await.unwrap();
    row
}

/// Việc xoá tài khoản (`forget`) chạy song song với bước kết thúc bộ nháp chiến dịch (`still_queued`) khi bộ nháp còn
/// chờ: một transaction "chặn" giữ khoá dòng lượt để việc xoá vào trước, `still_queued` vào sau, rồi thả chặn; cả hai
/// phải xong và trạng thái cuối đúng. Kịch bản phân biệt thứ tự khoá ở test kế tiếp.
#[tokio::test]
async fn xoa_tai_khoan_va_ket_thuc_bo_nhap_cung_thu_tu_khoa() {
    TestDatabase::run(async |test| {
        let (content, database) = ai_service(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let made = content.create(&tenant, &ada, page("Sale", None)).await.unwrap();
        let turn = content
            .request_ai_page(&tenant, &ada, made.id, TurnKind::Compose, "Trang sale", None)
            .await
            .unwrap();
        let draft = queued_draft(&tenant, &ada).await;
        let results = vec![ChannelResult {
            channel: "page".to_owned(),
            status: "created".to_owned(),
            kind: Some(crate::resource::ENTRY.to_owned()),
            id: Some(made.id),
            turn_id: Some(turn.id),
            error_code: None,
        }];

        let gate = tenant.db().begin_write().await.unwrap();
        gate.find::<AiTurnRow>().for_update().filter(AiTurnRow::ID.eq(turn.id)).one().await.unwrap();
        let forget = {
            let (content, event) = (content.clone(), deleted(&tenant, ada.user_id()));
            tokio::spawn(async move { content.handle(&event).await })
        };
        tokio::time::sleep(Wait::from_millis(500)).await;
        let finish = {
            let tenant = tenant.clone();
            tokio::spawn(async move {
                let transaction = tenant.db().begin_write().await?;
                let queued = crate::privacy::still_queued(&transaction, &draft, &results).await?;
                transaction.commit().await?;
                Ok::<_, autoxide_kernel::error::Error>(queued)
            })
        };
        tokio::time::sleep(Wait::from_millis(500)).await;
        gate.commit().await.unwrap();
        forget.await.unwrap().unwrap();
        // Cả hai xong, không bên nào bị huỷ vì deadlock (thứ tự giữa hai bên sau khi thả chặn không cố định trên SQLite).
        finish.await.unwrap().unwrap();

        let rows = autoxide_testkit::all_tenants(&database);
        let after: Vec<(String, Uuid)> = rows
            .read()
            .sql("SELECT status, requested_by FROM content_campaign_drafts UNION ALL SELECT status, requested_by FROM content_ai_turns")
            .all()
            .await
            .unwrap();
        assert_eq!(after, [("failed".to_owned(), Uuid::nil()), ("failed".to_owned(), Uuid::nil())]);
    })
    .await
    .unwrap();
}

/// Thứ tự khoá chung (bộ nháp → lượt AI → mục → revision → banner) giữa lượt xoá thứ hai (`forget` chạy lại: lượt xoá
/// lần hai hay event giao lại) và nhánh "đã kết thúc" của `still_queued`. Dòng mà job chiến dịch tạo SAU lần xoá đầu
/// (bằng bản chụp quyền cũ: trang, lượt AI dựng trang, banner) vẫn mang ID người đã xoá, nên cả hai cùng chạm chúng.
/// Một transaction "chặn" giữ khoá dòng banner: `still_queued` vào trước (bộ nháp đã `failed` nên không bị khoá; nó
/// khoá lượt, mục, revision rồi chờ banner), lượt xoá thứ hai vào sau, rồi thả chặn. Cùng thứ tự: lượt xoá chờ
/// `still_queued` xong — không vòng chờ.
/// Thứ tự cũ (`forget` khoá lượt trước bộ nháp, `still_queued` khoá mục trước lượt) thì hai bên chờ nhau và Postgres
/// huỷ một bên (`deadlock detected`). SQLite chỉ có một người ghi: hai bên chạy lần lượt.
#[tokio::test]
async fn xoa_lan_hai_va_ket_thuc_bo_nhap_cung_thu_tu_khoa() {
    TestDatabase::run(async |test| {
        let (content, database) = ai_service(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let draft = queued_draft(&tenant, &ada).await;
        content.handle(&deleted(&tenant, ada.user_id())).await.unwrap();
        // Job chiến dịch đã vào trước lần xoá đầu: tạo nháp bằng bản chụp quyền cũ, sau lần xoá đó.
        let made = content.create(&tenant, &ada, page("Sale", None)).await.unwrap();
        let turn = content
            .request_ai_page(&tenant, &ada, made.id, TurnKind::Compose, "Trang sale", None)
            .await
            .unwrap();
        let banner = late_banner(&tenant, ada.user_id());
        let write = tenant.db().begin_write().await.unwrap();
        write.insert(banner.clone()).exec().await.unwrap();
        write.commit().await.unwrap();
        let results = vec![
            ChannelResult {
                channel: "page".to_owned(),
                status: "created".to_owned(),
                kind: Some(crate::resource::ENTRY.to_owned()),
                id: Some(made.id),
                turn_id: Some(turn.id),
                error_code: None,
            },
            ChannelResult {
                channel: "banner".to_owned(),
                status: "created".to_owned(),
                kind: Some("content.banner".to_owned()),
                id: Some(banner.id),
                turn_id: None,
                error_code: None,
            },
        ];

        let gate = tenant.db().begin_write().await.unwrap();
        gate.find::<BannerRow>()
            .for_update()
            .filter(BannerRow::ID.eq(banner.id))
            .one()
            .await
            .unwrap();
        let finish = {
            let tenant = tenant.clone();
            tokio::spawn(async move {
                let transaction = tenant.db().begin_write().await?;
                let queued = crate::privacy::still_queued(&transaction, &draft, &results).await?;
                transaction.commit().await?;
                Ok::<_, autoxide_kernel::error::Error>(queued)
            })
        };
        tokio::time::sleep(Wait::from_millis(700)).await;
        let again = {
            let (content, event) = (content.clone(), deleted(&tenant, ada.user_id()));
            tokio::spawn(async move { content.handle(&event).await })
        };
        tokio::time::sleep(Wait::from_millis(700)).await;
        gate.commit().await.unwrap();
        // Cả hai xong, không bên nào bị huỷ vì deadlock.
        assert!(!finish.await.unwrap().unwrap(), "the drafts were ended by the first deletion");
        again.await.unwrap().unwrap();

        let db = tenant.db();
        let latest = db.read_latest();
        let turn =
            latest.find::<AiTurnRow>().filter(AiTurnRow::ID.eq(turn.id)).one().await.unwrap();
        let turn = turn.unwrap();
        assert_eq!((turn.status.as_str(), turn.requested_by), ("failed", Uuid::nil()));
        let found = latest.find::<BannerRow>().filter(BannerRow::ID.eq(banner.id));
        assert_eq!(found.one().await.unwrap().unwrap().created_by, None);
        let entry =
            latest.find::<crate::entries::Entry>().filter(crate::entries::Entry::ID.eq(made.id));
        assert_eq!(entry.one().await.unwrap().unwrap().created_by, None);
    })
    .await
    .unwrap();
}

/// Banner nháp mang người tạo `by` (dòng mà job chiến dịch ghi).
fn late_banner(tenant: &TenantContext, by: Uuid) -> BannerRow {
    let at = autoxide_kernel::time::Timestamp::now();
    BannerRow {
        id: Uuid::now_v7(),
        tenant_id: autoxide_kernel::db::TenantKey::new(tenant.id()),
        placement_id: Uuid::now_v7(),
        org_id: Uuid::now_v7(),
        locale: "vi".into(),
        kind: "text".into(),
        title: "Sale".into(),
        subtitle: String::new(),
        cta_label: String::new(),
        tone: None,
        media_id: None,
        mobile_media_id: None,
        alt: String::new(),
        page_kinds: "[]".into(),
        page_targets: "[]".into(),
        link_kind: "none".into(),
        link_url: None,
        link_id: None,
        starts_at: None,
        ends_at: None,
        position: 0,
        status: "draft".into(),
        ai_assisted: true,
        created_by: Some(by),
        created_at: at,
        updated_at: at,
    }
}

/// Lượt xoá lần hai: việc xoá tài khoản xếp một job (một lần mỗi người, chạy sau 30 phút) gỡ lại dòng ghi muộn — ở đây
/// một banner nháp mà job chiến dịch đã chết tạo ra sau lần xoá đầu, mang ID người đã xoá.
#[tokio::test]
async fn xoa_lan_hai_go_dong_ghi_muon() {
    TestDatabase::run(async |test| {
        let (content, database) = ai_service(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        content.handle(&deleted(&tenant, ada.user_id())).await.unwrap();
        content.handle(&deleted(&tenant, ada.user_id())).await.unwrap();
        let rows = autoxide_testkit::all_tenants(&database);
        let jobs: Vec<(String, autoxide_kernel::time::Timestamp)> = rows
            .read()
            .sql("SELECT kind, run_at FROM content_jobs WHERE kind = :kind")
            .bind("kind", crate::privacy::FORGET_AGAIN.to_owned())
            .all()
            .await
            .unwrap();
        assert_eq!(jobs.len(), 1, "one second pass per person: {jobs:?}");
        let later = autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_mins(25);
        assert!(jobs[0].1 > later, "runs about 30 minutes later");

        // Banner nháp ghi muộn (job chiến dịch chết trước khi kết thúc bộ nháp).
        let banner = late_banner(&tenant, ada.user_id());
        let write = tenant.db().begin_write().await.unwrap();
        write.insert(banner.clone()).exec().await.unwrap();
        write.commit().await.unwrap();

        let payload = json!({"user_id": ada.user_id()});
        let job = JobContext::for_tenant(tenant.clone(), crate::privacy::FORGET_AGAIN, payload, 1);
        crate::privacy::ForgetAgainRunner(content.clone()).run(&job).await.unwrap();
        let db = tenant.db();
        let latest = db.read_latest();
        let found = latest.find::<BannerRow>().filter(BannerRow::ID.eq(banner.id));
        assert_eq!(found.one().await.unwrap().unwrap().created_by, None);
    })
    .await
    .unwrap();
}

/// Xoá tài khoản quyết lịch nào huỷ, hồ sơ tác giả nào xoá theo bản vừa commit (`read_latest`), không theo bản sao
/// đọc có thể trễ: lịch và hồ sơ tạo sau khi bản sao đứng yên vẫn được gỡ.
#[tokio::test]
async fn xoa_tai_khoan_doc_ban_moi_nhat() {
    use crate::entity::author::AuthorRow;
    use crate::entity::schedule::ScheduleRow;
    use crate::taxonomy::authors::AuthorInput;
    TestDatabase::run(async |test| {
        let (content, database) = ai_service(test).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let entry = content.create(&tenant, &ada, post("Later")).await.unwrap();
        test.freeze_reads(&database).await.unwrap();
        let at = autoxide_kernel::time::Timestamp::now()
            + autoxide_kernel::time::Duration::from_hours(1);
        let action = crate::publishing::schedules::Action::Publish;
        let schedule =
            content.create_schedule(&tenant, &ada, entry.id, action, at, None).await.unwrap();
        let mut profile = AuthorInput { display_name: Some("Ada".into()), ..Default::default() };
        profile.user_id = Some(Some(ada.user_id()));
        let author = content.create_author(&tenant, &ada, profile).await.unwrap();

        content.handle(&deleted(&tenant, ada.user_id())).await.unwrap();
        let db = tenant.db();
        let latest = db.read_latest();
        let found = latest.find::<ScheduleRow>().filter(ScheduleRow::ID.eq(schedule.id));
        assert_eq!(found.one().await.unwrap().unwrap().status, "canceled");
        let gone = latest.find::<AuthorRow>().filter(AuthorRow::ID.eq(author.id));
        assert!(
            gone.one().await.unwrap().is_none(),
            "the author profile of the deleted person is removed"
        );
    })
    .await
    .unwrap();
}

/// Module đang bật cũng đăng ký `content.forget_again`: worker chạy job (không bỏ vào dead-letter vì không ai nhận).
#[tokio::test]
async fn module_bat_dang_ky_luot_xoa_lan_hai() {
    use crate::entity::banner::BannerRow;
    use autoxide_kernel::job::{EnqueueOptions, JobQueue, JobStatus};
    use autoxide_kernel::unstable::ai::{Embedder, TextModel};
    use autoxide_media::api::Media;
    use std::sync::Arc;
    TestDatabase::run(async |test| {
        let media: Arc<dyn Media> = Arc::new(crate::testing::FakeMedia::new());
        let text: Arc<dyn TextModel> = Arc::new(autoxide_testkit::ai::FakeTextModel::disabled());
        let embedder: Arc<dyn Embedder> = Arc::new(autoxide_testkit::ai::FakeEmbedder::disabled());
        let app = autoxide_testkit::TestApp::builder(test)
            .provide::<dyn Media>(media)
            .provide::<dyn TextModel>(text)
            .provide::<dyn Embedder>(embedder)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        let user = Uuid::now_v7();
        let banner = late_banner(&tenant, user);
        let write = tenant.db().begin_write().await.unwrap();
        write.insert(banner.clone()).exec().await.unwrap();
        let again = crate::privacy::ForgetAgain { user_id: user };
        JobQueue::new("content")
            .enqueue(&write, &tenant, &again, EnqueueOptions::default())
            .await
            .unwrap();
        write.commit().await.unwrap();

        let worker = app.modules().worker(4).unwrap();
        while worker.run_once().await.unwrap() > 0 {}
        let done = worker.list("content", JobStatus::Completed, 50).await.unwrap();
        assert!(done.iter().any(|job| job.kind == crate::privacy::FORGET_AGAIN), "{done:?}");
        let db = tenant.db();
        let latest = db.read_latest();
        let found = latest.find::<BannerRow>().filter(BannerRow::ID.eq(banner.id));
        assert_eq!(found.one().await.unwrap().unwrap().created_by, None);
    })
    .await
    .unwrap();
}
