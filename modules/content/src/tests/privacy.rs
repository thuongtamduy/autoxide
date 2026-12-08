use std::sync::Arc;

use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::PersonalData;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};

use super::*;
use crate::publishing::schedules::Action;
use crate::taxonomy::authors::AuthorInput;

/// Xoá tài khoản: hồ sơ tác giả gắn với người đó bị xoá (cùng liên kết với bài), lịch họ
/// đặt bị huỷ, `created_by` bỏ trống; bài vẫn giữ. Nhận lại event không đổi kết quả.
/// Xuất dữ liệu: hồ sơ tác giả và các mục họ tạo.
#[tokio::test]
async fn xoa_tai_khoan_va_xuat_du_lieu() {
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let other = editor();
        let mut profile = AuthorInput { display_name: Some("Ada".into()), ..Default::default() };
        profile.user_id = Some(Some(ada.user_id()));
        let author = content.create_author(&tenant, &ada, profile).await.unwrap();
        let kept = content
            .create_author(
                &tenant,
                &other,
                AuthorInput { display_name: Some("Bob".into()), ..Default::default() },
            )
            .await
            .unwrap();
        let entry = content.create(&tenant, &ada, post("Ada's post")).await.unwrap();
        content.set_entry_authors(&tenant, &ada, entry.id, vec![author.id, kept.id]).await.unwrap();
        content
            .create_schedule(
                &tenant,
                &ada,
                entry.id,
                Action::Publish,
                Timestamp::now() + Duration::from_hours(24),
                None,
            )
            .await
            .unwrap();

        let exported = content.export(&tenant, ada.user_id()).await.unwrap();
        assert_eq!(exported["authors"][0]["display_name"], "Ada");
        assert_eq!(exported["entries"][0]["title"], "Ada's post");
        assert_eq!(
            content.export(&tenant, Uuid::now_v7()).await.unwrap(),
            json!({"authors": [], "entries": []})
        );

        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ada.user_id()}}),
        );
        content.handle(&deleted).await.unwrap();
        content.handle(&deleted).await.unwrap();

        let left = crate::taxonomy::authors::author_ids_of(&tenant.db().read(), &[entry.id])
            .await
            .unwrap();
        assert_eq!(left[&entry.id], [kept.id], "profile and its link removed, others kept");
        assert_eq!(
            content.get(&tenant, &other, entry.id).await.unwrap().created_by,
            None,
            "entry kept, unlinked"
        );
        assert_eq!(
            count(&database, "SELECT COUNT(*) FROM content_schedules WHERE status = 'scheduled'")
                .await,
            0
        );
        assert_eq!(
            count(&database, "SELECT COUNT(*) FROM content_revisions WHERE created_by IS NOT NULL")
                .await,
            0
        );
        assert_eq!(
            content.export(&tenant, ada.user_id()).await.unwrap(),
            json!({"authors": [], "entries": []})
        );
    })
    .await
    .unwrap();
}

/// Xoá tài khoản: việc AI người đó xin không còn mang bản chụp quyền hay ID của họ — lượt trang AI đang chờ kết thúc
/// `content.ai_requester_gone`, lượt đã xong giữ kết quả nhưng mất người yêu cầu; khoá sửa họ giữ được nhả. Việc của
/// người khác không đổi.
#[tokio::test]
async fn xoa_tai_khoan_an_danh_viec_ai_va_nha_khoa_sua() {
    use crate::ai::pages::TurnKind;
    use crate::entity::ai_turn::AiTurnRow;
    TestDatabase::run(async |test| {
        let ai = Arc::new(autoxide_testkit::ai::FakeTextModel::new(|_| Ok(json!({}))));
        let embedder = Arc::new(autoxide_testkit::ai::FakeEmbedder::disabled());
        let (content, _, database) =
            crate::testing::service_with(test, config(&[]), ai, embedder).await;
        let tenant = TenantContext::default_on(database.clone());
        let (ada, bob) = (editor(), editor());
        let page_of = async |who: &autoxide_kernel::access::Principal| {
            let made = content.create(&tenant, who, page("Sale", None)).await.unwrap();
            let turn = content
                .request_ai_page(&tenant, who, made.id, TurnKind::Compose, "Trang sale", None)
                .await
                .unwrap();
            (made.id, turn.id)
        };
        let (page, mine) = page_of(&ada).await;
        let (_, theirs) = page_of(&bob).await;
        content.acquire_edit_lock(&tenant, &ada, page).await.unwrap();

        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ada.user_id()}}),
        );
        content.handle(&deleted).await.unwrap();
        content.handle(&deleted).await.unwrap();

        let rows = autoxide_testkit::all_tenants(&database);
        let turn = async |id: Uuid| {
            rows.read()
                .find::<AiTurnRow>()
                .filter(AiTurnRow::ID.eq(id))
                .one()
                .await
                .unwrap()
                .unwrap()
        };
        let gone = turn(mine).await;
        assert_eq!(
            (gone.status.as_str(), gone.error_code.as_deref()),
            ("failed", Some("content.ai_requester_gone"))
        );
        assert_eq!((gone.principal.as_str(), gone.requested_by), ("", Uuid::nil()));
        // Job chạy tới sau đó: lượt không còn chờ, không làm gì.
        content.run_ai_page(&tenant, mine).await.unwrap();
        assert_eq!(turn(mine).await.status, "failed");
        let kept = turn(theirs).await;
        assert_eq!((kept.status.as_str(), kept.requested_by), ("queued", bob.user_id()));
        assert!(!kept.principal.is_empty());
        // Khoá sửa của người đã xoá không còn: người khác lấy được ngay.
        content.acquire_edit_lock(&tenant, &bob, page).await.unwrap();
    })
    .await
    .unwrap();
}

/// Xoá tài khoản bỏ trống người tạo / người sửa gần nhất ở mọi bảng còn lại (banner, giao diện, bản giao diện, vùng
/// website, kiểm website, loại nội dung, khu dùng chung, trang mẫu), `ai_reviewed_by` của lịch, và ẩn danh bộ nháp
/// chiến dịch (bản chụp quyền, người yêu cầu; đang chờ thì kết thúc). Dòng của người khác không đổi.
#[tokio::test]
async fn xoa_tai_khoan_bo_trong_nguoi_tao_o_moi_bang() {
    use crate::entity::banner::BannerRow;
    use crate::entity::campaign_draft::CampaignDraftRow;
    use crate::entity::content_type::ContentTypeRow;
    use crate::entity::page_template::PageTemplateRow;
    use crate::entity::schedule::ScheduleRow;
    use crate::entity::shared_section::SharedSectionRow;
    use crate::entity::site_health::SiteHealthRow;
    use crate::entity::site_region::SiteRegionRow;
    use crate::entity::theme::ThemeRow;
    use crate::entity::theme_variant::ThemeVariantRow;
    use autoxide_kernel::db::TenantKey;
    TestDatabase::run(async |test| {
        let (content, _, database) = service(test, config(&[])).await;
        let tenant = TenantContext::default_on(database.clone());
        let (ada, bob) = (editor(), editor());
        let who = Some(ada.user_id());
        let (key, org, at) = (TenantKey::new(tenant.id()), Uuid::now_v7(), Timestamp::now());
        let id = Uuid::now_v7;
        let write = tenant.db().begin_write().await.unwrap();
        let banner = |by: Option<Uuid>| BannerRow {
            id: id(),
            tenant_id: key,
            placement_id: id(),
            org_id: org,
            locale: "en".into(),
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
            ai_assisted: false,
            created_by: by,
            created_at: at,
            updated_at: at,
        };
        write.insert(banner(who)).exec().await.unwrap();
        write.insert(banner(Some(bob.user_id()))).exec().await.unwrap();
        write
            .insert(ThemeRow {
                id: id(),
                tenant_id: key,
                org_id: org,
                tokens: "{}".into(),
                updated_by: who,
                created_at: at,
                updated_at: at,
            })
            .exec()
            .await
            .unwrap();
        write
            .insert(ThemeVariantRow {
                id: id(),
                tenant_id: key,
                org_id: org,
                name: "Tết".into(),
                overrides: "{}".into(),
                effect: None,
                effect_intensity: None,
                schedule: "{}".into(),
                starts_at: None,
                ends_at: None,
                priority: 0,
                status: "paused".into(),
                preset_key: None,
                created_by: who,
                updated_by: who,
                created_at: at,
                updated_at: at,
            })
            .exec()
            .await
            .unwrap();
        write
            .insert(SiteRegionRow {
                id: id(),
                tenant_id: key,
                org_id: org,
                region: "header".into(),
                locale: "en".into(),
                variant_slot: String::new(),
                layout: None,
                draft_layout: None,
                published_at: None,
                updated_by: who,
                created_at: at,
                updated_at: at,
            })
            .exec()
            .await
            .unwrap();
        write
            .insert(SiteHealthRow {
                id: id(),
                tenant_id: key,
                org_id: org,
                findings: "[]".into(),
                findings_count: 0,
                checked_by: who,
                checked_at: at,
            })
            .exec()
            .await
            .unwrap();
        write
            .insert(ContentTypeRow {
                id: id(),
                tenant_id: key,
                org_id: org,
                key: "team".into(),
                labels: "{}".into(),
                icon: "user".into(),
                routable: false,
                path_prefix: None,
                body: "none".into(),
                has_seo: false,
                listable: false,
                active: true,
                detail_layout: None,
                created_by: who,
                created_at: at,
                updated_at: at,
            })
            .exec()
            .await
            .unwrap();
        write
            .insert(SharedSectionRow {
                id: id(),
                tenant_id: key,
                org_id: org,
                name: "Footer".into(),
                layout: "{}".into(),
                created_by: who,
                created_at: at,
                updated_at: at,
            })
            .exec()
            .await
            .unwrap();
        write
            .insert(PageTemplateRow {
                id: id(),
                tenant_id: key,
                org_id: org,
                industry: "general".into(),
                locale: "en".into(),
                name: "Mine".into(),
                description: String::new(),
                layout: "{}".into(),
                preset_key: None,
                created_by: who,
                created_at: at,
            })
            .exec()
            .await
            .unwrap();
        let draft = id();
        write
            .insert(CampaignDraftRow {
                id: draft,
                tenant_id: key,
                org_id: None,
                promotion_id: id(),
                locale: "vi".into(),
                channels: json!(["page"]).to_string(),
                instruction: String::new(),
                banner_placement: None,
                newsletter_list_id: None,
                status: "queued".into(),
                tries: 0,
                error_code: None,
                results: None,
                principal: serde_json::to_string(&ada.snapshot()).unwrap(),
                requested_by: ada.user_id(),
                created_at: at,
                finished_at: None,
            })
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();
        // Lịch của người khác ghi người bị xoá là người xác nhận đã duyệt nội dung AI.
        let entry = content.create(&tenant, &bob, post("Later")).await.unwrap();
        let later = Timestamp::now() + Duration::from_hours(24);
        content
            .create_schedule(&tenant, &bob, entry.id, Action::Publish, later, None)
            .await
            .unwrap();
        let write = tenant.db().begin_write().await.unwrap();
        write.update::<ScheduleRow>().set(ScheduleRow::AI_REVIEWED_BY, who).exec().await.unwrap();
        write.commit().await.unwrap();

        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ada.user_id()}}),
        );
        content.handle(&deleted).await.unwrap();

        let db = tenant.db();
        let read = db.read_latest();
        let banners: Vec<(Option<Uuid>,)> =
            read.find::<BannerRow>().select((BannerRow::CREATED_BY,)).all().await.unwrap();
        assert_eq!(banners.len(), 2);
        assert!(
            banners.contains(&(None,)) && banners.contains(&(Some(bob.user_id()),)),
            "{banners:?}"
        );
        let theme = read.find::<ThemeRow>().one().await.unwrap().unwrap();
        let variant = read.find::<ThemeVariantRow>().one().await.unwrap().unwrap();
        let region = read.find::<SiteRegionRow>().one().await.unwrap().unwrap();
        let health = read.find::<SiteHealthRow>().one().await.unwrap().unwrap();
        let kind = read.find::<ContentTypeRow>().one().await.unwrap().unwrap();
        let shared = read.find::<SharedSectionRow>().one().await.unwrap().unwrap();
        let template = read.find::<PageTemplateRow>().one().await.unwrap().unwrap();
        let schedule = read.find::<ScheduleRow>().one().await.unwrap().unwrap();
        assert_eq!(
            [
                theme.updated_by,
                variant.created_by,
                variant.updated_by,
                region.updated_by,
                health.checked_by,
                kind.created_by,
                shared.created_by,
                template.created_by,
                schedule.ai_reviewed_by,
            ],
            [None; 9]
        );
        let draft = read.find::<CampaignDraftRow>().filter(CampaignDraftRow::ID.eq(draft));
        let draft = draft.one().await.unwrap().unwrap();
        assert_eq!(
            (
                draft.status.as_str(),
                draft.error_code.as_deref(),
                draft.principal.as_str(),
                draft.requested_by
            ),
            ("failed", Some("content.ai_requester_gone"), "", Uuid::nil())
        );
    })
    .await
    .unwrap();
}
