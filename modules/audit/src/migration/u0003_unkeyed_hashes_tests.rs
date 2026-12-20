//! Test của `u0003_unkeyed_hashes`: dòng còn giá trị băm không khoá bị bỏ dữ liệu, chuỗi vẫn nguyên vẹn; tài khoản còn
//! sống không thành "đã xoá"; chuỗi đã bị sửa thì không làm gì; gộp khách chép bằng chứng riêng dòng.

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

use super::{UnkeyedHashes, holds_unkeyed};
use crate::chain::Verdict;
use crate::chain::tests::{database, manifest, recorder, verdict};
use crate::entity::{AuditEntry, ForgottenSubject};

/// Giá trị bản cũ ghi cho trường cần băm.
fn unkeyed(text: &str) -> String {
    format!("sha256:{}", autoxide_kernel::secret::sha256(text))
}

/// Ghi một event về tài khoản `user` (subject `auth.user:<id>`) với `after` cho trước, như bản cũ đã lưu.
async fn record(database: &Database, user: Uuid, after: serde_json::Value) -> Uuid {
    let event = Delivered::new(
        DatabaseRegistry::single(database.clone()).default_tenant(),
        "auth",
        "auth.phone_verified".to_owned(),
        json!({"after": after}),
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

async fn upgrade(database: &Database) -> Result<(), autoxide_kernel::error::Error> {
    let context = UpgradeContext::new(database.clone(), SecretKey::new(database.clone(), None))
        .declared_by(&manifest());
    UnkeyedHashes.up(&context).await
}

#[test]
fn nhan_dung_dang_bam_khong_khoa() {
    assert!(holds_unkeyed(&json!({"phone": unkeyed("+84901234567")}).to_string()));
    assert!(holds_unkeyed(&json!({"a": [{"b": unkeyed("x")}]}).to_string()));
    assert!(!holds_unkeyed(&json!({"phone": "sha256:abc"}).to_string()), "không đủ 43 ký tự");
    assert!(!holds_unkeyed(&json!({"note": format!("see {}", unkeyed("x"))}).to_string()));
    assert!(!holds_unkeyed(&json!({"phone": "hmac:00"}).to_string()));
    assert!(!holds_unkeyed("not json \"sha256:"));
}

/// Dòng còn số điện thoại băm không khoá: bỏ dữ liệu, có bằng chứng riêng dòng; dòng khác giữ nguyên; chuỗi nguyên vẹn
/// với đủ số dòng; chạy lại không đổi gì; tài khoản đó vẫn còn sống — event sau của nó giữ dữ liệu.
#[tokio::test]
async fn bo_du_lieu_dong_bam_khong_khoa_chuoi_van_nguyen() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let user = Uuid::now_v7();
        let legacy = record(
            &database,
            user,
            json!({"phone": unkeyed("+84901234567"), "by_administrator": false}),
        )
        .await;
        let plain =
            record(&database, user, json!({"phone": "hmac:00", "by_administrator": true})).await;
        assert_eq!(verdict(&database).await, Verdict::Intact(2));

        upgrade(&database).await.unwrap();
        let cleared = row(&database, legacy).await;
        assert_eq!((cleared.before, cleared.after, cleared.details), (None, None, None));
        assert!(row(&database, plain).await.after.is_some());
        assert_eq!(verdict(&database).await, Verdict::Intact(2));
        let proofs: Vec<(String,)> = all_tenants(&database)
            .read_latest()
            .find::<ForgottenSubject>()
            .select((ForgottenSubject::SUBJECT,))
            .all()
            .await
            .unwrap();
        assert_eq!(
            proofs,
            [(crate::forgotten::entry_proof(legacy),)],
            "no proof for the account itself"
        );

        upgrade(&database).await.unwrap();
        assert_eq!(verdict(&database).await, Verdict::Intact(2));
        let later = record(&database, user, json!({"phone": "hmac:01"})).await;
        assert!(row(&database, later).await.after.is_some(), "the account is not taken as deleted");
        assert_eq!(verdict(&database).await, Verdict::Intact(3));
    })
    .await
    .unwrap();
}

/// Chuỗi đã bị sửa: bản nâng cấp dừng, không bỏ dữ liệu dòng nào (bỏ dữ liệu kèm bằng chứng sẽ "rửa" chỗ sửa).
#[tokio::test]
async fn chuoi_bi_sua_thi_khong_bo_du_lieu() {
    TestDatabase::run(async |test| {
        let database = database(test).await;
        let user = Uuid::now_v7();
        let legacy = record(&database, user, json!({"phone": unkeyed("+84901234567")})).await;
        record(&database, user, json!({"by_administrator": true})).await;
        let tx = all_tenants(&database).begin_write().await.unwrap();
        tx.sql("UPDATE audit_entry SET after = '{\"by_administrator\":false}' WHERE after = '{\"by_administrator\":true}'")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(matches!(verdict(&database).await, Verdict::Broken { .. }));

        assert!(upgrade(&database).await.is_err());
        assert!(row(&database, legacy).await.after.is_some());
        let tenant = TenantKey::new(DEFAULT_TENANT);
        let proofs = all_tenants(&database)
            .read_latest()
            .find::<ForgottenSubject>()
            .filter(ForgottenSubject::TENANT_ID.eq(tenant))
            .count()
            .await
            .unwrap();
        assert_eq!(proofs, 0);
    })
    .await
    .unwrap();
}
