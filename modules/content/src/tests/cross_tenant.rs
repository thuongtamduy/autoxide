//! Lịch quét mọi khách (G20): job của cả database chỉ quét được bằng lý do `content` khai trong manifest, rồi làm
//! từng phần ở đúng khách của dòng quét được. Chạy qua chính bộ chạy job, với ngữ cảnh job dựng từ manifest thật.

use std::sync::Arc;

use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::ai::{Embedder, TextModel};
use autoxide_media::api::Media;
use autoxide_testkit::TestApp;
use autoxide_testkit::ai::{FakeEmbedder, FakeTextModel};

use super::*;
use crate::testing::{FakeMedia, manifest, service_in};

/// Mục có `saves` lần lưu nháp ở khách `tenant`.
async fn crowded(
    content: &crate::service::ContentService,
    tenant: &TenantContext,
    saves: usize,
) -> Uuid {
    let ada = editor().in_tenant(tenant.id());
    crate::testing::directory().set(&ada.user_id().to_string(), ada.clone());
    let entry = content.create(tenant, &ada, post("Many versions")).await.unwrap();
    for n in 0..saves {
        let changes = fields(&format!("Version {n}"));
        content.update(tenant, &ada, entry.id, changes, true, None).await.unwrap();
    }
    entry.id
}

fn job(database: &Database, kind: &'static str) -> JobContext {
    JobContext::for_database(database.clone(), kind, Value::Null, 1)
}

/// Lịch dọn revision: một lượt trên database chính bớt revision ở cả khách mặc định và khách `a` (cùng database),
/// mỗi khách trong ngữ cảnh của chính nó. Ngữ cảnh job không mang lý do của manifest thì bị từ chối, không xoá gì;
/// lịch kiểm sức khoẻ website và lập index bù cũng chỉ chạy với lý do đã khai.
#[tokio::test]
async fn lich_quet_moi_khach_chi_chay_voi_ly_do_da_khai() {
    TestDatabase::run(async |test| {
        let media: Arc<dyn Media> = Arc::new(FakeMedia::new().tagging_locale());
        let text: Arc<dyn TextModel> = Arc::new(FakeTextModel::disabled());
        let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::disabled());
        let app = TestApp::builder(test)
            .tenant("a")
            .provide::<dyn Media>(media)
            .provide::<dyn TextModel>(text.clone())
            .provide::<dyn Embedder>(embedder.clone())
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let config = config(&[("AUTOXIDE_CONTENT_MAX_REVISIONS", "10")]);
        let (content, _, _) = service_in(test, config, text, embedder, &app).await;
        let home = app.default_tenant();
        let a = app.tenant("a").await.unwrap();
        let in_home = crowded(&content, &home, 13).await;
        let in_a = crowded(&content, &a, 13).await;
        // Bản đầu + 13 lần lưu.
        assert_eq!(content.revision_count(&home, in_home).await, 14);
        assert_eq!(content.revision_count(&a, in_a).await, 14);

        let prune = crate::entries::revisions::Prune(content.clone());
        let bare = job(app.database(), crate::entries::revisions::PRUNE);
        let refused = prune.run(&bare).await.unwrap_err();
        assert_eq!(refused.code(), "internal_error");
        assert!(format!("{refused:?}").contains("content.prune_revisions"), "{refused:?}");
        assert_eq!(content.revision_count(&home, in_home).await, 14, "nothing swept");

        let declared =
            job(app.database(), crate::entries::revisions::PRUNE).declared_by(&manifest());
        prune.run(&declared).await.unwrap();
        assert_eq!(content.revision_count(&home, in_home).await, 10);
        assert_eq!(content.revision_count(&a, in_a).await, 10);

        // Hai lịch còn lại: không lý do thì bị từ chối, có lý do thì chạy.
        let daily = crate::not_found::DailyHealth(content.clone());
        let kind = crate::not_found::SITE_HEALTH_DAILY;
        assert!(daily.run(&job(app.database(), kind)).await.is_err());
        daily.run(&job(app.database(), kind).declared_by(&manifest())).await.unwrap();
        let catch_up = crate::ai::semantic::CatchUp(content.clone());
        let kind = crate::ai::semantic::CATCH_UP;
        assert!(catch_up.run(&job(app.database(), kind)).await.is_err());
        catch_up.run(&job(app.database(), kind).declared_by(&manifest())).await.unwrap();
    })
    .await
    .unwrap();
}

/// Mọi lý do của module mang tiền tố `content.` và có câu giải thích: kernel nhận cả danh sách (app không khởi
/// động được nếu một lý do sai), và lệnh sinh dữ liệu đo mở khách theo tên ngắn bằng lý do đã khai.
#[tokio::test]
async fn so_khach_tu_manifest_nhan_moi_ly_do_cua_content() {
    TestDatabase::run(async |test| {
        let (_, _, database) = service(test, config(&[])).await;
        let tenants = autoxide_testkit::tenant_directory(&database, &manifest());
        for reason in crate::cross_tenant::all() {
            assert!(reason.key().starts_with("content."), "{}", reason.key());
            assert!(tenants.platform_tenant(&reason).is_ok(), "{}", reason.key());
        }
        let opened =
            tenants.open_tenant_by_slug("default", &crate::cross_tenant::BENCH_SEED).await.unwrap();
        assert!(opened.is_platform());
        // Lý do của module khác: bị từ chối.
        let foreign = autoxide_kernel::tenancy::CrossTenant::new("orders.expire_unpaid", "x");
        assert!(tenants.platform_tenant(&foreign).is_err());
    })
    .await
    .unwrap();
}

/// Lượt dọn revision quyết xoá theo bản vừa commit (`read_latest`), không theo bản sao đọc có thể trễ: revision ghi
/// sau khi bản sao đứng yên vẫn được tính, mục vừa quá hạn mức vẫn được dọn.
#[tokio::test]
async fn don_revision_doc_ban_moi_nhat() {
    use crate::entity::revision::RevisionRow;
    TestDatabase::run(async |test| {
        let (content, _, database) =
            service(test, config(&[("AUTOXIDE_CONTENT_MAX_REVISIONS", "10")])).await;
        let tenant = TenantContext::default_on(database.clone());
        // Bản đầu + 9 lần lưu: đúng hạn mức, chưa có gì để dọn.
        let id = crowded(&content, &tenant, 9).await;
        test.freeze_reads(&database).await.unwrap();
        let db = tenant.db();
        let count = async || {
            let latest = db.read_latest();
            latest.find::<RevisionRow>().filter(RevisionRow::ENTRY_ID.eq(id)).count().await.unwrap()
        };
        let latest = db.read_latest();
        let model = latest.find::<RevisionRow>().filter(RevisionRow::ENTRY_ID.eq(id));
        let model = model.one().await.unwrap().unwrap();
        // Bốn revision mới ghi sau khi bản sao đứng yên.
        let write = db.begin_write().await.unwrap();
        for _ in 0..4 {
            let row = RevisionRow {
                id: Uuid::now_v7(),
                created_at: autoxide_kernel::time::Timestamp::now(),
                ..model.clone()
            };
            write.insert(row).exec().await.unwrap();
        }
        write.commit().await.unwrap();
        assert_eq!(count().await, 14);
        let removed =
            content.prune_revisions(&autoxide_testkit::all_tenants(&database)).await.unwrap();
        assert_eq!((removed, count().await), (4, 10));
    })
    .await
    .unwrap();
}
