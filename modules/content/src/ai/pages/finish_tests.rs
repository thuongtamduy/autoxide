//! `finish_turn` không ghi đè lượt đã kết thúc: tài khoản người yêu cầu bị xoá SAU khi bản nháp đã ghi và TRƯỚC khi job
//! kết thúc lượt — lượt giữ `failed` / `content.ai_requester_gone`, không có event "bản nháp AI đã sẵn".

use std::sync::Arc;

use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::ai::{FakeEmbedder, FakeTextModel};
use serde_json::json;

use super::*;
use crate::testing::{config, editor, service_with};

#[tokio::test]
async fn xoa_tai_khoan_giua_ghi_va_ket_thuc_luot_khong_bi_ghi_de() {
    TestDatabase::run(async |test| {
        let ai = Arc::new(FakeTextModel::new(|_| Ok(json!({}))));
        let embedder = Arc::new(FakeEmbedder::disabled());
        let (content, _, database) = service_with(test, config(&[]), ai, embedder).await;
        let tenant = TenantContext::default_on(database.clone());
        let ada = editor();
        let made = content.create(&tenant, &ada, crate::tests::page("Sale", None)).await.unwrap();
        let turn = content
            .request_ai_page(&tenant, &ada, made.id, TurnKind::Compose, "Trang sale", None)
            .await
            .unwrap();
        let layout = json!({"type": "layout", "schema": 1, "sections": []});
        let written = content.write_ai_draft(&tenant, &ada, &turn, layout).await.unwrap();

        let deleted = Delivered::new(
            tenant.clone(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": ada.user_id()}}),
        );
        content.handle(&deleted).await.unwrap();
        content.finish_turn(&tenant, &ada, &turn, 1, Ok(written)).await.unwrap();

        let db = tenant.db();
        let latest = db.read_latest();
        let after = latest
            .find::<AiTurnRow>()
            .filter(AiTurnRow::ID.eq(turn.id))
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (after.status.as_str(), after.error_code.as_deref(), after.revision_id),
            ("failed", Some("content.ai_requester_gone"), None)
        );
        let events = crate::tests::events(&database).await;
        assert!(!events.contains(&"content.ai_draft_ready".to_owned()), "{events:?}");
        // Bản nháp đã ghi trước khi xoá: việc xoá bỏ trống người tạo của nó.
        let mine = latest
            .find::<RevisionRow>()
            .filter(RevisionRow::CREATED_BY.eq(Some(ada.user_id())))
            .count()
            .await
            .unwrap();
        assert_eq!(mine, 0);
    })
    .await
    .unwrap();
}
