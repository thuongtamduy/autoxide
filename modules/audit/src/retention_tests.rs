//! Test của `retention.rs`: thời hạn lưu (mức sàn 12 tháng), dọn theo đoạn đầu chuỗi mà phần còn lại vẫn kiểm được, và
//! các cách sửa database để xoá thêm dòng đều bị báo.

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::unstable::config::ConfigSource;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::doctor::{Probe, Status};
use autoxide_kernel::unstable::security::AuditAnchor as _;
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, DatabaseRegistry};
use autoxide_testkit::{TestDatabase, all_tenants};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::chain::tests::{database, keys, probe_with, recorder, verdict};
use crate::entity::AuditEntry;

fn tenant(database: &Database) -> TenantContext {
    DatabaseRegistry::single(database.clone()).default_tenant()
}

fn happened(
    database: &Database,
    name: &str,
    subject: &str,
    payload: serde_json::Value,
) -> Delivered {
    Delivered::new(tenant(database), "auth", name.to_owned(), payload)
        .actor(Actor::user(Uuid::now_v7()))
        .subject(Some(subject.to_owned()))
        .occurred_at(Timestamp::now())
}

/// Ghi `count` event về các bản ghi khác nhau.
async fn record(database: &Database, count: usize) {
    let recorder = recorder(database);
    for index in 0..count {
        let event = happened(
            database,
            "auth.user_updated",
            &format!("auth.user:{}", Uuid::now_v7()),
            json!({"after": {"name": format!("n{index}")}}),
        );
        recorder.handle(&event).await.unwrap();
    }
}

/// Mốc cắt ngay lúc này: mọi dòng đã ghi đều trước nó. Chờ một chút để dòng ghi sau có `recorded_at` muộn hơn hẳn.
async fn now_cutoff() -> Timestamp {
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let at = Timestamp::now();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    at
}

fn later() -> Timestamp {
    Timestamp::now() + autoxide_kernel::time::Duration::from_days(1)
}

async fn run(database: &Database, cutoff: Timestamp, batch: u64) -> Result<u64, Error> {
    let tenant = tenant(database);
    prune(&tenant, &keys(database).for_tenant(&tenant), cutoff, batch).await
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

async fn sequences(database: &Database) -> Vec<i64> {
    all_tenants(database)
        .read()
        .find::<AuditEntry>()
        .order_asc(AuditEntry::SEQUENCE)
        .all()
        .await
        .unwrap()
        .into_iter()
        .filter_map(|row| row.sequence)
        .collect()
}

async fn sql(database: &Database, statement: &str) {
    let tx = all_tenants(database).begin_write().await.unwrap();
    tx.sql(statement).execute().await.unwrap();
    tx.commit().await.unwrap();
}

/// Mức sàn theo luật là dữ liệu có ngày hiệu lực: mọi dòng có ngày hợp lệ, xếp theo ngày; NĐ 333/2026 (12 tháng) áp từ
/// 19/08/2026; trước dòng sớm nhất vẫn dùng dòng sớm nhất (không bao giờ hạ sàn).
#[test]
fn san_luat_theo_ngay_hieu_luc() {
    let dates: Vec<Date> = LEGAL_FLOORS
        .iter()
        .map(|floor| Date::new(floor.from.0, floor.from.1, floor.from.2).unwrap())
        .collect();
    assert!(dates.windows(2).all(|pair| pair[0] < pair[1]), "{dates:?}");
    let day = |y, m, d| Date::new(y, m, d).unwrap();
    assert_eq!(minimum_months(day(2026, 8, 19)), 12);
    assert!(legal_floor(day(2026, 8, 19)).basis.contains("333/2026"));
    assert_eq!(minimum_months(day(2020, 1, 1)), LEGAL_FLOORS[0].months);
    assert_eq!(MINIMUM_MONTHS, minimum_months(Date::today_utc()));
}

#[test]
fn thoi_han_luu_mac_dinh_va_san_12_thang() {
    let floor = legal_floor(Date::today_utc());
    let parse_months = |raw: &str| parse_months(raw, floor);
    assert_eq!(parse_months("12"), Ok(12));
    assert_eq!(parse_months(" 120 "), Ok(120));
    let below = parse_months("11").unwrap_err();
    assert!(below.contains("at least 12") && below.contains("333/2026"), "{below}");
    for wrong in ["0", "-1", "abc", "1201", ""] {
        assert!(parse_months(wrong).is_err(), "{wrong}");
    }
    let empty = ConfigSource::from_pairs(Vec::<(&str, &str)>::new());
    let mut reader = ConfigReader::new(&empty);
    let months = read_months(&mut reader);
    assert_eq!(reader.finish(months).unwrap().0, MINIMUM_MONTHS, "mặc định 12 tháng");
    // Đặt dưới sàn: khởi động báo lỗi nêu đúng tên biến.
    let low = ConfigSource::from_pairs([("AUTOXIDE_AUDIT_RETENTION_MONTHS", "6")]);
    let mut reader = ConfigReader::new(&low);
    let months = read_months(&mut reader);
    let errors = reader.finish(months).unwrap_err().to_string();
    assert!(errors.contains("AUTOXIDE_AUDIT_RETENTION_MONTHS"), "{errors}");
    // Một tháng tính 31 ngày: mốc cắt không bao giờ ngắn hơn 12 tháng dương lịch.
    assert_eq!(days(12), 372);
}

/// Dọn đoạn đầu chuỗi theo lô; phần còn lại và dòng ghi sau đó vẫn kiểm được; xoá hết cũng vậy.
#[tokio::test]
async fn don_doan_dau_chuoi_ma_chuoi_van_kiem_duoc() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 3).await;
        let cutoff = now_cutoff().await;
        record(&database, 2).await;

        assert_eq!(run(&database, cutoff, 2).await.unwrap(), 3, "hai lô: 2 rồi 1");
        assert_eq!(sequences(&database).await, [4, 5]);
        let anchored = head(&database).await;
        assert_eq!(anchored.pruned_to, Some(3));
        assert_eq!(verdict(&database).await, Verdict::Intact(5));
        assert_eq!(run(&database, cutoff, 2).await.unwrap(), 0, "chạy lại vô hại");

        record(&database, 1).await;
        assert_eq!(verdict(&database).await, Verdict::Intact(6));
        assert_eq!(run(&database, later(), BATCH).await.unwrap(), 3);
        let empty = head(&database).await;
        assert_eq!((empty.sequence, empty.pruned_to), (6, Some(6)));
        assert_eq!(empty.pruned_hash.as_deref(), Some(empty.hash.as_str()));
        assert_eq!(verdict(&database).await, Verdict::Intact(6), "xoá hết vẫn nguyên");
        record(&database, 1).await;
        assert_eq!(verdict(&database).await, Verdict::Intact(7));
        let doctor = probe_with(&database, None).probe().await;
        assert_eq!(doctor.status, Status::Ok, "{doctor:?}");
    })
    .await
    .unwrap();
}

/// Đoạn sắp xoá đã bị sửa: không xoá gì, không dời mốc (xoá là "rửa" dấu vết).
#[tokio::test]
async fn doan_bi_sua_thi_khong_xoa() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 3).await;
        sql(&database, "UPDATE audit_entry SET after = '{\"name\":\"x\"}' WHERE sequence = 2")
            .await;
        let error = run(&database, later(), BATCH).await.unwrap_err();
        assert!(error.to_string().contains("tampered with at entry #2"), "{error}");
        assert_eq!(sequences(&database).await, [1, 2, 3]);
        assert_eq!(head(&database).await.pruned_to, None);
    })
    .await
    .unwrap();
}

/// Người ghi được database mà không có khoá chuỗi: dời mốc neo để xoá thêm dòng, bỏ mốc neo, xoá dòng ngay sau mốc,
/// chèn lại dòng trước mốc — đều bị báo.
#[tokio::test]
async fn sua_moc_neo_hay_dong_quanh_no_deu_bi_bao() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 2).await;
        let cutoff = now_cutoff().await;
        record(&database, 3).await;
        assert_eq!(run(&database, cutoff, BATCH).await.unwrap(), 2);
        assert_eq!(verdict(&database).await, Verdict::Intact(5));
        let sweep = all_tenants(&database);
        let kept = sweep.read().find::<AuditEntry>().order_asc(AuditEntry::SEQUENCE).all().await;
        let kept = kept.unwrap();
        let snapshot = head(&database).await;

        // Dời mốc tới dòng 3 (mã băm thật của nó) rồi xoá dòng 3: chữ ký đầu chuỗi không khớp.
        let third = kept[0].chain_hash.clone().unwrap();
        sql(&database, &format!("UPDATE audit_chain SET pruned_to = 3, pruned_hash = '{third}'"))
            .await;
        sql(&database, "DELETE FROM audit_entry WHERE sequence = 3").await;
        assert!(
            matches!(
                verdict(&database).await,
                Verdict::Broken { reason: "the head of the chain was changed", .. }
            ),
            "{:?}",
            verdict(&database).await
        );
        let refused = run(&database, later(), BATCH).await.unwrap_err();
        assert!(refused.to_string().contains("not validly signed"), "{refused}");

        // Bỏ mốc neo: kiểm từ dòng 1 — báo.
        sql(&database, "UPDATE audit_chain SET pruned_to = NULL, pruned_hash = NULL").await;
        assert!(matches!(verdict(&database).await, Verdict::Broken { .. }));

        // Trả đầu chuỗi về như cũ: còn thiếu dòng 3 ngay sau mốc — báo đúng chỗ.
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.update::<ChainHead>()
            .set(ChainHead::PRUNED_TO, snapshot.pruned_to)
            .set(ChainHead::PRUNED_HASH, snapshot.pruned_hash.clone())
            .set(ChainHead::MAC, snapshot.mac.clone())
            .filter(ChainHead::TENANT_ID.eq(TenantKey::new(DEFAULT_TENANT)))
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            verdict(&database).await,
            Verdict::Broken { sequence: 3, id: None, reason: "the entry is missing (deleted)" }
        );

        // Chèn lại dòng 3 rồi thêm một dòng mang số thứ tự trước mốc: báo dòng chèn trước đoạn đã xoá.
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.insert(kept[0].clone()).exec().await.unwrap();
        tx.insert(AuditEntry { id: Uuid::now_v7(), sequence: Some(1), ..kept[0].clone() })
            .exec()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken {
                sequence: 1,
                reason: "the entry was inserted before the removed part of the chain",
                ..
            }
        ));
    })
    .await
    .unwrap();
}

/// Dòng xoá tài khoản bị dọn theo hạn như mọi dòng (không chờ, không kéo dài lô vì dòng đã bỏ dữ liệu sau nó, dù xa bao
/// nhiêu): bằng chứng đã ký của nó ở `audit_forgotten` còn lại, nên dòng đã bỏ dữ liệu sau nó vẫn kiểm được, và event tới
/// rất muộn về tài khoản đó (sau khi dòng xoá đã bị dọn) vẫn được ghi như đã bỏ dữ liệu.
#[tokio::test]
async fn don_dong_xoa_tai_khoan_van_giu_bang_chung_da_xoa() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let recorder = recorder(&database);
        let user = format!("auth.user:{}", Uuid::now_v7());
        let id = user.trim_start_matches("auth.user:").to_owned();
        for event in [
            happened(&database, "auth.user_updated", &user, json!({"after": {"name": "Ada"}})),
            happened(&database, USER_DELETED, &user, json!({"before": {"id": id}})),
        ] {
            recorder.handle(&event).await.unwrap();
        }
        let cutoff = now_cutoff().await;
        // Event tới muộn về tài khoản đã xoá: ghi sẵn như đã bỏ dữ liệu.
        let late =
            happened(&database, "auth.user_updated", &user, json!({"after": {"name": "Ada 2"}}));
        recorder.handle(&late).await.unwrap();
        assert_eq!(verdict(&database).await, Verdict::Intact(3));

        assert_eq!(run(&database, cutoff, 1).await.unwrap(), 2, "the deletion entry goes too");
        assert_eq!(sequences(&database).await, [3]);
        assert_eq!(verdict(&database).await, Verdict::Intact(3));

        // Xảy ra trước lần xoá mà tới rất muộn, sau khi dòng xoá đã bị dọn: vẫn ghi như đã bỏ dữ liệu.
        let later_still =
            happened(&database, "auth.user_updated", &user, json!({"after": {"name": "Ada 3"}}))
                .occurred_at(cutoff - autoxide_kernel::time::Duration::from_hours(1));
        recorder.handle(&later_still).await.unwrap();
        let rows = all_tenants(&database).read().find::<AuditEntry>().all().await.unwrap();
        assert!(rows.iter().all(|row| row.after.is_none()), "{rows:?}");
        assert_eq!(verdict(&database).await, Verdict::Intact(4));

        assert_eq!(run(&database, later(), BATCH).await.unwrap(), 2);
        assert!(sequences(&database).await.is_empty());
        assert_eq!(verdict(&database).await, Verdict::Intact(4));
    })
    .await
    .unwrap();
}

/// Bằng chứng đã xoá ký sai (kẻ chỉ ghi được database tự thêm, hay sửa subject) không làm bằng chứng: bỏ dữ liệu một
/// dòng rồi thêm bằng chứng giả cho subject của nó — kiểm chuỗi vẫn báo đúng dòng, bước dọn không xoá.
#[tokio::test]
async fn bang_chung_da_xoa_gia_khong_hop_thuc_hoa_dong_bi_sua() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 3).await;
        let rows = all_tenants(&database)
            .read()
            .find::<AuditEntry>()
            .order_asc(AuditEntry::SEQUENCE)
            .all()
            .await
            .unwrap();
        let subject = rows[1].subject.clone().unwrap();
        sql(
            &database,
            "UPDATE audit_entry SET before = NULL, after = NULL, details = NULL WHERE sequence = 2",
        )
        .await;
        let key = rows[1].chain_key_id.unwrap();
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.insert(crate::entity::ForgottenSubject {
            tenant_id: TenantKey::new(DEFAULT_TENANT),
            subject,
            key_id: key,
            mac: "0".repeat(64),
            created_at: Timestamp::now(),
        })
        .exec()
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(matches!(verdict(&database).await, Verdict::Broken { sequence: 2, .. }));
        assert!(run(&database, later(), BATCH).await.is_err());
        assert_eq!(sequences(&database).await, [1, 2, 3]);
    })
    .await
    .unwrap();
}

/// Khoá chuỗi bị xoay giữa hai lô dọn (đầu chuỗi ký bằng khoá job chưa nạp): job nạp lại khoá rồi dọn tiếp, không báo
/// `UnknownKey`.
#[tokio::test]
async fn xoay_khoa_giua_hai_lo_don_thi_nap_lai_khoa() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 2).await;
        let tenant = tenant(&database);
        let keys = keys(&database).for_tenant(&tenant);
        // Khoá job đã nạp trước khi khoá bị xoay.
        let (key, known) =
            (chain::active_key(&keys).await.unwrap(), chain::keys_of(&keys).await.unwrap());
        crate::chain::tests::tenant_keys(&database)
            .rotate(
                crate::chain::KEY_PURPOSE,
                autoxide_kernel::unstable::security::KeyKind::Chain,
                Some(2),
            )
            .await
            .unwrap();
        record(&database, 1).await;
        let cutoff = now_cutoff().await;
        assert_eq!(prune_from(&tenant, &keys, key, known, cutoff, 1).await.unwrap(), 3);
        assert!(sequences(&database).await.is_empty());
        assert_eq!(verdict(&database).await, Verdict::Intact(3));
    })
    .await
    .unwrap();
}

/// Checkpoint ngoài database trỏ vào dòng đã xoá theo thời hạn: so với mốc neo, không báo "chuỗi bị cắt".
#[tokio::test]
async fn checkpoint_trong_doan_da_xoa_van_khop() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let dir = std::env::temp_dir().join(format!("autoxide-retention-{}", Uuid::now_v7()));
        let anchor = std::sync::Arc::new(crate::anchor::DirectoryAnchor { dir: dir.clone() });
        let sweep_keys = crate::chain::tests::tenant_keys(&database);
        record(&database, 2).await;
        crate::anchor::checkpoint(anchor.as_ref(), &sweep_keys, &all_tenants(&database).read())
            .await
            .unwrap();
        record(&database, 1).await;
        crate::anchor::checkpoint(anchor.as_ref(), &sweep_keys, &all_tenants(&database).read())
            .await
            .unwrap();
        let cutoff = now_cutoff().await;
        record(&database, 1).await;
        assert_eq!(run(&database, cutoff, BATCH).await.unwrap(), 3);

        let sign_keys = crate::anchor::sign_keys(&sweep_keys).await.unwrap();
        let tenant_key = TenantKey::new(DEFAULT_TENANT);
        let sweep = all_tenants(&database);
        let read = sweep.read();
        for checkpoint in anchor.checkpoints(DEFAULT_TENANT).await.unwrap() {
            let found = crate::anchor::check(&read, tenant_key, &checkpoint, &sign_keys).await;
            assert_eq!(found.unwrap(), None, "checkpoint #{}", checkpoint.sequence);
        }
        // Checkpoint đúng ở mốc neo mà mã băm khác (chuỗi bị dựng lại trước khi dọn): báo.
        let key = sweep_keys
            .active(crate::anchor::SIGN_PURPOSE, autoxide_kernel::unstable::security::KeyKind::Sign)
            .await
            .unwrap();
        let rebuilt = autoxide_kernel::unstable::security::Checkpoint::sign(
            DEFAULT_TENANT,
            3,
            &"0".repeat(64),
            Timestamp::now(),
            &key,
        )
        .unwrap();
        let found = crate::anchor::check(&read, tenant_key, &rebuilt, &sign_keys).await.unwrap();
        assert!(found.is_some_and(|reason| reason.contains("differs")), "{found:?}");
        let doctor = probe_with(&database, Some(anchor.clone())).probe().await;
        assert_eq!(doctor.status, Status::Ok, "{doctor:?}");
        assert!(
            crate::anchor::checkpoint(anchor.as_ref(), &sweep_keys, &all_tenants(&database).read())
                .await
                .unwrap(),
            "ký tiếp được sau khi dọn"
        );
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Job dọn đi qua mọi khách có chuỗi (lý do xuyên khách đã khai), không xoá dòng chưa tới hạn.
#[tokio::test]
async fn job_don_khong_xoa_dong_chua_toi_han() {
    use autoxide_kernel::job::{JobContext, JobHandler as _};
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 2).await;
        let manifest = crate::chain::tests::manifest();
        let job = PurgeJob {
            keys: keys(&database),
            tenants: autoxide_testkit::tenant_directory(&database, &manifest),
            months: MINIMUM_MONTHS,
        };
        let context =
            JobContext::for_database(database.clone(), PURGE_JOB, serde_json::Value::Null, 1)
                .declared_by(&manifest);
        job.run(&context).await.unwrap();
        assert_eq!(sequences(&database).await, [1, 2]);
        assert_eq!(head(&database).await.pruned_to, None);
    })
    .await
    .unwrap();
}

/// Kiểm chuỗi qua API sau khi dọn: `intact`, đếm dòng còn giữ, nêu mốc của phần đã xoá.
#[tokio::test]
async fn kiem_chuoi_qua_api_sau_khi_don() {
    TestDatabase::run(async |test| {
        let app = autoxide_testkit::TestApp::builder(test)
            .user("checker", 0, &["audit.verify"])
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let keys = (*app.api::<DataKeys>().unwrap()).clone();
        let recorder = crate::recorder::Recorder::new(keys.clone());
        let tenant = app.default_tenant();
        for index in 0..3 {
            let event = Delivered::new(
                tenant.clone(),
                "auth",
                "auth.user_updated".to_owned(),
                json!({"after": {"name": format!("n{index}")}}),
            );
            recorder.handle(&event).await.unwrap();
        }
        let cutoff = now_cutoff().await;
        let event =
            Delivered::new(tenant.clone(), "auth", "auth.user_updated".to_owned(), json!({}));
        recorder.handle(&event).await.unwrap();
        assert_eq!(prune(&tenant, &keys.for_tenant(&tenant), cutoff, BATCH).await.unwrap(), 3);

        let body = crate::query_tests::verified(&app, "checker").await;
        assert_eq!(body["data"]["status"], "intact", "{body}");
        assert_eq!(body["data"]["entries"], 1, "{body}");
        assert_eq!(body["data"]["removed_before"], 3, "{body}");
    })
    .await
    .unwrap();
}

/// Kẻ ghi được database bỏ dữ liệu một dòng trong đoạn sắp hết hạn rồi chèn một dòng xoá tài khoản NGOÀI chuỗi làm
/// "bằng chứng": bước dọn từ chối (không rửa đoạn đã bị sửa), chuỗi vẫn báo hỏng.
#[tokio::test]
async fn dong_xoa_tai_khoan_chen_ngoai_chuoi_khong_rua_duoc_doan_bi_sua() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        record(&database, 3).await;
        let rows = all_tenants(&database)
            .read()
            .find::<AuditEntry>()
            .order_asc(AuditEntry::SEQUENCE)
            .all()
            .await;
        let second = rows.unwrap()[1].clone();
        let subject = second.subject.clone().unwrap();
        sql(
            &database,
            "UPDATE audit_entry SET before = NULL, after = NULL, details = NULL WHERE sequence = 2",
        )
        .await;
        let tx = all_tenants(&database).begin_write().await.unwrap();
        let fake = AuditEntry {
            id: Uuid::now_v7(),
            action: USER_DELETED.to_owned(),
            subject: Some(subject),
            sequence: None,
            chain_hash: None,
            ..second.clone()
        };
        tx.insert(fake.clone()).exec().await.unwrap();
        tx.commit().await.unwrap();

        let refused = run(&database, later(), BATCH).await.unwrap_err();
        assert!(refused.to_string().contains("outside the chain"), "{refused}");
        assert_eq!(sequences(&database).await, [1, 2, 3]);
        // Gỡ dòng giả: đoạn vẫn bị bỏ dữ liệu không có bằng chứng — không xoá, chuỗi báo đúng dòng.
        sql(&database, &format!("DELETE FROM audit_entry WHERE id = '{}'", fake.id)).await;
        assert!(run(&database, later(), BATCH).await.is_err());
        assert!(matches!(verdict(&database).await, Verdict::Broken { sequence: 2, .. }));
    })
    .await
    .unwrap();
}

/// Dòng chưa có checkpoint nằm trong đoạn đã xoá: doctor vẫn báo dòng còn giữ đầu tiên chưa được neo.
#[tokio::test]
async fn doctor_van_bao_dong_chua_neo_sau_khi_don() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let dir = std::env::temp_dir().join(format!("autoxide-retention-{}", Uuid::now_v7()));
        let anchor = std::sync::Arc::new(crate::anchor::DirectoryAnchor { dir: dir.clone() });
        let sweep_keys = crate::chain::tests::tenant_keys(&database);
        record(&database, 1).await;
        crate::anchor::checkpoint(anchor.as_ref(), &sweep_keys, &all_tenants(&database).read())
            .await
            .unwrap();
        record(&database, 2).await;
        let cutoff = now_cutoff().await;
        record(&database, 1).await;
        assert_eq!(run(&database, cutoff, BATCH).await.unwrap(), 3);
        // Neo coi như trễ ngay: dòng #4 (còn giữ) chưa có checkpoint nên phải bị báo.
        let mut probe = probe_with(&database, Some(anchor.clone()));
        probe.late = autoxide_kernel::time::Duration::from_secs(0);
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let doctor = probe.probe().await;
        assert_ne!(doctor.status, Status::Ok, "{doctor:?}");
        assert!(format!("{doctor:?}").contains("entry #4"), "{doctor:?}");
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .unwrap();
}

/// Đoạn sắp dọn có dòng đã bỏ dữ liệu theo bằng chứng riêng dòng (bản nâng cấp `u0003_unkeyed_hashes`): job dọn nhận
/// dòng đó như dòng của tài khoản đã xoá, xoá đoạn, phần còn lại vẫn kiểm được.
#[tokio::test]
async fn don_doan_co_dong_bo_du_lieu_rieng_dong() {
    use autoxide_kernel::migration::DataUpgrade as _;

    TestDatabase::run(async |test| {
        let database = database(test).await;
        let legacy = happened(
            &database,
            "auth.phone_verified",
            &format!("auth.user:{}", Uuid::now_v7()),
            json!({"after": {"phone": format!("sha256:{}", autoxide_kernel::secret::sha256("+84901234567"))}}),
        );
        recorder(&database).handle(&legacy).await.unwrap();
        record(&database, 1).await;
        let cutoff = now_cutoff().await;
        record(&database, 1).await;
        let context = autoxide_kernel::migration::UpgradeContext::new(
            database.clone(),
            autoxide_kernel::secret::SecretKey::new(database.clone(), None),
        )
        .declared_by(&crate::chain::tests::manifest());
        crate::migration::u0003_unkeyed_hashes::UnkeyedHashes.up(&context).await.unwrap();
        assert_eq!(verdict(&database).await, Verdict::Intact(3));

        // Một tài khoản đã xoá có bằng chứng ở `audit_forgotten`: job dọn không đụng tới nó.
        let user = format!("auth.user:{}", Uuid::now_v7());
        // Khoá lấy trước transaction ghi (SQLite: transaction giữ kết nối ghi duy nhất).
        let key = crate::chain::active_key(&crate::chain::tests::tenant_keys(&database)).await.unwrap();
        let tx = all_tenants(&database).begin_write().await.unwrap();
        crate::forgotten::remember(&tx, TenantKey::new(DEFAULT_TENANT), &key, [(user.clone(), Timestamp::now())]).await.unwrap();
        tx.commit().await.unwrap();
        let subjects = async || -> Vec<String> {
            let mut found: Vec<String> = all_tenants(&database)
                .read_latest()
                .find::<crate::entity::ForgottenSubject>()
                .select((crate::entity::ForgottenSubject::SUBJECT,))
                .all()
                .await
                .unwrap()
                .into_iter()
                .map(|(subject,)| subject)
                .collect();
            found.sort();
            found
        };
        let mut both = vec![crate::forgotten::entry_proof(legacy.id), user.clone()];
        both.sort();
        assert_eq!(subjects().await, both);

        assert_eq!(run(&database, cutoff, BATCH).await.unwrap(), 2);
        assert_eq!(sequences(&database).await, [3]);
        assert_eq!(verdict(&database).await, Verdict::Intact(3));
        assert_eq!(subjects().await, [user], "the entry's proof goes with it; the account's stays");
    })
    .await
    .unwrap();
}

/// Dòng xoá tài khoản mang subject có tiền tố bằng chứng dòng (`audit.entry:<id>`): khi dọn, job không ghi nó thành
/// bằng chứng bỏ dữ liệu riêng dòng đã ký.
#[tokio::test]
async fn dong_xoa_tai_khoan_mang_tien_to_bang_chung_dong_khong_thanh_bang_chung() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let forged = format!("{}{}", crate::forgotten::ENTRY_PROOF, Uuid::now_v7());
        let deleted = happened(&database, USER_DELETED, &forged, json!({"before": {"id": 1}}));
        recorder(&database).handle(&deleted).await.unwrap();
        let cutoff = now_cutoff().await;
        record(&database, 1).await;
        assert_eq!(run(&database, cutoff, BATCH).await.unwrap(), 1);
        let proofs = all_tenants(&database)
            .read_latest()
            .find::<crate::entity::ForgottenSubject>()
            .count()
            .await
            .unwrap();
        assert_eq!(proofs, 0);
        assert_eq!(verdict(&database).await, Verdict::Intact(2));
    })
    .await
    .unwrap();
}
