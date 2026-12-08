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
