//! Test của `u0003_unkeyed_hashes`: dòng còn giá trị băm không khoá (đúng trường bản cũ băm) bị bỏ dữ liệu, chuỗi vẫn
//! nguyên vẹn; tài khoản còn sống không thành "đã xoá"; chuỗi đã bị sửa thì để nguyên; lùi bị từ chối. Tách / gộp:
//! `relocation_tests.rs`.

use autoxide_kernel::database::Database;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::event::{Actor, Delivered, EventHandler as _};
use autoxide_kernel::migration::{DataUpgrade as _, UpgradeContext};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::tenancy::{DEFAULT_TENANT, DatabaseRegistry};
use autoxide_testkit::{TestDatabase, all_tenants};
use serde_json::json;
use uuid::Uuid;

use super::{UnkeyedHashes, clear, holds_legacy, remaining};
use crate::chain::Verdict;
use crate::chain::tests::{database, manifest, recorder, verdict};
use crate::entity::{AuditEntry, ForgottenSubject};

/// Giá trị bản cũ ghi cho trường cần băm.
fn unkeyed(text: &str) -> String {
    format!("sha256:{}", autoxide_kernel::secret::sha256(text))
}

/// Ghi event `action` về tài khoản `user` (subject `auth.user:<id>`) với payload cho trước, như bản cũ đã lưu.
async fn record(
    database: &Database,
    action: &'static str,
    user: Uuid,
    payload: serde_json::Value,
) -> Uuid {
    let module = action.split('.').next().unwrap_or_default();
    let event = Delivered::new(
        DatabaseRegistry::single(database.clone()).default_tenant(),
        module,
        action.to_owned(),
        payload,
    )
    .actor(Actor::user(user))
    .subject(Some(format!("auth.user:{user}")))
    .occurred_at(Timestamp::now());
    recorder(database).handle(&event).await.unwrap();
    event.id
}

async fn row(database: &Database, id: Uuid) -> AuditEntry {
    all_tenants(database)
        .read_latest()
        .find::<AuditEntry>()
        .filter(AuditEntry::ID.eq(id))
        .one()
        .await
        .unwrap()
        .unwrap()
}

fn context(database: &Database) -> UpgradeContext {
    UpgradeContext::new(database.clone(), SecretKey::new(database.clone(), None))
        .declared_by(&manifest())
}

async fn proofs(database: &Database) -> Vec<String> {
    let mut found: Vec<String> = all_tenants(database)
        .read_latest()
        .find::<ForgottenSubject>()
        .filter(ForgottenSubject::TENANT_ID.eq(TenantKey::new(DEFAULT_TENANT)))
        .select((ForgottenSubject::SUBJECT,))
        .all()
        .await
        .unwrap()
        .into_iter()
        .map(|(subject,)| subject)
        .collect();
    found.sort();
    found
}

/// Chỉ đúng trường bản cũ băm của đúng event: `before` / `after` / phần còn lại (`details`); chuỗi cùng dạng ở trường
/// khác hay event khác (ô chữ tự do) không tính.
#[test]
fn nhan_dung_truong_ban_cu_bam() {
    let phone = |value: String| json!({"phone": value}).to_string();
    let legacy = unkeyed("+84901234567");
    assert!(holds_legacy("auth.phone_verified", None, Some(&phone(legacy.clone())), None));
    assert!(holds_legacy("auth.phone_removed", Some(&phone(legacy.clone())), None, None));
    let bounced = json!({"to": legacy}).to_string();
    assert!(holds_legacy("mail.delivery_failed", None, None, Some(&bounced)));
    assert!(
        !holds_legacy("auth.phone_removed", None, Some(&phone(legacy.clone())), None),
        "only `before.phone`"
    );
    assert!(!holds_legacy("notes.note_updated", None, Some(&phone(legacy.clone())), None));
    let note = json!({"note": legacy}).to_string();
    assert!(!holds_legacy("auth.phone_verified", None, Some(&note), None));
    assert!(!holds_legacy(
        "auth.phone_verified",
        None,
        Some(&phone("sha256:abc".to_owned())),
        None
    ));
    assert!(!holds_legacy("auth.phone_verified", None, Some(&phone("hmac:00".to_owned())), None));
    assert!(!holds_legacy("auth.phone_verified", None, Some("not json"), None));
    let email = json!({"email": legacy}).to_string();
    assert!(holds_legacy("auth.invitation_created", None, Some(&email), None));
    assert!(holds_legacy("auth.invitation_revoked", Some(&email), None, None));
    assert!(holds_legacy("auth.invitation_revoked", None, Some(&email), None));
    assert!(
        !holds_legacy("auth.invitation_created", Some(&email), None, None),
        "only `after.email`"
    );
}

/// Dòng còn giá trị băm không khoá (ở `after`, `before`, `details`): bỏ dữ liệu, có bằng chứng riêng dòng; dòng khác (kể
/// cả ô chữ tự do có chuỗi cùng dạng) giữ nguyên; chuỗi nguyên vẹn với đủ số dòng; chạy lại không đổi gì; tài khoản đó
/// vẫn còn sống — event sau của nó giữ dữ liệu; lùi bị từ chối.
#[tokio::test]
async fn bo_du_lieu_dong_bam_khong_khoa_chuoi_van_nguyen() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let user = Uuid::now_v7();
        let phone = unkeyed("+84901234567");
        let verified = record(
            &database,
            "auth.phone_verified",
            user,
            json!({"after": {"phone": phone, "by_administrator": false}}),
        )
        .await;
        let removed = record(
            &database,
            "auth.phone_removed",
            user,
            json!({"before": {"phone": phone}, "after": {"reason": "user"}}),
        )
        .await;
        let bounced = record(
            &database,
            "mail.delivery_failed",
            user,
            json!({"to": unkeyed("a@example.com"), "code": 550}),
        )
        .await;
        let keyed =
            record(&database, "auth.phone_verified", user, json!({"after": {"phone": "hmac:00"}}))
                .await;
        let typed = record(
            &database,
            "notes.note_updated",
            user,
            json!({"after": {"body": unkeyed("anything")}}),
        )
        .await;
        assert_eq!(verdict(&database).await, Verdict::Intact(5));

        UnkeyedHashes.up(&context(&database)).await.unwrap();
        for id in [verified, removed, bounced] {
            let cleared = row(&database, id).await;
            assert_eq!((cleared.before, cleared.after, cleared.details), (None, None, None));
        }
        assert!(row(&database, keyed).await.after.is_some());
        assert!(row(&database, typed).await.after.is_some());
        assert_eq!(verdict(&database).await, Verdict::Intact(5));
        let mut expected: Vec<String> =
            [verified, removed, bounced].map(crate::forgotten::entry_proof).to_vec();
        expected.sort();
        assert_eq!(proofs(&database).await, expected, "no proof for the account itself");

        UnkeyedHashes.up(&context(&database)).await.unwrap();
        assert_eq!(proofs(&database).await, expected);
        assert_eq!(verdict(&database).await, Verdict::Intact(5));
        let later =
            record(&database, "auth.phone_verified", user, json!({"after": {"phone": "hmac:01"}}))
                .await;
        assert!(row(&database, later).await.after.is_some(), "the account is not taken as deleted");
        assert_eq!(verdict(&database).await, Verdict::Intact(6));
        assert!(UnkeyedHashes.down(&context(&database)).await.is_err());
    })
    .await
    .unwrap();
}

/// Chuỗi đã bị sửa: bản nâng cấp để nguyên khách đó (bỏ dữ liệu kèm bằng chứng sẽ "rửa" chỗ sửa) mà không chặn lượt
/// nâng cấp; không có dòng bản cũ nào bị bỏ thì lùi được.
#[tokio::test]
async fn chuoi_bi_sua_thi_de_nguyen() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let user = Uuid::now_v7();
        let legacy = record(
            &database,
            "auth.phone_verified",
            user,
            json!({"after": {"phone": unkeyed("+84901234567")}}),
        )
        .await;
        record(
            &database,
            "auth.phone_verified",
            user,
            json!({"after": {"by_administrator": true}}),
        )
        .await;
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql(
            "UPDATE audit_entry SET after = '{\"by_administrator\":false}' \
             WHERE after = '{\"by_administrator\":true}'",
        )
        .execute()
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert!(matches!(verdict(&database).await, Verdict::Broken { .. }));

        UnkeyedHashes.up(&context(&database)).await.unwrap();
        assert!(row(&database, legacy).await.after.is_some());
        assert!(proofs(&database).await.is_empty());
        UnkeyedHashes.down(&context(&database)).await.unwrap();
    })
    .await
    .unwrap();
}

/// Theo lô keyset (`id`): lô 2 dòng ứng viên, 5 dòng bản cũ xen dòng ứng viên không phải bản cũ (lô đầu không có dòng
/// bản cũ nào): mọi dòng bản cũ được bỏ dữ liệu, không dừng ở lô đầu hay lô rỗng; đếm còn lại cũng theo lô.
#[tokio::test]
async fn bo_du_lieu_theo_lo_vuot_mot_lo() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let user = Uuid::now_v7();
        let mut legacy = Vec::new();
        // Bản cũ (L) và ứng viên lọc thô nhưng không phải bản cũ (N, chuỗi cùng dạng ở trường khác): lô đầu toàn N
        // (lọc trước không dừng ở đó), có lô xen: N N | L L | N L | L L.
        for kind in ["N", "N", "L", "L", "N", "L", "L", "L"] {
            let field = if kind == "L" { "phone" } else { "note" };
            let id = record(
                &database,
                "auth.phone_verified",
                user,
                json!({"after": {field: unkeyed(&Uuid::now_v7().to_string())}}),
            )
            .await;
            if kind == "L" {
                legacy.push(id);
            }
        }
        let context = context(&database);
        let sweep = context.sweep_all_tenants(&crate::cross_tenant::SIGN_CHAIN_HEADS).unwrap();
        assert_eq!(remaining(&sweep, 2).await.unwrap(), 5);
        let cleared = clear(&sweep, &context.data_keys(), 2).await.unwrap();
        assert_eq!((cleared.rows, cleared.skipped.len()), (5, 0));
        assert_eq!(remaining(&sweep, 2).await.unwrap(), 0);
        let mut expected: Vec<String> =
            legacy.iter().copied().map(crate::forgotten::entry_proof).collect();
        expected.sort();
        assert_eq!(proofs(&database).await, expected);
        assert_eq!(verdict(&database).await, Verdict::Intact(8));
    })
    .await
    .unwrap();
}

/// Đọc khoá chuỗi cho test: `stale` cho `stale_reads` lần đọc đầu (bản đọc trước lượt xoay khoá), sau đó đọc kho.
struct Reads<'a> {
    stale: super::Keys,
    stale_reads: usize,
    store: &'a autoxide_kernel::unstable::security::DataKeysOn,
    reads: usize,
}

#[autoxide_kernel::async_trait]
impl super::ReadKeys for Reads<'_> {
    async fn read(&mut self) -> Result<super::Keys, autoxide_kernel::error::Error> {
        self.reads += 1;
        if self.reads <= self.stale_reads {
            return Ok(self.stale.clone());
        }
        super::chain_keys(self.store).await
    }
}

/// Task xoay khoá chuỗi chạy trọn giữa lúc bước bỏ dữ liệu đọc khoá và lúc nó khoá đầu chuỗi: kiểm chuỗi bằng danh sách
/// khoá cũ thấy dòng bàn giao ký bằng khoá lạ (như chuỗi hỏng); danh sách khoá đã đổi nên đọc lại và làm lại — xong,
/// không để nguyên khách. Danh sách khoá không đổi (đọc lại vẫn bản cũ) thì là hỏng thật: dừng sau một lần, không lặp.
#[tokio::test]
async fn khoa_doi_giua_chung_thi_doc_lai_va_lam_lai() {
    use autoxide_kernel::tenancy::TenantId;

    TestDatabase::run(async |test| {
        let database = database(test).await;
        let user = Uuid::now_v7();
        let legacy = record(
            &database,
            "auth.phone_verified",
            user,
            json!({"after": {"phone": unkeyed("+84901234567")}}),
        )
        .await;
        let context = context(&database);
        let sweep = context.sweep_all_tenants(&crate::cross_tenant::SIGN_CHAIN_HEADS).unwrap();
        let data_keys = context.data_keys();
        let keys = data_keys.in_sweep(&sweep, TenantId::from_uuid(DEFAULT_TENANT.as_uuid()));
        let stale = super::chain_keys(&keys).await.unwrap();
        let tenant = DatabaseRegistry::single(database.clone()).default_tenant();
        crate::rotation::rotate(&tenant, &context.data_keys().for_tenant(&tenant), false)
            .await
            .unwrap();
        let id = TenantKey::new(DEFAULT_TENANT);

        // Đọc lại vẫn bản cũ: hỏng thật, không làm lại mãi.
        let mut reads =
            Reads { stale: stale.clone(), stale_reads: usize::MAX, store: &keys, reads: 0 };
        let refused = super::clear_tenant_with(&sweep, id, 2, &mut reads).await.unwrap();
        assert!(refused.is_err(), "{refused:?}");
        assert_eq!(reads.reads, 2, "one read, one check that the keys changed");
        assert!(row(&database, legacy).await.after.is_some());

        // Lần đọc đầu là bản cũ, sau đó bản mới: làm lại và xong.
        let mut reads = Reads { stale, stale_reads: 1, store: &keys, reads: 0 };
        let done = super::clear_tenant_with(&sweep, id, 2, &mut reads).await.unwrap();
        assert_eq!(done, Ok(1));
        assert_eq!(reads.reads, 3, "stale read, check, read again");
        assert_eq!(row(&database, legacy).await.after, None);
        assert!(matches!(verdict(&database).await, Verdict::Intact(_)));
    })
    .await
    .unwrap();
}

/// Khoá chuỗi đọc lần lẻ là bản trước lượt xoay, lần chẵn là bản hiện tại: như mỗi lần làm lại lại có một lượt xoay khoá
/// trọn vẹn chen vào.
struct Rotating<'a> {
    stale: super::Keys,
    store: &'a autoxide_kernel::unstable::security::DataKeysOn,
    reads: u32,
}

#[autoxide_kernel::async_trait]
impl super::ReadKeys for Rotating<'_> {
    async fn read(&mut self) -> Result<super::Keys, autoxide_kernel::error::Error> {
        self.reads += 1;
        if self.reads % 2 == 1 {
            return Ok(self.stale.clone());
        }
        super::chain_keys(self.store).await
    }
}

/// Khoá chuỗi cứ đổi trong lúc bỏ dữ liệu (xoay khoá liên tiếp): làm lại tới trần rồi báo "còn việc" — lý do riêng,
/// không phải chuỗi hỏng (doctor / task không báo nhầm), không đổi dữ liệu nào; khoá đứng yên thì chạy lại là xong.
#[tokio::test]
async fn khoa_doi_lien_tiep_thi_bao_con_viec() {
    use autoxide_kernel::tenancy::TenantId;

    TestDatabase::run(async |test| {
        let database = database(test).await;
        let legacy = record(
            &database,
            "auth.phone_verified",
            Uuid::now_v7(),
            json!({"after": {"phone": unkeyed("+84901234567")}}),
        )
        .await;
        let context = context(&database);
        let sweep = context.sweep_all_tenants(&crate::cross_tenant::SIGN_CHAIN_HEADS).unwrap();
        let data_keys = context.data_keys();
        let keys = data_keys.in_sweep(&sweep, TenantId::from_uuid(DEFAULT_TENANT.as_uuid()));
        let stale = super::chain_keys(&keys).await.unwrap();
        let tenant = DatabaseRegistry::single(database.clone()).default_tenant();
        crate::rotation::rotate(&tenant, &context.data_keys().for_tenant(&tenant), false)
            .await
            .unwrap();
        let id = TenantKey::new(DEFAULT_TENANT);

        let mut reads = Rotating { stale, store: &keys, reads: 0 };
        let pending = super::clear_tenant_with(&sweep, id, 2, &mut reads).await.unwrap();
        assert_eq!(pending, Err(super::KEYS_KEPT_CHANGING));
        assert_eq!(
            reads.reads,
            2 * super::KEY_ROUNDS,
            "a read and a check per round, up to the cap"
        );
        assert!(row(&database, legacy).await.after.is_some(), "nothing changed");

        let cleared = clear(&sweep, &context.data_keys(), 2).await.unwrap();
        assert_eq!((cleared.rows, cleared.skipped.len(), cleared.pending.len()), (1, 0, 0));
    })
    .await
    .unwrap();
}

/// Kết quả từng khách vào đúng chỗ: số dòng cộng dồn; khoá cứ đổi → `pending` (còn việc), không vào `skipped` (chuỗi
/// hỏng); lý do khác → `skipped`.
#[test]
fn ket_qua_tung_khach_vao_dung_cho() {
    let (a, b, c) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    let mut cleared = super::Cleared::default();
    cleared.record(a, Ok(2));
    cleared.record(b, Err(super::KEYS_KEPT_CHANGING));
    cleared.record(c, Err(crate::chain::KEY_TAMPERED));
    assert_eq!(cleared.rows, 2);
    assert_eq!(cleared.pending, [b]);
    assert_eq!(cleared.skipped, [(c, crate::chain::KEY_TAMPERED)]);
}
