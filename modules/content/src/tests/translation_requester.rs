//! Job dịch chạy bằng quyền LÚC CHẠY của người yêu cầu: tài khoản bị khoá / xoá, key đã dùng bị thu hồi hay mất
//! quyền sửa bài gốc → yêu cầu thất bại `content.ai_requester_gone`, mô hình không được gọi, không có bản dịch.
//! Còn quyền thì chạy như cũ.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::ai::Prompt;
use autoxide_testkit::ai::{FakeEmbedder, FakeTextModel};

use super::*;
use crate::entity::translation_request::TranslationRequestRow;
use crate::testing::{directory, service_with};

async fn status_of(database: &Database, id: Uuid) -> (String, Option<String>, Option<Uuid>) {
    let row = autoxide_testkit::all_tenants(database)
        .read()
        .find::<TranslationRequestRow>()
        .filter(TranslationRequestRow::ID.eq(id))
        .one()
        .await
        .unwrap()
        .unwrap();
    (row.status, row.error_code, row.result_entry_id)
}

#[tokio::test]
async fn dich_khong_chay_thay_nguoi_da_mat_quyen_hay_bi_thu_hoi_key() {
    TestDatabase::run(async |test| {
        let ai = Arc::new(FakeTextModel::new(|_: &Prompt| {
            Ok(json!({"segments": [{"id": "f.title", "text": "Xin chào"}]}))
        }));
        let (content, _, database) =
            service_with(test, config(&[]), ai.clone(), Arc::new(FakeEmbedder::disabled())).await;
        let tenant = TenantContext::default_on(database.clone());
        let gone = |status: (String, Option<String>, Option<Uuid>)| {
            assert_eq!(
                status,
                ("failed".to_owned(), Some("content.ai_requester_gone".to_owned()), None)
            );
        };

        // Tài khoản bị khoá / xoá.
        let ada = editor();
        let source = content.create(&tenant, &ada, post("Hello")).await.unwrap();
        let queued = content.request_translation(&tenant, &ada, source.id, "vi").await.unwrap();
        directory().remove(&ada.user_id().to_string());
        content.run_translation(&tenant, queued.id, 1).await.unwrap();
        gone(status_of(&database, queued.id).await);

        // Bị hạ quyền: chỉ còn đọc.
        let bob = editor();
        let source = content.create(&tenant, &bob, post("Hi")).await.unwrap();
        let queued = content.request_translation(&tenant, &bob, source.id, "vi").await.unwrap();
        let demoted = Principal::new(bob.user_id(), ["content.read".to_owned()]);
        directory().set(&bob.user_id().to_string(), demoted);
        content.run_translation(&tenant, queued.id, 1).await.unwrap();
        gone(status_of(&database, queued.id).await);

        // Chỉ còn `content.write_own` mà bài gốc của người khác: không còn được sửa nó.
        let cy = editor();
        let source = content.create(&tenant, &editor(), post("Hey")).await.unwrap();
        let queued = content.request_translation(&tenant, &cy, source.id, "vi").await.unwrap();
        let own_only = Principal::new(
            cy.user_id(),
            ["content.read".to_owned(), "content.write_own".to_owned()],
        );
        directory().set(&cy.user_id().to_string(), own_only);
        content.run_translation(&tenant, queued.id, 1).await.unwrap();
        gone(status_of(&database, queued.id).await);

        // API key đã dùng bị thu hồi (người dùng vẫn còn).
        let key = Uuid::now_v7();
        let dan = editor();
        let source = content.create(&tenant, &dan, post("Yo")).await.unwrap();
        let by_key = dan.clone().via_api_key(key);
        let queued = content.request_translation(&tenant, &by_key, source.id, "vi").await.unwrap();
        directory().revoke(key);
        content.run_translation(&tenant, queued.id, 1).await.unwrap();
        gone(status_of(&database, queued.id).await);
        assert_eq!(ai.calls(), 0, "the model is never called for someone gone");

        // Còn quyền (cả qua key chưa thu hồi): chạy như cũ.
        let eve = editor();
        let source = content.create(&tenant, &eve, post("Ok")).await.unwrap();
        let by_key = eve.clone().via_api_key(Uuid::now_v7());
        let queued = content.request_translation(&tenant, &by_key, source.id, "vi").await.unwrap();
        content.run_translation(&tenant, queued.id, 1).await.unwrap();
        let (status, code, result) = status_of(&database, queued.id).await;
        assert_eq!((status.as_str(), code), ("succeeded", None));
        assert!(result.is_some());
        assert_eq!(ai.calls(), 1);
    })
    .await
    .unwrap();
}

/// Quyền chạy thay: quyền hiện tại giao bản chụp (được nới sau đó không tới job), vẫn là người gọi "job" (không phải
/// phiên đăng nhập), và giữ dấu lần chạy luật tự động đã xin việc (chốt chống lặp của `automations` đọc nó).
#[tokio::test]
async fn quyen_chay_thay_giao_ban_chup_va_giu_dau_luat_tu_dong() {
    TestDatabase::run(async |test| {
        let ai = Arc::new(FakeTextModel::disabled());
        let (content, _, database) =
            service_with(test, config(&[]), ai, Arc::new(FakeEmbedder::disabled())).await;
        let tenant = TenantContext::default_on(database.clone());
        let writer = user(&["read", "write"]);
        let snapshot = serde_json::to_string(&writer.snapshot()).unwrap();
        // Được nới thêm `content.publish` sau khi yêu cầu: job không có.
        directory().set(
            &writer.user_id().to_string(),
            user_with(writer.user_id(), &["read", "write", "publish"]),
        );
        let acting = content.acting_principal(&tenant, &snapshot).await.unwrap().unwrap();
        assert!(crate::permissions::holds(&acting, &crate::permissions::CONTENT_WRITE));
        assert!(!crate::permissions::holds(&acting, &crate::permissions::CONTENT_PUBLISH));
        assert!(!acting.is_session(), "a job is never a sign-in session");

        let run = Uuid::now_v7();
        let rule = writer.clone().with_access(autoxide_kernel::access::AccessPath::Automation(run));
        let snapshot = serde_json::to_string(&rule.snapshot()).unwrap();
        let acting = content.acting_principal(&tenant, &snapshot).await.unwrap().unwrap();
        assert_eq!(acting.access(), autoxide_kernel::access::AccessPath::Automation(run));
        assert!(!acting.is_session());

        // Không có bộ xác thực (app thiếu `auth`): không chạy thay ai.
        let (bare, _, _) = crate::testing::service(test, config(&[])).await;
        let bare = Arc::into_inner(bare).unwrap().with_access(None, Default::default());
        assert!(bare.acting_principal(&tenant, &snapshot).await.unwrap().is_none());
    })
    .await
    .unwrap();
}

fn user_with(id: Uuid, permissions: &[&str]) -> Principal {
    Principal::new(id, permissions.iter().map(|name| format!("content.{name}")))
}

/// Bị khoá trong lúc mô hình đang dịch: kiểm lại ngay trước khi ghi, không có bản dịch.
#[tokio::test]
async fn bi_khoa_trong_luc_dich_thi_khong_ghi() {
    TestDatabase::run(async |test| {
        let ada = editor();
        let token = ada.user_id().to_string();
        let ai = Arc::new(FakeTextModel::new(move |_: &Prompt| {
            directory().remove(&token);
            Ok(json!({"segments": [{"id": "f.title", "text": "Xin chào"}]}))
        }));
        let (content, _, database) =
            service_with(test, config(&[]), ai.clone(), Arc::new(FakeEmbedder::disabled())).await;
        let tenant = TenantContext::default_on(database.clone());
        let source = content.create(&tenant, &ada, post("Hello")).await.unwrap();
        let queued = content.request_translation(&tenant, &ada, source.id, "vi").await.unwrap();
        content.run_translation(&tenant, queued.id, 1).await.unwrap();
        assert_eq!(ai.calls(), 1);
        assert_eq!(
            status_of(&database, queued.id).await,
            ("failed".to_owned(), Some("content.ai_requester_gone".to_owned()), None)
        );
    })
    .await
    .unwrap();
}

/// Bản chụp quyền lúc yêu cầu đi theo job dịch: yêu cầu qua key có rào nút A, bản dịch có sẵn bị dời sang nút B sau
/// đó → lúc chạy rào nút vẫn áp (không chạy bằng "mọi quyền"), yêu cầu thất bại `content.ai_requester_gone`, mô hình
/// không được gọi, bản dịch không đổi. Cùng yêu cầu mà bản dịch còn ở A thì chạy được.
#[tokio::test]
async fn dich_giu_rao_nut_cua_key_luc_chay() {
    TestDatabase::run(async |test| {
        let ai = Arc::new(FakeTextModel::new(|_: &Prompt| {
            Ok(json!({"segments": [{"id": "f.title", "text": "Xin chào"}]}))
        }));
        let (content, _, database) =
            service_with(test, config(&[]), ai.clone(), Arc::new(FakeEmbedder::disabled())).await;
        let tenant = TenantContext::default_on(database.clone());
        let org = || autoxide_kernel::tenancy::OrgId::from_uuid(Uuid::now_v7());
        let (shop_a, shop_b) = (org(), org());
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        let tree = autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
        let root = autoxide_kernel::tenancy::OrgTree::insert_root(&write, tree).await.unwrap();
        autoxide_kernel::tenancy::OrgTree::insert(&write, tree, shop_a, root, 8).await.unwrap();
        autoxide_kernel::tenancy::OrgTree::insert(&write, tree, shop_b, root, 8).await.unwrap();
        write.commit().await.unwrap();

        let ada = editor();
        let by_key = ada.clone().via_api_key(Uuid::now_v7()).with_fence(shop_a);
        let translated_pair = async |title: &str| {
            let mut new = post(title);
            new.org_id = Some(shop_a.as_uuid());
            let source = content.create(&tenant, &ada, new).await.unwrap();
            let target = content
                .create_translation(&tenant, &ada, source.id, "vi", fields(title))
                .await
                .unwrap();
            (source, target)
        };

        let (source, target) = translated_pair("Moved").await;
        let queued = content.request_translation(&tenant, &by_key, source.id, "vi").await.unwrap();
        let write = autoxide_testkit::all_tenants(&database).begin_write().await.unwrap();
        write
            .sql("UPDATE content_entries SET org_id = :org WHERE id = :id")
            .bind("org", shop_b.as_uuid())
            .bind("id", target.id)
            .execute()
            .await
            .unwrap();
        write.commit().await.unwrap();
        content.run_translation(&tenant, queued.id, 1).await.unwrap();
        assert_eq!(
            status_of(&database, queued.id).await,
            ("failed".to_owned(), Some("content.ai_requester_gone".to_owned()), None)
        );
        assert_eq!(ai.calls(), 0);
        let after = content.get(&tenant, &ada, target.id).await.unwrap();
        assert_eq!(after.updated_at, target.updated_at, "bản dịch không đổi");

        let (source, _) = translated_pair("Stays").await;
        let queued = content.request_translation(&tenant, &by_key, source.id, "vi").await.unwrap();
        content.run_translation(&tenant, queued.id, 1).await.unwrap();
        let (status, code, _) = status_of(&database, queued.id).await;
        assert_eq!((status.as_str(), code), ("succeeded", None));
    })
    .await
    .unwrap();
}
