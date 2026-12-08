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

/// Việc xoá tài khoản (`forget`) chạy song song với bước kết thúc bộ nháp chiến dịch (`still_queued`) trên cùng bộ nháp
/// và lượt AI của nó: một transaction "chặn" giữ khoá dòng lượt để việc xoá vào trước, `still_queued` vào sau, rồi thả
/// chặn; cả hai phải xong (không bị huỷ vì deadlock) và trạng thái cuối đúng. Hai bên khoá theo cùng thứ tự (bộ nháp →
/// lượt → mục). Đây là test chạy thử, KHÔNG phân biệt được thứ tự cũ: `still_queued` chỉ chạm lượt khi bộ nháp đã hết
/// chờ, tức sau khi việc xoá đã commit (nó đổi bộ nháp trong cùng transaction); lúc đó các dòng đã mang UUID rỗng, nên
/// một lần xoá khác (event giao lại) không khớp dòng nào và không giữ khoá nào — không có vòng chờ để bắt, với cả thứ
/// tự cũ (đã thử trên Postgres). SQLite chỉ có một người ghi: hai bên chạy lần lượt.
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
        let at = autoxide_kernel::time::Timestamp::now();
        let banner = BannerRow {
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
            created_by: Some(ada.user_id()),
            created_at: at,
            updated_at: at,
        };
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
