//! Test của `anchor.rs`: checkpoint ngoài database bắt được kiểu sửa mà chuỗi có khoá không tự bắt được.

use std::sync::Arc;

use autoxide_kernel::database::Database;
use autoxide_kernel::db::TenantKey;
use autoxide_kernel::event::EventHandler;
use autoxide_kernel::unstable::doctor::{Probe, Status};
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, DatabaseRegistry};
use autoxide_testkit::{TestDatabase, all_tenants};
use serde_json::json;

use super::*;
use crate::chain::tests::{database, probe_with, recorder, tenant_keys};
use crate::entity::ChainHead;
use autoxide_kernel::unstable::db::SqlQueries as _;

/// Thư mục tạm cho checkpoint, xoá khi hết test.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch() -> (Scratch, Arc<DirectoryAnchor>) {
    let dir = std::env::temp_dir().join(format!("autoxide-anchors-{}", uuid::Uuid::now_v7()));
    (Scratch(dir.clone()), Arc::new(DirectoryAnchor { dir }))
}

async fn record(database: &Database, count: usize) {
    let recorder = recorder(database);
    let registry = DatabaseRegistry::single(database.clone());
    for index in 0..count {
        let event = autoxide_kernel::event::Delivered::new(
            registry.default_tenant(),
            "auth",
            "auth.user_updated".to_owned(),
            json!({"after": {"name": format!("n{index}")}}),
        );
        recorder.handle(&event).await.unwrap();
    }
}

async fn head(database: &Database) -> ChainHead {
    all_tenants(database)
        .read()
        .find::<ChainHead>()
        .filter(ChainHead::TENANT_ID.eq(TenantKey::new(DEFAULT_TENANT)))
        .one()
        .await
        .unwrap()
        .unwrap()
}

async fn take_checkpoint(database: &Database, anchor: &DirectoryAnchor) -> Result<bool, Error> {
    checkpoint(anchor, &tenant_keys(database), &all_tenants(database).read()).await
}

async fn sql(database: &Database, statement: &str) {
    let tx = all_tenants(database).begin_write().await.unwrap();
    tx.sql(statement).execute().await.unwrap();
    tx.commit().await.unwrap();
}

/// Đặt lại một đầu chuỗi đã ký CŨ rồi xoá các dòng sau nó: chuỗi có khoá vẫn "nguyên vẹn", checkpoint thì không khớp.
#[tokio::test]
async fn checkpoint_bat_duoc_dat_lai_dau_chuoi_cu_va_xoa_duoi() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let (_scratch, anchor) = scratch();
        let doctor = probe_with(&database, Some(anchor.clone()));
        record(&database, 3).await;
        let old = head(&database).await;
        assert!(take_checkpoint(&database, &anchor).await.unwrap());
        assert!(
            !take_checkpoint(&database, &anchor).await.unwrap(),
            "không có dòng mới: không ký lại"
        );
        record(&database, 2).await;
        assert!(take_checkpoint(&database, &anchor).await.unwrap());
        let saved = anchor.checkpoints(DEFAULT_TENANT).await.unwrap();
        assert_eq!(saved.iter().map(|checkpoint| checkpoint.sequence).collect::<Vec<_>>(), [3, 5]);
        assert_eq!(doctor.probe().await.status, Status::Ok);

        // Kẻ ghi được database: xoá dòng 4, 5 và đặt lại đầu chuỗi đã ký lúc dòng 3.
        sql(&database, "DELETE FROM audit_entry WHERE sequence > 3").await;
        sql(
            &database,
            &format!(
                "UPDATE audit_chain SET sequence = 3, hash = '{}', mac = '{}'",
                old.hash,
                old.mac.clone().unwrap()
            ),
        )
        .await;
        let finding = doctor.probe().await;
        assert_eq!(finding.status, Status::Failed, "{finding:?}");
        assert!(finding.message.contains("checkpoint #5"), "{}", finding.message);
        // Ghi tiếp hợp lệ lên chuỗi đã bị cắt: job không ký checkpoint mới ("rửa") mà báo lỗi; doctor vẫn đỏ.
        record(&database, 3).await;
        let refused = take_checkpoint(&database, &anchor).await.unwrap_err();
        assert!(refused.to_string().contains("checkpoint #5"), "{refused}");
        assert_eq!(anchor.checkpoints(DEFAULT_TENANT).await.unwrap().len(), 2);
        assert_eq!(doctor.probe().await.status, Status::Failed);
        let task = crate::chain::VerifyAnchors { probe: doctor };
        let error = autoxide_kernel::unstable::task::TaskRun::run(&task, &Default::default())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("checkpoint"), "{error}");
    })
    .await
    .unwrap();
}

/// Checkpoint bị sửa trong nơi lưu, hay ký bằng khoá khác: bị báo.
#[tokio::test]
async fn checkpoint_sua_hay_khoa_la_bi_bao() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let (_scratch, anchor) = scratch();
        let doctor = probe_with(&database, Some(anchor.clone()));
        record(&database, 2).await;
        assert!(take_checkpoint(&database, &anchor).await.unwrap());
        let task =
            crate::chain::VerifyAnchors { probe: probe_with(&database, Some(anchor.clone())) };
        let done = autoxide_kernel::unstable::task::TaskRun::run(&task, &Default::default())
            .await
            .unwrap();
        assert!(done.contains("1 checkpoint(s)"), "{done}");

        let file =
            anchor.dir.join(DEFAULT_TENANT.as_uuid().to_string()).join(format!("{:020}.json", 2));
        let text = std::fs::read_to_string(&file).unwrap();
        let mut forged: Checkpoint = serde_json::from_str(&text).unwrap();
        forged.chain_hash = "0".repeat(64);
        std::fs::write(&file, serde_json::to_vec(&forged).unwrap()).unwrap();
        let finding = doctor.probe().await;
        assert_eq!(finding.status, Status::Failed);
        assert!(finding.message.contains("does not verify"), "{}", finding.message);
        // Nơi lưu không nhận checkpoint khác cho cùng số thứ tự.
        // Là dấu hiệu bị sửa (409 `audit.chain_broken`), không phải nơi lưu hỏng (503).
        let original: Checkpoint = serde_json::from_str(&text).unwrap();
        let refused = anchor.publish(&original).await.unwrap_err();
        assert_eq!(refused.code(), "audit.chain_broken");
        // File checkpoint mới nhất hỏng JSON: cũng `audit.chain_broken`, kể cả khi ký checkpoint mới.
        std::fs::write(&file, b"{not json").unwrap();
        let broken = take_checkpoint(&database, &anchor).await.unwrap_err();
        assert_eq!(broken.code(), "audit.chain_broken");
        // Không file tạm nào sót lại.
        let leftovers = std::fs::read_dir(file.parent().unwrap())
            .unwrap()
            .filter(|entry| entry.as_ref().unwrap().file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0);
    })
    .await
    .unwrap();
}

/// Xoá trọn chuỗi của một khách còn checkpoint ở nơi lưu: task báo.
#[tokio::test]
async fn khach_con_checkpoint_ma_mat_chuoi_bi_bao() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let (_scratch, anchor) = scratch();
        record(&database, 2).await;
        assert!(take_checkpoint(&database, &anchor).await.unwrap());
        sql(&database, "DELETE FROM audit_entry").await;
        sql(&database, "DELETE FROM audit_chain").await;
        let task = crate::chain::VerifyAnchors { probe: probe_with(&database, Some(anchor)) };
        let error = autoxide_kernel::unstable::task::TaskRun::run(&task, &Default::default())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("no audit chain"), "{error}");
    })
    .await
    .unwrap();
}

/// Khách còn checkpoint mà không còn chuỗi: chỉ không báo khi khách đã xoá hẳn, hay đã bị bản 0.9 gộp vào khách khác. Khách bỏ dở (`abandoned`) vì
/// lý do khác thì vẫn báo.
#[tokio::test]
async fn khach_nao_mat_chuoi_thi_khong_bao() {
    use autoxide_kernel::unstable::security::DataKeys;
    TestDatabase::run(async |test| {
        let app = autoxide_testkit::TestApp::builder(test)
            .tenant("b")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let b = app.tenant("b").await.unwrap().id();
        let keys = (*app.api::<DataKeys>().unwrap()).clone();
        let (_scratch, anchor) = scratch();
        let key = keys
            .in_sweep(&all_tenants(app.database()), b)
            .active(SIGN_PURPOSE, KeyKind::Sign).await.unwrap();
        anchor.publish(&Checkpoint::sign(b, 1, "hash", Timestamp::now(), &key).unwrap()).await.unwrap();
        // Khách mới đã có dòng đầu tiên của chuỗi: bỏ đi, chỉ còn checkpoint.
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        for table in ["audit_entry", "audit_chain"] {
            let delete = tx.sql(&format!("DELETE FROM {table} WHERE tenant_id = :id"));
            delete.bind("id", b.as_uuid()).execute().await.unwrap();
        }
        tx.commit().await.unwrap();
        let now = Timestamp::now();
        for (status, shared, reported) in [
            ("active", None, true),
            ("abandoned", None, true),
            ("abandoned", Some(now), false),
            ("deleted", None, false),
        ] {
            let tx = all_tenants(app.database()).begin_write().await.unwrap();
            tx.sql("UPDATE kernel_tenants SET status = :status, data_shared_until = :shared WHERE id = :id")
                .bind("status", status.to_owned())
                .bind("shared", shared)
                .bind("id", b.as_uuid())
                .execute()
                .await
                .unwrap();
            tx.commit().await.unwrap();
            app.registry().invalidate(b);
            let probe = crate::chain::tests::probe_through(
                app.tenant_directory(&crate::chain::tests::manifest()),
                keys.clone(),
                Some(anchor.clone()),
            );
            let task = crate::chain::VerifyAnchors { probe };
            let done = autoxide_kernel::unstable::task::TaskRun::run(&task, &Default::default()).await;
            let said = done.as_ref().err().map(ToString::to_string).unwrap_or_default();
            assert_eq!(said.contains("no audit chain"), reported, "{status} {shared:?}: {done:?}");
        }
    })
    .await
    .unwrap();
}

/// Không có nơi lưu: job không làm gì, doctor không đòi checkpoint, task nói rõ.
#[tokio::test]
async fn khong_co_noi_luu_thi_tat() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 1).await;
        let doctor = probe_with(&database, None);
        assert_eq!(doctor.probe().await.status, Status::Ok);
        let task = crate::chain::VerifyAnchors { probe: doctor };
        let done = autoxide_kernel::unstable::task::TaskRun::run(&task, &Default::default())
            .await
            .unwrap();
        assert!(done.contains("No checkpoint store"), "{done}");
    })
    .await
    .unwrap();
}

/// Job ký bị chặn (lịch nằm trong chính database): dòng đầu tiên chưa có checkpoint đã quá tuổi thì doctor đỏ — cả khi
/// khách chưa từng có checkpoint; dòng còn mới thì không báo (job chạy mỗi 15 phút).
#[tokio::test]
async fn dong_chua_neo_qua_lau_thi_doctor_bao() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let (_scratch, anchor) = scratch();
        let fresh = probe_with(&database, Some(anchor.clone()));
        let mut strict = probe_with(&database, Some(anchor.clone()));
        strict.late = autoxide_kernel::time::Duration::from_secs(0);
        record(&database, 2).await;
        assert_eq!(fresh.probe().await.status, Status::Ok, "dòng còn mới");
        let finding = strict.probe().await;
        assert_eq!(finding.status, Status::Failed, "chưa từng có checkpoint: {finding:?}");
        assert!(finding.message.contains("entry #1"), "{}", finding.message);
        assert!(take_checkpoint(&database, &anchor).await.unwrap());
        assert_eq!(strict.probe().await.status, Status::Ok, "đã neo hết");
        record(&database, 1).await;
        let finding = strict.probe().await;
        assert_eq!(finding.status, Status::Failed, "{finding:?}");
        assert!(finding.message.contains("entry #3"), "{}", finding.message);
        assert!(take_checkpoint(&database, &anchor).await.unwrap());
        assert_eq!(strict.probe().await.status, Status::Ok);
    })
    .await
    .unwrap();
}

/// Nơi lưu mà checkpoint mới được gửi trong lúc bước kiểm đang mở snapshot: `latest` (đọc trước snapshot) chưa thấy
/// nó, `checkpoints` (đọc sau) thấy.
struct PublishedMidway {
    inner: Arc<DirectoryAnchor>,
    newer: Checkpoint,
}

#[autoxide_kernel::async_trait]
impl AuditAnchor for PublishedMidway {
    fn name(&self) -> &'static str {
        "midway"
    }

    async fn publish(&self, checkpoint: &Checkpoint) -> Result<(), Error> {
        self.inner.publish(checkpoint).await
    }

    async fn tenants(&self) -> Result<Vec<TenantId>, Error> {
        self.inner.tenants().await
    }

    async fn latest(&self, tenant: TenantId) -> Result<Option<Checkpoint>, Error> {
        self.inner.latest(tenant).await
    }

    async fn checkpoints(&self, tenant: TenantId) -> Result<Vec<Checkpoint>, Error> {
        let mut all = self.inner.checkpoints(tenant).await?;
        all.push(self.newer.clone());
        Ok(all)
    }
}

/// Checkpoint gửi sau khi bước kiểm đã mở snapshot (cho dòng snapshot chưa thấy) không bị so: trước bản vá, task
/// `audit.verify_anchors` báo nhầm "chuỗi bị cắt".
#[tokio::test]
async fn checkpoint_gui_trong_luc_kiem_khong_bao_nham() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let (_scratch, directory) = scratch();
        record(&database, 2).await;
        assert!(take_checkpoint(&database, &directory).await.unwrap());
        // Như job vừa ký dòng #3 (đã commit sau khi snapshot mở): snapshot không thấy dòng đó.
        let key = tenant_keys(&database).active(SIGN_PURPOSE, KeyKind::Sign).await.unwrap();
        let newer =
            Checkpoint::sign(DEFAULT_TENANT, 3, "not-yet-visible", Timestamp::now(), &key).unwrap();
        let racing: Arc<dyn AuditAnchor> =
            Arc::new(PublishedMidway { inner: directory.clone(), newer });
        let mut doctor = probe_with(&database, None);
        doctor.anchors.store = Some(racing);
        let task = crate::chain::VerifyAnchors { probe: doctor };
        let done = autoxide_kernel::unstable::task::TaskRun::run(&task, &Default::default())
            .await
            .unwrap();
        assert!(done.contains("1 checkpoint(s)"), "{done}");
    })
    .await
    .unwrap();
}

/// Job ký checkpoint chạy qua cửa có lý do (`audit.anchor_checkpoints`, khai trong manifest thật) và đọc khách có chuỗi
/// cùng đầu chuỗi từ bản đã commit mới nhất: bản sao đọc trễ (đóng băng trước khi ghi) không làm dòng mới chờ lượt sau.
#[tokio::test]
async fn job_ky_checkpoint_doc_ban_moi_nhat() {
    use autoxide_kernel::job::{JobContext, JobHandler as _};
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let (_scratch, anchor) = scratch();
        test.freeze_reads(&database).await.unwrap();
        record(&database, 2).await;
        let manifest = crate::chain::tests::manifest();
        let job = AnchorJob {
            anchors: Anchors { store: Some(anchor.clone()) },
            keys: crate::chain::tests::keys(&database),
            tenants: autoxide_testkit::tenant_directory(&database, &manifest),
        };
        let context =
            JobContext::for_database(database.clone(), ANCHOR_JOB, serde_json::Value::Null, 1)
                .declared_by(&manifest);
        job.run(&context).await.unwrap();
        let saved = anchor.checkpoints(DEFAULT_TENANT).await.unwrap();
        assert_eq!(saved.iter().map(|checkpoint| checkpoint.sequence).collect::<Vec<_>>(), [2]);
    })
    .await
    .unwrap();
}

/// Hai khách (khách nền tảng và khách `b`): job ký checkpoint mở đúng khách của từng chuỗi và ký bằng khoá của chính
/// khách đó — checkpoint của `b` nêu `b`, đúng đầu chuỗi của `b`, ký bằng khoá ký của `b` (không phải của khách nền tảng).
#[tokio::test]
async fn job_ky_checkpoint_dung_khach_dung_khoa() {
    use autoxide_kernel::job::{JobContext, JobHandler as _};
    use autoxide_kernel::unstable::security::DataKeys;
    TestDatabase::run(async |test| {
        let app = autoxide_testkit::TestApp::builder(test)
            .tenant("b")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (platform, b) = (app.default_tenant(), app.tenant("b").await.unwrap());
        let keys = (*app.api::<DataKeys>().unwrap()).clone();
        let recorder = crate::recorder::Recorder::new(keys.clone());
        for (tenant, count) in [(&platform, 1), (&b, 3)] {
            for index in 0..count {
                let event = autoxide_kernel::event::Delivered::new(
                    tenant.clone(),
                    "auth",
                    "auth.user_updated".to_owned(),
                    json!({"after": {"name": format!("n{index}")}}),
                );
                recorder.handle(&event).await.unwrap();
            }
        }
        let (_scratch, anchor) = scratch();
        let manifest = crate::chain::tests::manifest();
        let job = AnchorJob {
            anchors: Anchors { store: Some(anchor.clone()) },
            keys: keys.clone(),
            tenants: app.tenant_directory(&manifest),
        };
        let context = JobContext::for_database(
            app.database().clone(),
            ANCHOR_JOB,
            serde_json::Value::Null,
            1,
        )
        .declared_by(&manifest);
        job.run(&context).await.unwrap();

        let saved = anchor.checkpoints(b.id()).await.unwrap();
        assert_eq!(saved.iter().map(|checkpoint| checkpoint.sequence).collect::<Vec<_>>(), [3]);
        assert_eq!(saved[0].tenant, b.id());
        let own = keys.for_tenant(&b).all(SIGN_PURPOSE, KeyKind::Sign).await.unwrap();
        assert!(own.iter().any(|key| saved[0].is_signed_by(key)));
        let platform_keys =
            keys.for_tenant(&platform).all(SIGN_PURPOSE, KeyKind::Sign).await.unwrap();
        assert!(!platform_keys.iter().any(|key| saved[0].is_signed_by(key)));
        let mine = anchor.checkpoints(platform.id()).await.unwrap();
        assert_eq!(mine.iter().map(|checkpoint| checkpoint.sequence).collect::<Vec<_>>(), [1]);
    })
    .await
    .unwrap();
}

/// Bước kiểm chuỗi đi qua mọi placement: khách `b` có database riêng — chuỗi của cả hai database được kiểm (đếm đủ
/// dòng), và dòng bị sửa trong database của `b` bị báo, kèm tên placement.
#[tokio::test]
async fn kiem_chuoi_qua_moi_placement() {
    use autoxide_kernel::unstable::security::DataKeys;
    TestDatabase::run(async |test| {
        let app = autoxide_testkit::TestApp::builder(test)
            .tenant_dedicated("b")
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let (platform, b) = (app.default_tenant(), app.tenant("b").await.unwrap());
        assert_ne!(platform.placement(), b.placement());
        let keys = (*app.api::<DataKeys>().unwrap()).clone();
        let recorder = crate::recorder::Recorder::new(keys.clone());
        for (tenant, count) in [(&platform, 1), (&b, 3)] {
            for index in 0..count {
                let event = autoxide_kernel::event::Delivered::new(
                    tenant.clone(),
                    "auth",
                    "auth.user_updated".to_owned(),
                    json!({"after": {"name": format!("n{index}")}}),
                );
                recorder.handle(&event).await.unwrap();
            }
        }
        let probe = crate::chain::tests::probe_through(
            app.tenant_directory(&crate::chain::tests::manifest()),
            keys,
            None,
        );
        let finding = probe.probe().await;
        assert_eq!(finding.status, Status::Ok, "{finding:?}");
        assert!(finding.message.contains("(4 entries)"), "{finding:?}");

        let tx = all_tenants(b.database()).begin_write().await.unwrap();
        tx.sql("UPDATE audit_entry SET after = '{\"name\":\"forged\"}' WHERE sequence = 2")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let finding = probe.probe().await;
        assert_eq!(finding.status, Status::Failed, "{finding:?}");
        assert!(finding.message.contains(&b.id().as_uuid().to_string()), "{finding:?}");
    })
    .await
    .unwrap();
}

/// Nơi lưu chọn một lần ở `start`: bộ nối hay thư mục; không có gì thì tắt; có cả hai là lỗi khởi động nêu cách sửa.
#[test]
fn chon_noi_luu_checkpoint() {
    let (_scratch, directory) = scratch();
    let connector: Arc<dyn AuditAnchor> = directory.clone();
    let chosen = Anchors::choose(Some(connector.clone()), None).unwrap().get().unwrap();
    assert!(Arc::ptr_eq(&chosen, &connector));
    let chosen = Anchors::choose(None, Some(directory.dir.clone())).unwrap().get().unwrap();
    assert_eq!(chosen.name(), "directory");
    assert!(Anchors::choose(None, None).unwrap().get().is_none());
    let error = Anchors::choose(Some(connector), Some(directory.dir.clone())).err().unwrap();
    assert!(error.to_string().contains("AUTOXIDE_AUDIT_ANCHOR_DIR is set too"), "{error}");
}

/// Khoá ký checkpoint bị sửa tay trong database (cho nghỉ mà không bọc lại): doctor báo chuỗi hỏng kèm lý do, không
/// thành lỗi "không mở được khoá" của bước kiểm.
#[tokio::test]
async fn khoa_ky_checkpoint_bi_sua_tay_thi_bao_hong() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let (_scratch, anchor) = scratch();
        let doctor = probe_with(&database, Some(anchor.clone()));
        record(&database, 2).await;
        assert!(take_checkpoint(&database, &anchor).await.unwrap());
        assert_eq!(doctor.probe().await.status, Status::Ok);

        sql(
            &database,
            "UPDATE kernel_data_keys SET retired_at = created_at WHERE retired_at IS NULL AND kind = 'sign'",
        )
        .await;
        let found =
            crate::anchor::sign_keys_to_verify(&tenant_keys(&database)).await.unwrap().unwrap_err();
        assert_eq!(found, crate::chain::SIGN_KEY_TAMPERED);
        let finding = doctor.probe().await;
        assert_eq!(finding.status, Status::Failed, "{finding:?}");
        assert!(finding.message.contains(crate::chain::SIGN_KEY_TAMPERED), "{}", finding.message);
    })
    .await
    .unwrap();
}

/// Như trên, qua job kiểm (lần kiểm so với checkpoint mới nhất): kết quả lưu là `broken` kèm lý do khoá ký bị sửa.
#[tokio::test]
async fn khoa_ky_checkpoint_bi_sua_tay_thi_job_kiem_bao_hong() {
    use autoxide_kernel::db::Queries as _;

    TestDatabase::run(async |test| {
        let database = database(test).await;
        let (_scratch, anchor) = scratch();
        record(&database, 2).await;
        assert!(take_checkpoint(&database, &anchor).await.unwrap());
        sql(
            &database,
            "UPDATE kernel_data_keys SET retired_at = created_at WHERE retired_at IS NULL AND kind = 'sign'",
        )
        .await;
        let service = crate::service::AuditService::new(Default::default()).with_chain(
            crate::service::ChainAccess {
                keys: crate::chain::tests::keys(&database),
                anchors: crate::anchor::Anchors {
                    store: Some(anchor as Arc<dyn autoxide_kernel::unstable::security::AuditAnchor>),
                },
            },
        );
        let tenant = DatabaseRegistry::single(database.clone()).default_tenant();
        service.record_check(&tenant).await.unwrap();
        let stored = tenant
            .db()
            .read_latest()
            .find::<crate::entity::Verification>()
            .one()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.status.as_deref(), Some("broken"));
        assert_eq!(stored.reason.as_deref(), Some(crate::chain::SIGN_KEY_TAMPERED));
    })
    .await
    .unwrap();
}
