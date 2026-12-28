//! Test của `forgotten.rs` và task xoay khoá (`rotation.rs`): bằng chứng ký bằng khoá chuỗi đã nghỉ không được nhận;
//! xoay khoá bằng task thì bằng chứng thật được ký lại (theo lô, chạy lại và chạy đồng thời vô hại); lượt xoay dở thì bộ
//! ghi và job dọn từ chối, doctor báo, không đường nào tự ký lại.

use std::sync::Arc;

use autoxide_kernel::database::Database;
use autoxide_kernel::event::{Actor, Delivered, EventHandler};
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::doctor::{Probe as _, Status};
use autoxide_kernel::unstable::security::KeyKind;
use autoxide_kernel::unstable::task::{Task, TaskRun as _};
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, DatabaseRegistry};
use autoxide_testkit::{TestDatabase, all_tenants};
use serde_json::json;

use super::*;
use crate::chain::tests::{database, keys, probe_with, recorder, tenant_keys, verdict};
use crate::chain::{KEY_PURPOSE, Verdict};
use crate::rotation::{Outcome, RotateChainKeys};

fn tenant(database: &Database) -> TenantContext {
    DatabaseRegistry::single(database.clone()).default_tenant()
}

fn id() -> TenantKey {
    TenantKey::new(DEFAULT_TENANT)
}

fn happened(database: &Database, name: &str, subject: &str) -> Delivered {
    Delivered::new(tenant(database), "auth", name.to_owned(), json!({"after": {"name": "Ada"}}))
        .actor(Actor::user(Uuid::now_v7()))
        .subject(Some(subject.to_owned()))
        .occurred_at(Timestamp::now())
}

fn user() -> String {
    format!("auth.user:{}", Uuid::now_v7())
}

async fn head(database: &Database) -> ChainHead {
    all_tenants(database)
        .read()
        .find::<ChainHead>()
        .filter(ChainHead::TENANT_ID.eq(id()))
        .one()
        .await
        .unwrap()
        .unwrap()
}

async fn proofs(database: &Database) -> Vec<ForgottenSubject> {
    all_tenants(database)
        .read()
        .find::<ForgottenSubject>()
        .order_asc(ForgottenSubject::SUBJECT)
        .all()
        .await
        .unwrap()
}

async fn entries(database: &Database) -> Vec<AuditEntry> {
    all_tenants(database)
        .read()
        .find::<AuditEntry>()
        .order_asc(AuditEntry::SEQUENCE)
        .all()
        .await
        .unwrap()
}

async fn prune_now(database: &Database, cutoff: Timestamp) -> Result<u64, Error> {
    let tenant = tenant(database);
    crate::retention::prune(&tenant, &keys(database).for_tenant(&tenant), cutoff, 1000).await
}

fn yesterday() -> Timestamp {
    Timestamp::now() - autoxide_kernel::time::Duration::from_days(1)
}

/// `count` tài khoản đã xoá mà dòng xoá đã bị dọn theo thời hạn (bằng chứng ở `audit_forgotten`, ký bằng khoá đang
/// dùng), mỗi tài khoản thêm một event tới muộn — ghi như đã bỏ dữ liệu, chỉ hợp lệ nhờ bằng chứng. Trả subject.
async fn forgotten_users(database: &Database, count: usize) -> Vec<String> {
    let recorder = recorder(database);
    let users: Vec<String> = (0..count).map(|_| user()).collect();
    for subject in &users {
        recorder.handle(&happened(database, USER_DELETED, subject)).await.unwrap();
    }
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let cutoff = Timestamp::now();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    assert_eq!(prune_now(database, cutoff).await.unwrap(), count as u64);
    for subject in &users {
        // Xảy ra trước lần xoá, tới sau khi dòng xoá đã bị dọn.
        let late = happened(database, "auth.user_updated", subject).occurred_at(yesterday());
        recorder.handle(&late).await.unwrap();
    }
    assert_eq!(proofs(database).await.len(), count);
    assert!(entries(database).await.iter().all(|row| row.after.is_none()));
    users
}

/// Task xoay khoá trên khách mặc định.
async fn rotate_task(database: &Database, resume: bool) -> Result<Outcome, Error> {
    let tenant = tenant(database);
    crate::rotation::rotate(&tenant, &keys(database).for_tenant(&tenant), resume).await
}

/// Xoay khoá bằng kernel, không bàn giao — như task dừng ngay sau bước xoay. Trả (khoá cũ, khoá mới, mốc nghỉ).
async fn rotate_only(database: &Database) -> (Uuid, Uuid, i64) {
    let head = head(database).await;
    let old = tenant_keys(database).all(KEY_PURPOSE, KeyKind::Chain).await.unwrap();
    let old = old.iter().find(|key| !key.is_retired()).unwrap().id();
    let fresh = tenant_keys(database)
        .rotate(KEY_PURPOSE, KeyKind::Chain, Some(head.sequence))
        .await
        .unwrap();
    (old, fresh.id(), head.sequence)
}

/// Khoá chuỗi (kể cả khoá đã nghỉ) theo id.
async fn key(database: &Database, id: Uuid) -> DataKey {
    chain::keys_of(&tenant_keys(database)).await.unwrap().remove(&id).unwrap()
}

/// Kẻ có khoá `signer` (khoá đã nghỉ bị lộ) và quyền ghi database: bỏ dữ liệu một dòng về `subject` rồi thêm bằng chứng
/// "đã xoá" cho subject đó, ký đúng bằng khoá đó.
async fn forge_with(database: &Database, signer: &DataKey, subject: &str) {
    recorder(database).handle(&happened(database, "auth.user_updated", subject)).await.unwrap();
    let tx = all_tenants(database).begin_write().await.unwrap();
    tx.sql("UPDATE audit_entry SET before = NULL, after = NULL, details = NULL WHERE subject = :subject")
        .bind("subject", subject.to_owned())
        .execute()
        .await
        .unwrap();
    remember(&tx, id(), signer, [(subject.to_owned(), Timestamp::now())]).await.unwrap();
    tx.commit().await.unwrap();
}

fn changed_rows(rows: &[AuditEntry]) -> Vec<&AuditEntry> {
    rows.iter().filter(|row| row.action == KEY_CHANGED).collect()
}

/// Lỗ cũ: bằng chứng ký bằng khoá đã nghỉ (lộ sau khi nghỉ) vẫn được nhận — kẻ có nó cộng quyền ghi database bỏ được dữ
/// liệu cá nhân của một tài khoản mà kiểm chuỗi không báo. Giờ: task xoay khoá ký lại bằng chứng thật bằng khoá mới và
/// đẩy đầu chuỗi qua mốc nghỉ; bằng chứng mới ký bằng khoá cũ bị bỏ qua, dòng bỏ dữ liệu bị báo.
#[tokio::test]
async fn bang_chung_ky_bang_khoa_da_nghi_khong_duoc_nhan() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let users = forgotten_users(&database, 3).await;
        let old = head(&database).await.key_id.unwrap();
        let retired_at = head(&database).await.sequence;
        assert_eq!(rotate_task(&database, false).await.unwrap(), Outcome::Rotated(3));
        let fresh = head(&database).await.key_id.unwrap();
        assert_ne!(fresh, old);
        let proofs = proofs(&database).await;
        assert_eq!(proofs.len(), users.len());
        assert!(proofs.iter().all(|proof| proof.key_id == fresh), "{proofs:?}");
        let rows = entries(&database).await;
        let changed = changed_rows(&rows);
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].sequence, Some(retired_at + 1));
        assert_eq!(changed[0].chain_key_id, Some(fresh));
        recorder(&database).handle(&happened(&database, "auth.user_updated", &user())).await.unwrap();
        assert_eq!(verdict(&database).await, Verdict::Intact(retired_at as u64 + 2));

        // Khoá cũ bị lộ: bằng chứng giả ký đúng bằng nó không hợp thức hoá dòng bị bỏ dữ liệu.
        let old = key(&database, old).await;
        forge_with(&database, &old, &user()).await;
        let row = entries(&database).await.into_iter().last().unwrap();
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken { id: Some(id), reason: "its data was removed without an account deletion", .. }
                if id == row.id
        ));
        // Khoá cũ cũng không ký được đầu chuỗi nào được nhận nữa (đầu chuỗi đã qua mốc nghỉ của nó).
        let head = head(&database).await;
        let known = chain::keys_of(&tenant_keys(&database)).await.unwrap();
        let tx = all_tenants(&database).begin_write().await.unwrap();
        chain::write_head(&tx, id(), &old, head.sequence, &head.hash, head.v2_from, None).await.unwrap();
        let forged = chain::lock_head(&tx, id()).await.unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(chain::head_state(&forged, id(), &known), HeadState::RetiredKey);
    })
    .await
    .unwrap();
}

/// Lượt xoay dừng ngay sau bước xoay: kiểm chuỗi vẫn nhận bằng chứng (không báo nhầm), nhưng bộ ghi và job dọn từ chối
/// (nối dòng bằng khoá mới thì bằng chứng chưa ký lại mất hiệu lực), doctor báo, task chỉ làm tiếp khi nêu `resume=true`.
#[tokio::test]
async fn xoay_do_dang_thi_tu_choi_ghi_va_doctor_bao() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        forgotten_users(&database, 2).await;
        let (_, fresh, retired_at) = rotate_only(&database).await;
        assert_eq!(verdict(&database).await, Verdict::Intact(retired_at as u64));
        let refused = recorder(&database)
            .handle(&happened(&database, "auth.user_updated", &user()))
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("rotate_chain_key"), "{refused}");
        assert!(
            prune_now(&database, yesterday())
                .await
                .unwrap_err()
                .to_string()
                .contains("resume=true")
        );
        let doctor = probe_with(&database, None).probe().await;
        assert_eq!(doctor.status, Status::Failed, "{doctor:?}");
        assert!(doctor.message.contains("not finished"), "{doctor:?}");
        assert!(
            rotate_task(&database, false).await.unwrap_err().to_string().contains("resume=true")
        );
        assert_eq!(head(&database).await.sequence, retired_at);

        assert_eq!(rotate_task(&database, true).await.unwrap(), Outcome::Resumed(2));
        assert_eq!(rotate_task(&database, true).await.unwrap(), Outcome::Nothing);
        assert!(proofs(&database).await.iter().all(|proof| proof.key_id == fresh));
        recorder(&database)
            .handle(&happened(&database, "auth.user_updated", &user()))
            .await
            .unwrap();
        assert_eq!(prune_now(&database, yesterday()).await.unwrap(), 0);
        assert_eq!(verdict(&database).await, Verdict::Intact(retired_at as u64 + 2));
        assert_eq!(probe_with(&database, None).probe().await.status, Status::Ok);
    })
    .await
    .unwrap();
}

/// Kẻ có khoá cũ bị lộ và quyền ghi database dựng lại trạng thái "vừa xoay khoá" (đầu chuỗi ký bằng khoá cũ ở mốc nghỉ)
/// kèm hơn một lô bằng chứng giả, chờ bộ ghi / job dọn ký lại rồi trả đầu chuỗi về như cũ: không đường tự động nào ký
/// lại, task không tự làm tiếp — bằng chứng giả vẫn ký bằng khoá cũ, dòng bị bỏ dữ liệu vẫn bị báo.
#[tokio::test]
async fn khoa_cu_bi_lo_khong_rua_duoc_bang_chung_qua_dau_chuoi_gia() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        forgotten_users(&database, 1).await;
        let old = head(&database).await.key_id.unwrap();
        let retired_at = head(&database).await.sequence;
        rotate_task(&database, false).await.unwrap();
        let victim = user();
        recorder(&database).handle(&happened(&database, "auth.user_updated", &victim)).await.unwrap();
        let saved = head(&database).await;
        let old = key(&database, old).await;
        let at_retirement = entries(&database)
            .await
            .into_iter()
            .find(|row| row.sequence == Some(retired_at))
            .unwrap();

        let tx = all_tenants(&database).begin_write().await.unwrap();
        let pruned = chain::pruned_of(&saved).unwrap();
        chain::write_head(
            &tx,
            id(),
            &old,
            retired_at,
            at_retirement.chain_hash.as_deref().unwrap(),
            saved.v2_from,
            pruned.as_ref(),
        )
        .await
        .unwrap();
        let mut forged = vec![victim.clone()];
        forged.extend((0..=BATCH).map(|_| format!("auth.user:~{}", Uuid::now_v7())));
        remember(&tx, id(), &old, forged.into_iter().map(|subject| (subject, Timestamp::now()))).await.unwrap();
        tx.commit().await.unwrap();

        assert!(recorder(&database).handle(&happened(&database, "auth.user_updated", &user())).await.is_err());
        assert!(prune_now(&database, yesterday()).await.is_err());
        assert!(rotate_task(&database, false).await.is_err());

        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.update::<ChainHead>()
            .set(ChainHead::SEQUENCE, saved.sequence)
            .set(ChainHead::HASH, saved.hash.clone())
            .set(ChainHead::KEY_ID, saved.key_id)
            .set(ChainHead::MAC, saved.mac.clone())
            .filter(ChainHead::TENANT_ID.eq(id()))
            .exec()
            .await
            .unwrap();
        tx.sql("UPDATE audit_entry SET before = NULL, after = NULL, details = NULL WHERE subject = :subject")
            .bind("subject", victim.clone())
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let proof = proofs(&database).await.into_iter().find(|proof| proof.subject == victim).unwrap();
        assert_eq!(proof.key_id, old.id());
        assert!(matches!(
            verdict(&database).await,
            Verdict::Broken { reason: "its data was removed without an account deletion", .. }
        ));
    })
    .await
    .unwrap();
}

/// Xoay lần nữa khi lượt trước còn dở (đã ký lại một phần): mọi khoá còn ký được đầu chuỗi đều được nhận, task làm tiếp
/// ký lại bằng chứng của cả hai khoá cũ — không bằng chứng thật nào bị bỏ rơi.
#[tokio::test]
async fn xoay_lan_nua_khi_ban_giao_do_khong_bo_roi_bang_chung() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        forgotten_users(&database, 4).await;
        let (first, second, retired_at) = rotate_only(&database).await;
        let known = chain::keys_of(&tenant_keys(&database)).await.unwrap();
        let tx = all_tenants(&database).begin_write().await.unwrap();
        let locked = chain::lock_head(&tx, id()).await.unwrap();
        let step =
            hand_over_step(&tx, id(), &locked, &known[&second], &known, None, 2).await.unwrap();
        assert!(matches!(step, (2, Step::More(_))), "{step:?}");
        tx.commit().await.unwrap();
        let (_, third, _) = rotate_only(&database).await;
        let held: Vec<Uuid> = proofs(&database).await.iter().map(|proof| proof.key_id).collect();
        assert_eq!(held.iter().filter(|key| **key == first).count(), 2);
        assert_eq!(held.iter().filter(|key| **key == second).count(), 2);
        assert_eq!(verdict(&database).await, Verdict::Intact(retired_at as u64));

        assert_eq!(rotate_task(&database, true).await.unwrap(), Outcome::Resumed(4));
        assert!(proofs(&database).await.iter().all(|proof| proof.key_id == third));
        assert_eq!(changed_rows(&entries(&database).await).len(), 1);
        assert_eq!(verdict(&database).await, Verdict::Intact(retired_at as u64 + 1));
    })
    .await
    .unwrap();
}

/// Bàn giao theo lô: lô nhỏ hơn số bằng chứng, có bằng chứng ký sai (không ký lại, vẫn không được nhận); chạy lại vô hại.
#[tokio::test]
async fn ban_giao_theo_lo_bo_qua_bang_chung_ky_sai() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        forgotten_users(&database, 5).await;
        let (old, fresh, _) = rotate_only(&database).await;
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.insert(ForgottenSubject {
            tenant_id: id(),
            subject: user(),
            key_id: old,
            mac: "0".repeat(64),
            created_at: Timestamp::now(),
        })
        .exec()
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let tenant = tenant(&database);
        let keys = keys(&database).for_tenant(&tenant);
        assert_eq!(hand_over(&tenant, &keys, 2).await.unwrap(), 5);
        assert_eq!(hand_over(&tenant, &keys, 2).await.unwrap(), 0);
        let proofs = proofs(&database).await;
        assert_eq!(proofs.iter().filter(|proof| proof.key_id == fresh).count(), 5);
        assert_eq!(proofs.iter().filter(|proof| proof.key_id == old).count(), 1);
        assert_eq!(changed_rows(&entries(&database).await).len(), 1);
        assert!(matches!(verdict(&database).await, Verdict::Intact(_)));
    })
    .await
    .unwrap();
}

/// Đầu chuỗi bị sửa: bàn giao từ chối, không ký lại gì (ký lại là "rửa" chuỗi đã bị sửa).
#[tokio::test]
async fn ban_giao_tu_choi_dau_chuoi_bi_sua() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        forgotten_users(&database, 2).await;
        let (old, _, _) = rotate_only(&database).await;
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql("UPDATE audit_chain SET mac = :mac")
            .bind("mac", "0".repeat(64))
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(rotate_task(&database, false).await.is_err());
        assert_eq!(rotate_task(&database, true).await.unwrap(), Outcome::Nothing);
        let tenant = tenant(&database);
        assert!(hand_over(&tenant, &keys(&database).for_tenant(&tenant), 10).await.is_err());
        assert!(proofs(&database).await.iter().all(|proof| proof.key_id == old));
        assert!(changed_rows(&entries(&database).await).is_empty());
    })
    .await
    .unwrap();
}

/// Lượt xoay dở được làm tiếp bởi nhiều lượt bàn giao cùng lúc (lô nhỏ) trong khi bộ ghi liên tục thử ghi (event giao
/// lại tới khi được nhận): bằng chứng ký lại đúng một lần, đúng một dòng bàn giao, mọi event được ghi, chuỗi nguyên vẹn.
#[tokio::test(flavor = "multi_thread")]
async fn ban_giao_dong_thoi_voi_bo_ghi() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let users = forgotten_users(&database, 12).await;
        let (_, fresh, retired_at) = rotate_only(&database).await;
        let recorder = Arc::new(recorder(&database));
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..10 {
            let (recorder, database) = (recorder.clone(), database.clone());
            tasks.spawn(async move {
                let event = happened(&database, "auth.user_updated", &user());
                for _ in 0..1000 {
                    if recorder.handle(&event).await.is_ok() {
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                panic!("the event was never recorded");
            });
        }
        for _ in 0..3 {
            let database = database.clone();
            tasks.spawn(async move {
                let tenant = tenant(&database);
                hand_over(&tenant, &keys(&database).for_tenant(&tenant), 3).await.unwrap();
            });
        }
        tasks.join_all().await;
        let proofs = proofs(&database).await;
        assert_eq!(proofs.len(), users.len());
        assert!(proofs.iter().all(|proof| proof.key_id == fresh), "{proofs:?}");
        assert_eq!(changed_rows(&entries(&database).await).len(), 1);
        assert_eq!(verdict(&database).await, Verdict::Intact(retired_at as u64 + 11));
    })
    .await
    .unwrap();
}

/// Task `audit.rotate_chain_key`: đòi `confirm=true`; chuỗi bị sửa thì không xoay gì; xoay mọi khách; `resume=true` khi
/// không có lượt dở thì không làm gì.
#[tokio::test]
async fn task_xoay_khoa_kiem_chuoi_truoc() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        forgotten_users(&database, 2).await;
        let task = Task::new(
            crate::rotation::TASK,
            crate::rotation::DESCRIPTION,
            Arc::new(RotateChainKeys { probe: probe_with(&database, None) }),
        )
        .argument(crate::rotation::arguments()[0].clone())
        .argument(crate::rotation::arguments()[1].clone())
        .argument(crate::rotation::arguments()[2].clone());
        let run = async |raw: &[&str]| {
            let raw: Vec<String> = raw.iter().map(|item| (*item).to_owned()).collect();
            let args = task.parse(&raw).unwrap();
            RotateChainKeys { probe: probe_with(&database, None) }.run(&args).await
        };
        assert!(run(&["confirm=false"]).await.is_err());
        let before = head(&database).await.key_id;

        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql("UPDATE audit_entry SET action = 'auth.forged' WHERE sequence = 3")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let refused = run(&["confirm=true"]).await.unwrap_err();
        assert!(refused.to_string().contains("does not match"), "{refused}");
        assert_eq!(head(&database).await.key_id, before);
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql("UPDATE audit_entry SET action = 'auth.user_updated' WHERE sequence = 3")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(matches!(verdict(&database).await, Verdict::Intact(_)));

        let report = run(&["confirm=true"]).await.unwrap();
        assert!(report.starts_with("1 tenant(s)") && report.contains("2 proof(s)"), "{report}");
        assert_ne!(head(&database).await.key_id, before);
        // Không có nơi lưu checkpoint: làm tiếp đòi nói rõ.
        let refused = run(&["confirm=true", "resume=true"]).await.unwrap_err();
        assert!(refused.to_string().contains("without_checkpoints"), "{refused}");
        let report =
            run(&["confirm=true", "resume=true", "without_checkpoints=true"]).await.unwrap();
        assert!(report.starts_with("0 tenant(s)"), "{report}");
        assert!(matches!(verdict(&database).await, Verdict::Intact(_)));
    })
    .await
    .unwrap();
}

/// Máy chủ còn giữ khoá cũ trong bộ nhớ đệm (`ACTIVE_TTL`) khi task xoay khoá chạy xong: lần ghi sau thấy đầu chuỗi ký
/// bằng khoá nó chưa nạp, đọc lại mọi khoá và ký bằng khoá đang hoạt động — không ký bằng khoá đã nghỉ sau mốc nghỉ.
#[tokio::test]
async fn bo_ghi_giu_khoa_cu_trong_bo_nho_dem_ky_bang_khoa_moi() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        forgotten_users(&database, 1).await;
        let server = recorder(&database);
        server.handle(&happened(&database, "auth.user_updated", &user())).await.unwrap();
        let retired_at = head(&database).await.sequence;
        rotate_task(&database, false).await.unwrap();
        let fresh = head(&database).await.key_id;
        server.handle(&happened(&database, "auth.user_updated", &user())).await.unwrap();
        let last = entries(&database).await.into_iter().last().unwrap();
        assert_eq!(last.chain_key_id, fresh);
        assert_eq!(verdict(&database).await, Verdict::Intact(retired_at as u64 + 2));
    })
    .await
    .unwrap();
}

/// Bằng chứng bỏ dữ liệu riêng dòng (bản nâng cấp `u0003_unkeyed_hashes`) được ký lại khi xoay khoá: sau khi xoay, nó ký
/// bằng khoá mới và chuỗi vẫn nguyên vẹn (khoá cũ không còn được nhận).
#[tokio::test]
async fn xoay_khoa_ky_lai_bang_chung_rieng_dong() {
    use autoxide_kernel::migration::DataUpgrade as _;

    TestDatabase::run(async |test| {
        let database = database(test).await;
        let legacy = Delivered::new(
            tenant(&database),
            "auth",
            "auth.phone_verified".to_owned(),
            json!({"after": {"phone": format!("sha256:{}", autoxide_kernel::secret::sha256("+84901234567"))}}),
        )
        .actor(Actor::user(Uuid::now_v7()))
        .subject(Some(format!("auth.user:{}", Uuid::now_v7())))
        .occurred_at(Timestamp::now());
        recorder(&database).handle(&legacy).await.unwrap();
        let context = autoxide_kernel::migration::UpgradeContext::new(
            database.clone(),
            autoxide_kernel::secret::SecretKey::new(database.clone(), None),
        )
        .declared_by(&crate::chain::tests::manifest());
        crate::migration::u0003_unkeyed_hashes::UnkeyedHashes.up(&context).await.unwrap();
        let before = proofs(&database).await;
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].subject, entry_proof(legacy.id));

        rotate_task(&database, false).await.unwrap();
        let after = proofs(&database).await;
        assert_eq!(after.len(), 1);
        assert_ne!(after[0].key_id, before[0].key_id, "signed again with the new key");
        assert_eq!(verdict(&database).await, Verdict::Intact(2), "the entry and `audit.chain_key_changed`");
    })
    .await
    .unwrap();
}

/// Bỏ dữ liệu dòng băm kiểu cũ (`audit.clear_unkeyed_hashes`) chạy chen giữa các lô bàn giao, ký bằng khoá đã đọc trước
/// lượt xoay (khoá vừa nghỉ), subject đứng trước con trỏ của bàn giao: lô bàn giao cuối kiểm lại từ đầu và ký lại chúng,
/// mỗi transaction một lô có giới hạn — chuỗi nguyên vẹn, không bằng chứng nào bị bỏ lại với khoá đã nghỉ.
#[tokio::test]
async fn ban_giao_ky_lai_bang_chung_ghi_chen_truoc_con_tro() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        forgotten_users(&database, 4).await;
        let mut entries = Vec::new();
        for _ in 0..5 {
            let entry = happened(&database, "auth.user_updated", &user());
            recorder(&database).handle(&entry).await.unwrap();
            entries.push(entry.id);
        }
        let (old, fresh, _) = rotate_only(&database).await;
        let known = chain::keys_of(&tenant_keys(&database)).await.unwrap();
        let tx = all_tenants(&database).begin_write().await.unwrap();
        let locked = chain::lock_head(&tx, id()).await.unwrap();
        let step =
            hand_over_step(&tx, id(), &locked, &known[&fresh], &known, None, 2).await.unwrap();
        let (2, Step::More(mut cursor)) = step else { panic!("{step:?}") };
        tx.commit().await.unwrap();

        // Như `clear_unkeyed_hashes` giữ khoá đầu chuỗi: bỏ dữ liệu dòng, bằng chứng riêng dòng ký bằng khoá cũ.
        let retired = key(&database, old).await;
        let tx = all_tenants(&database).begin_write().await.unwrap();
        chain::lock_head(&tx, id()).await.unwrap();
        for entry in &entries {
            tx.sql(
                "UPDATE audit_entry SET before = NULL, after = NULL, details = NULL WHERE id = :id",
            )
            .bind("id", *entry)
            .execute()
            .await
            .unwrap();
        }
        remember(
            &tx,
            id(),
            &retired,
            entries.iter().map(|id| (entry_proof(*id), Timestamp::now())),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(entry_proof(entries[0]).as_str() < "auth.", "the proofs sort before the cursor");

        // Lượt bàn giao đi tiếp từ con trỏ của nó (như trong `hand_over`), không quay lại từ đầu.
        loop {
            let tx = all_tenants(&database).begin_write().await.unwrap();
            let locked = chain::lock_head(&tx, id()).await.unwrap();
            let step = hand_over_step(&tx, id(), &locked, &known[&fresh], &known, Some(&cursor), 2)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            // Transaction ghi ngắn: mỗi lô ký lại tối đa hai lần `limit` (lô của con trỏ, rồi một lô kiểm từ đầu) — không
            // ký lại cả năm bằng chứng chen vào trong một lô.
            assert!(step.0 <= 4, "{step:?}");
            match step.1 {
                Step::More(next) => cursor = next,
                Step::Done => break,
            }
        }
        let proofs = proofs(&database).await;
        assert_eq!(proofs.len(), 9);
        assert!(proofs.iter().all(|proof| proof.key_id == fresh), "{proofs:?}");
        assert!(matches!(verdict(&database).await, Verdict::Intact(_)));
    })
    .await
    .unwrap();
}

/// Xoay khoá chuỗi (bàn giao theo lô nhỏ) và bỏ dữ liệu dòng băm kiểu cũ chạy song song thật (hai task, nhiều thread):
/// xong cả hai thì không còn dòng bản cũ, không khách nào bị để nguyên, mọi bằng chứng ký bằng khoá đang hoạt động,
/// chuỗi nguyên vẹn. Thứ tự xen kẽ tuỳ lượt chạy; hai thứ tự khó nhất có test tất định riêng
/// (`ban_giao_ky_lai_bang_chung_ghi_chen_truoc_con_tro`, `u0003…::khoa_doi_giua_chung_thi_doc_lai_va_lam_lai`).
#[tokio::test(flavor = "multi_thread")]
async fn xoay_khoa_dong_thoi_voi_bo_du_lieu_dong_bam_khong_khoa() {
    use autoxide_kernel::migration::UpgradeContext;

    fn upgrade_context(database: &Database) -> UpgradeContext {
        UpgradeContext::new(
            database.clone(),
            autoxide_kernel::secret::SecretKey::new(database.clone(), None),
        )
        .declared_by(&crate::chain::tests::manifest())
    }

    TestDatabase::run(async |test| {
        let database = database(test).await;
        forgotten_users(&database, 6).await;
        for _ in 0..6 {
            let phone = format!("sha256:{}", autoxide_kernel::secret::sha256(&user()));
            let legacy = Delivered::new(
                tenant(&database),
                "auth",
                "auth.phone_verified".to_owned(),
                json!({"after": {"phone": phone}}),
            )
            .actor(Actor::user(Uuid::now_v7()))
            .subject(Some(user()))
            .occurred_at(Timestamp::now());
            recorder(&database).handle(&legacy).await.unwrap();
        }
        let clearing = {
            let database = database.clone();
            tokio::spawn(async move {
                let context = upgrade_context(&database);
                let sweep =
                    context.sweep_all_tenants(&crate::cross_tenant::SIGN_CHAIN_HEADS).unwrap();
                crate::migration::u0003_unkeyed_hashes::clear(&sweep, &context.data_keys(), 2)
                    .await
                    .unwrap()
            })
        };
        let rotating = {
            let database = database.clone();
            tokio::spawn(async move {
                rotate_only(&database).await;
                let tenant = tenant(&database);
                hand_over(&tenant, &keys(&database).for_tenant(&tenant), 2).await.unwrap()
            })
        };
        let cleared = clearing.await.unwrap();
        rotating.await.unwrap();
        assert!(cleared.skipped.is_empty(), "{cleared:?}");
        let context = upgrade_context(&database);
        let sweep = context.sweep_all_tenants(&crate::cross_tenant::SIGN_CHAIN_HEADS).unwrap();
        assert_eq!(crate::migration::u0003_unkeyed_hashes::remaining(&sweep, 2).await.unwrap(), 0);
        let active = chain::keys_of(&tenant_keys(&database))
            .await
            .unwrap()
            .into_values()
            .find(|key| !key.is_retired())
            .unwrap()
            .id();
        let proofs = proofs(&database).await;
        assert_eq!(proofs.len(), 12);
        assert!(proofs.iter().all(|proof| proof.key_id == active), "{proofs:?}");
        assert!(matches!(verdict(&database).await, Verdict::Intact(_)));
    })
    .await
    .unwrap();
}

/// Kiểm chuỗi tra bằng chứng theo từng lô dòng (chỉ subject của dòng đã bỏ dữ liệu trong lô), không nạp mọi bằng chứng
/// của khách: lô 2 dòng trên chuỗi nhiều lô có dòng của tài khoản đã xoá và dòng bỏ dữ liệu riêng (bằng chứng ở lô xa)
/// vẫn nguyên vẹn; dòng bỏ dữ liệu không có bằng chứng ở một lô sau thì bị báo đúng dòng đó.
#[tokio::test]
async fn kiem_chuoi_tra_bang_chung_theo_lo() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        forgotten_users(&database, 5).await;
        let entry = happened(&database, "auth.user_updated", &user());
        recorder(&database).handle(&entry).await.unwrap();
        let key = chain::signing_key(
            &tenant_keys(&database),
            &chain::keys_of(&tenant_keys(&database)).await.unwrap(),
        )
        .await
        .unwrap();
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql("UPDATE audit_entry SET before = NULL, after = NULL, details = NULL WHERE id = :id")
            .bind("id", entry.id)
            .execute()
            .await
            .unwrap();
        remember(&tx, id(), &key, [(entry_proof(entry.id), Timestamp::now())]).await.unwrap();
        tx.commit().await.unwrap();
        for _ in 0..3 {
            recorder(&database)
                .handle(&happened(&database, "auth.user_updated", &user()))
                .await
                .unwrap();
        }
        let rows = entries(&database).await;
        assert!(rows.len() > 6, "several batches of 2: {}", rows.len());
        let last_sequence = rows.last().and_then(|row| row.sequence).unwrap();
        let known = chain::keys_of(&tenant_keys(&database)).await.unwrap();
        let check = async || {
            crate::chain::verify_with(&all_tenants(&database).read(), id(), &known, true, 2)
                .await
                .unwrap()
        };
        assert_eq!(check().await, Verdict::Intact(last_sequence as u64));

        // Dòng cuối bỏ dữ liệu mà không có bằng chứng (lô cuối): báo đúng dòng đó.
        let last = entries(&database).await.pop().unwrap();
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql("UPDATE audit_entry SET before = NULL, after = NULL, details = NULL WHERE id = :id")
            .bind("id", last.id)
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(
            matches!(check().await, Verdict::Broken { id: Some(id), .. } if id == last.id),
            "{:?}",
            check().await
        );
    })
    .await
    .unwrap();
}
