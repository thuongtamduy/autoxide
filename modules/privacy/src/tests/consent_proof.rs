//! Bằng chứng kèm sổ đồng ý sau khi người đó bị xoá: lần rút bỏ ngay, lần đồng ý giữ có hạn rồi bỏ, dòng sổ ở lại.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::event::{Delivered, EventHandler as _};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ADA, BOB, app, erase_subject, purpose, rest};
use crate::entity::Consent;

/// Sổ đồng ý của `id`, cũ trước.
async fn ledger(app: &TestApp, id: Uuid) -> Vec<Consent> {
    let sweep = autoxide_testkit::all_tenants(app.database());
    let read = sweep.read_latest();
    read.find::<Consent>()
        .filter(Consent::USER_ID.eq(id))
        .order_asc(Consent::ID)
        .all()
        .await
        .unwrap()
}

/// Người giám hộ đồng ý rồi rút thay `id` (trẻ 5 tuổi), nhân sự ghi kèm bằng chứng.
async fn guardian_answers(app: &TestApp, id: Uuid, purpose: &str) {
    let year = Timestamp::now().to_rfc3339()[..4].parse::<i32>().unwrap() - 5;
    let body = json!({"birth_date": format!("{year}-01-01")});
    let (status, body) =
        rest(app, "PUT", &format!("/subjects/{id}/birth-date"), "dpo", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for granted in [true, false] {
        let body = json!({
            "granted": granted, "notice_version": 1, "channel": "paper", "evidence": "ID card seen",
            "guardian": {"relation": "parent", "name": "Mother of A"},
        });
        let uri = format!("/subjects/{id}/consents/{purpose}");
        let (status, body) = rest(app, "PUT", &uri, "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

/// Sau khi xoá: lần đồng ý còn tên và bằng chứng, có hạn khoảng ba năm; lần rút không còn; hết hạn thì bỏ nốt.
async fn assert_limited(app: &TestApp, id: Uuid) {
    let rows = ledger(app, id).await;
    let kept = |row: &Consent| (row.guardian_name.is_some(), row.evidence.is_some());
    assert_eq!(rows.iter().map(kept).collect::<Vec<_>>(), [(true, true), (false, false)]);
    let until = rows[0].proof_until.expect("có hạn");
    let now = Timestamp::now();
    assert!(until > now + Duration::from_days(3 * 365), "{until:?}");
    assert!(until < now + Duration::from_days(3 * 366 + 1), "{until:?}");
    assert_eq!(rows[1].proof_until, None);

    let sweep = autoxide_testkit::all_tenants(app.database());
    assert_eq!(crate::consent_proof::purge(&sweep).await.unwrap(), 0, "chưa tới hạn");
    let transaction = sweep.begin_write().await.unwrap();
    transaction
        .update::<Consent>()
        .set(Consent::PROOF_UNTIL, Some(now - Duration::from_mins(1)))
        .filter(Consent::ID.eq(rows[0].id))
        .exec()
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    assert_eq!(crate::consent_proof::purge(&sweep).await.unwrap(), 1);
    let rows = ledger(app, id).await;
    assert_eq!(rows.iter().map(kept).collect::<Vec<_>>(), [(false, false), (false, false)]);
    // Dòng sổ còn nguyên phần chứng minh "đã đồng ý, bản nào, lúc nào".
    assert!(rows[0].granted && !rows[1].granted);
    assert_eq!(rows[0].guardian_relation.as_deref(), Some("parent"));
}

#[tokio::test]
async fn xoa_chu_the_khong_tai_khoan() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        let resolve = async |value: &str| {
            let body = json!({"kind": "email", "value": value});
            let (_, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
            found["data"]["id"].as_str().unwrap().parse::<Uuid>().unwrap()
        };
        let (child, other) = (resolve("a@example.com").await, resolve("b@example.com").await);
        guardian_answers(&app, child, &purpose).await;
        guardian_answers(&app, other, &purpose).await;
        let (status, body) = erase_subject(&app, "dpo", child).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        assert_limited(&app, child).await;
        // Người khác không bị đụng.
        assert!(ledger(&app, other).await.iter().all(|row| row.guardian_name.is_some()
            && row.evidence.is_some()
            && row.proof_until.is_none()));
    })
    .await
    .unwrap();
}

/// Tài khoản bị xoá, kể cả khi module đang tắt (chế độ nghỉ); event tới lần nữa không kéo dài hạn.
#[tokio::test]
async fn xoa_tai_khoan_ke_ca_khi_module_tat() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        for user in [ADA, BOB] {
            let body = json!({"kind": "user", "value": Uuid::from_u128(user).to_string()});
            rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
            guardian_answers(&app, Uuid::from_u128(user), &purpose).await;
        }
        let deleted = Delivered::new(
            app.default_tenant(),
            "auth",
            autoxide_kernel::privacy::USER_DELETED.to_owned(),
            json!({"before": {"id": Uuid::from_u128(ADA)}}),
        );
        crate::service::DormantPrivacy.handle(&deleted).await.unwrap();
        let first = ledger(&app, Uuid::from_u128(ADA)).await[0].proof_until;
        crate::service::DormantPrivacy.handle(&deleted).await.unwrap();
        assert_eq!(ledger(&app, Uuid::from_u128(ADA)).await[0].proof_until, first);
        assert_limited(&app, Uuid::from_u128(ADA)).await;
        assert!(ledger(&app, Uuid::from_u128(BOB)).await[0].proof_until.is_none());
    })
    .await
    .unwrap();
}

/// Người đã xoá trước khi có hạn giữ: bước dữ liệu của migration đặt hạn cho họ, không đụng người còn dữ liệu.
#[tokio::test]
async fn nang_cap_dat_han_cho_nguoi_da_xoa() {
    use autoxide_kernel::unstable::db::SqlQueries as _;
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        let body = json!({"kind": "email", "value": "a@example.com"});
        let (_, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        let gone: Uuid = found["data"]["id"].as_str().unwrap().parse().unwrap();
        let body = json!({"kind": "user", "value": Uuid::from_u128(ADA).to_string()});
        rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
        for id in [gone, Uuid::from_u128(ADA)] {
            guardian_answers(&app, id, &purpose).await;
        }
        erase_subject(&app, "dpo", gone).await;
        let migrator = app.modules().migrator().unwrap();
        let back = async |sql: &str| {
            let transaction =
                autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
            transaction.sql(sql).execute().await.unwrap();
            transaction.commit().await.unwrap();
        };
        // Như dữ liệu của bản trước: lần rút của người đã xoá còn đủ phần kèm; cùng ID ấy ở khách khác vẫn còn tài khoản.
        back("UPDATE privacy_consent SET proof_until = NULL").await;
        back(
            "UPDATE privacy_consent SET guardian_name = 'Mother of A', evidence = 'ID card seen' \
             WHERE granted = FALSE",
        )
        .await;
        let elsewhere = Uuid::now_v7();
        let copy = ledger(&app, gone).await[0].clone();
        let transaction =
            autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        let tenant_id = autoxide_kernel::db::TenantKey::new(
            autoxide_kernel::tenancy::TenantId::from_uuid(elsewhere),
        );
        transaction.insert(Consent { id: Uuid::now_v7(), tenant_id, ..copy }).exec().await.unwrap();
        transaction.commit().await.unwrap();

        // Lùi tới trước `m0018_consent_proof`, qua cả các migration thêm sau nó.
        let steps = crate::migration::all()
            .iter()
            .rev()
            .position(|migration| migration.name() == "m0018_consent_proof")
            .unwrap()
            + 1;
        migrator.down(app.database(), "privacy", u32::try_from(steps).unwrap()).await.unwrap();
        migrator.up(app.database()).await.unwrap();
        let rows = ledger(&app, gone).await;
        let state = |row: &Consent| {
            (
                row.granted,
                row.evidence.is_some(),
                row.guardian_name.is_some(),
                row.proof_until.is_some(),
            )
        };
        for row in &rows {
            let expected = match (row.tenant_id == tenant_id, row.granted) {
                (true, _) => (true, true, true, false),
                (false, true) => (true, true, true, true),
                (false, false) => (false, false, false, false),
            };
            assert_eq!(state(row), expected);
        }
        assert_eq!(rows.len(), 3);
        assert!(
            ledger(&app, Uuid::from_u128(ADA)).await.iter().all(|row| row.proof_until.is_none())
        );
    })
    .await
    .unwrap();
}

/// Bản xuất dữ liệu cá nhân: đủ lý do, căn cứ, địa chỉ của chính người đó; phần nói về người khác bị bỏ và được nêu tên.
#[tokio::test]
async fn ban_xuat_du_truong_khong_lo_nguoi_khac() {
    TestDatabase::run(async |test| {
        let app = app(test).await;
        let purpose = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        let resolve = async |value: &str| {
            let body = json!({"kind": "email", "value": value});
            let (_, found) = rest(&app, "POST", "/subjects/resolve", "dpo", Some(body)).await;
            found["data"]["id"].as_str().unwrap().to_owned()
        };
        let export = async |id: &str| {
            let body = json!({"skip_modules": true});
            let uri = format!("/subjects/{id}/export");
            let (status, found) = rest(&app, "POST", &uri, "dpo", Some(body)).await;
            assert_eq!(status, StatusCode::OK, "{found}");
            found["data"].clone()
        };

        // Người thành niên, tự gửi, địa chỉ của chính họ; yêu cầu được gia hạn rồi bị từ chối có căn cứ.
        let adult = resolve("adult@example.com").await;
        let body = json!({"granted": true, "notice_version": 1, "channel": "paper", "evidence": "form 12"});
        rest(&app, "PUT", &format!("/subjects/{adult}/consents/{purpose}"), "dpo", Some(body)).await;
        let body = json!({"user_id": adult, "kind": "delete", "channel": "paper", "contact_email": "adult@example.com"});
        let (status, made) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let request = made["data"]["id"].as_str().unwrap();
        let extend = json!({"days": 5, "reason": "Archive on tape"});
        rest(&app, "POST", &format!("/requests/{request}/extend"), "dpo", Some(extend)).await;
        let close = json!({"outcome": "rejected", "resolution": "Kept by law", "refusal_basis": "legal_obligation"});
        let (status, body) =
            rest(&app, "POST", &format!("/requests/{request}/close"), "dpo", Some(close)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let found = export(&adult).await;
        let row = &found["requests"][0];
        for (field, value) in [
            ("contact_email", "adult@example.com"),
            ("extension_reason", "Archive on tape"),
            ("refusal_basis", "legal_obligation"),
        ] {
            assert_eq!(row[field], value, "{field}: {row}");
        }
        assert_eq!((&row["left_out"], &row["lift_reason"]), (&json!([]), &Value::Null), "{row}");
        assert_eq!(found["consents"][0]["evidence"], "form 12", "{found}");

        // Trẻ em: tên người giám hộ có, địa chỉ và giấy tờ của họ thì không.
        let child = resolve("child@example.com").await;
        guardian_answers(&app, child.parse().unwrap(), &purpose).await;
        let body = json!({
            "user_id": child, "kind": "access", "channel": "paper", "contact_email": "mother@example.com",
            "guardian": {"relation": "parent", "name": "Mother of A"},
        });
        let (status, made) = rest(&app, "POST", "/requests", "dpo", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let request = made["data"]["id"].as_str().unwrap();
        let confirm = json!({"reason": "Showed ID card 0123"});
        let uri = format!("/requests/{request}/contact/confirm");
        let (status, body) = rest(&app, "POST", &uri, "dpo", Some(confirm)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let found = export(&child).await;
        let row = &found["requests"][0];
        assert_eq!(row["guardian_name"], "Mother of A", "{row}");
        assert_eq!(row["left_out"], json!(["contact_email", "contact_confirm_reason"]), "{row}");
        let text = found.to_string();
        // Chỉ tìm chữ mà UUID hay thời điểm trong bản xuất không thể tình cờ chứa: vài chữ số thì có.
        for secret in ["mother@example.com", "ID card"] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
    })
    .await
    .unwrap();
}

/// Module `auth` giả: chỉ Ada còn tài khoản.
struct Accounts;

#[autoxide_kernel::async_trait]
impl autoxide_kernel::unstable::resource::ResourceResolver for Accounts {
    async fn resolve(
        &self,
        _: &autoxide_kernel::tenancy::TenantContext,
        id: &str,
    ) -> Result<Option<autoxide_kernel::unstable::resource::Resource>, autoxide_kernel::error::Error>
    {
        Ok((id == Uuid::from_u128(ADA).to_string())
            .then(|| autoxide_kernel::unstable::resource::Resource::new("Ada")))
    }
}

#[cfg(test)]
impl autoxide_kernel::module::Module for Accounts {
    fn manifest(&self) -> autoxide_kernel::module::Manifest {
        autoxide_kernel::module::Manifest::new("auth", "")
    }

    fn start(
        &mut self,
        context: &mut autoxide_kernel::module::StartContext<'_>,
    ) -> Result<(), autoxide_kernel::error::Error> {
        context.resource_type("auth.user", std::sync::Arc::new(Accounts))
    }
}

/// Nhân sự không ghi thêm được câu trả lời (kèm giấy tờ) cho ID của tài khoản đã xoá: không gì đặt hạn cho dòng đó nữa.
#[tokio::test]
async fn khong_ghi_cho_tai_khoan_da_xoa() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .user("dpo", super::DPO, &super::ALL)
            .module(Accounts)
            .module(crate::module())
            .build()
            .await
            .unwrap();
        let purpose = purpose(&app, "newsletter").await["id"].as_str().unwrap().to_owned();
        let body = json!({"granted": true, "notice_version": 1, "channel": "paper", "evidence": "form 12"});
        for (user, expected) in [(ADA, StatusCode::OK), (BOB, StatusCode::NOT_FOUND)] {
            let uri = format!("/users/{}/consents/{purpose}", Uuid::from_u128(user));
            let (status, answer) = rest(&app, "PUT", &uri, "dpo", Some(body.clone())).await;
            assert_eq!(status, expected, "{answer}");
        }
        assert!(ledger(&app, Uuid::from_u128(BOB)).await.is_empty());
    })
    .await
    .unwrap();
}
