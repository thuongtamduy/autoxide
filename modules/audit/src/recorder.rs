//! Ghi audit log: nhận MỌI event của mọi module và thêm một dòng cho mỗi event.
//!
//! Event mang `{"before": …, "after": …}` thì hai phần đó vào cột `before` / `after`;
//! phần còn lại (nếu có) vào `details`. Event bị giao lại (giao ít nhất một lần) thì
//! dòng đã có — bỏ qua, không lỗi. Mỗi dòng nối vào chuỗi băm (`crate::chain`).

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::deleted_user;
use autoxide_kernel::time::{TimeUnit, Timestamp};
use serde_json::Value;

use autoxide_kernel::unstable::security::DataKeys;

use crate::chain;
use crate::entity::AuditEntry;

/// Ghi audit log. Không giữ database: dòng ghi vào database của khách mang event (bước 33).
pub(crate) struct Recorder {
    /// Khoá chuỗi của mọi khách (bước 71 G16).
    pub keys: DataKeys,
}

#[autoxide_kernel::async_trait]
impl EventHandler for Recorder {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let (before, after, details) = split(&redacted(event));
        let details = with_access(details, event.actor.access);
        let payload_hash =
            chain::payload_hash(before.as_deref(), after.as_deref(), details.as_deref());
        // Lưu và băm ở độ chính xác micro giây — độ chính xác của cả hai database.
        let tenant = TenantKey::new(event.tenant.id());
        let row = AuditEntry {
            id: event.id,
            tenant_id: tenant,
            module: event.module.to_owned(),
            action: event.name.clone(),
            actor_user_id: event.actor.user_id,
            actor_api_key_id: event.actor.api_key_id,
            actor_kind: Some(event.actor.kind().to_owned()),
            subject: event.subject.clone(),
            // Bản ghi không thuộc nút nào (hay event cấp khách) thuộc nút gốc — cách module đọc bản ghi coi `org_id`
            // trống. Nút gốc có id bằng id khách.
            org_id: Some(
                event
                    .org_id()
                    .unwrap_or_else(|| autoxide_kernel::tenancy::root_of(event.tenant.id()))
                    .as_uuid(),
            ),
            before,
            after,
            details,
            occurred_at: event.occurred_at.truncate_to(TimeUnit::Microsecond),
            recorded_at: Timestamp::now(),
            sequence: None,
            payload_hash: Some(payload_hash),
            chain_hash: None,
            chain_key_id: None,
        };
        // Khoá chuỗi lấy trước transaction: không gọi nhà cung cấp khoá khi đang giữ transaction ghi. Đầu chuỗi
        // thường ký bằng chính khoá đang hoạt động; ký bằng khoá khác (vừa xoay khoá) thì đọc mọi khoá rồi chạy lại.
        let keys = self.keys.for_tenant(&event.tenant);
        let key = chain::active_key(&keys, tenant).await?;
        let mut known: chain::ChainKeys = [(key.id(), key.clone())].into_iter().collect();
        if !self.append(event, row.clone(), &key, &known).await? {
            known = chain::keys_of(&keys, tenant).await?;
            if !self.append(event, row.clone(), &key, &known).await? {
                return Err(chain::head_refused(chain::HeadState::UnknownKey));
            }
        }
        if deleted_user(event).is_some() {
            self.forget(event).await?;
        }
        Ok(())
    }
}

impl Recorder {
    /// Nối `row` vào chuỗi của khách mang `event`: khoá đầu chuỗi, kiểm chữ ký của nó, thêm dòng, dời đầu chuỗi — một
    /// transaction; deadlock / bận thì chạy lại. `false`: đầu chuỗi ký bằng khoá không có trong `known` (chưa ghi gì).
    async fn append(
        &self,
        event: &Delivered,
        row: AuditEntry,
        key: &autoxide_kernel::unstable::security::DataKey,
        known: &chain::ChainKeys,
    ) -> Result<bool, Error> {
        let tenant = row.tenant_id;
        let (row, db) = (&row, event.tenant.db());
        db.write_with_retry(move || async move {
            let transaction = db.begin_write().await?;
            let head = chain::lock_head(&transaction, tenant).await?;
            // Kiểm SAU khi khoá: hai lần giao cùng một event không cùng qua được.
            if transaction.find::<AuditEntry>().filter(AuditEntry::ID.eq(row.id)).exists().await? {
                // Đã ghi ở lần giao trước: đúng như mong muốn.
                return Ok(true);
            }
            // Event về một tài khoản đã bị xoá tới SAU event xoá (giao lại, thử lại theo từng bên nhận — không có thứ
            // tự): bước xoá dữ liệu đã chạy rồi, nên dòng này ghi sẵn như đã xoá — chỉ giữ ai làm gì lúc nào. Khoá đầu
            // chuỗi đang giữ, nên không chen được giữa lúc đó và lúc ghi event xoá.
            // Chỉ event về một tài khoản (subject `auth.user:<id>`, như event xoá) mới cần tra; câu tra đi theo index
            // `(tenant_id, action, id)` — số dòng là số tài khoản đã xoá của khách, không phải số dòng của tài khoản.
            let erased = deleted_user(event).is_none()
                && row.subject.as_deref().is_some_and(|subject| subject.starts_with(USER_SUBJECT))
                && transaction
                    .find::<AuditEntry>()
                    .filter(AuditEntry::SUBJECT.eq(row.subject.clone()))
                    .filter(
                        AuditEntry::ACTION.eq(autoxide_kernel::privacy::USER_DELETED.to_owned()),
                    )
                    .exists()
                    .await?;
            let row = &if erased {
                AuditEntry { before: None, after: None, details: None, ..row.clone() }
            } else {
                row.clone()
            };
            match chain::head_state(&head, tenant, known) {
                chain::HeadState::Signed(_) => {}
                chain::HeadState::UnknownKey => return Ok(false),
                // Đầu chuỗi chưa ký hay ký sai: không nối, không ký lại (ký lại là "rửa" chuỗi đã bị sửa).
                state => return Err(chain::head_refused(state)),
            }
            let linked = chain::link(key, tenant, &head, row);
            let (sequence, hash) = (
                linked.sequence.unwrap_or_default(),
                linked.chain_hash.clone().unwrap_or_default(),
            );
            transaction.insert(linked).exec().await?;
            chain::advance(&transaction, tenant, key, known, &head, sequence, &hash).await?;
            transaction.commit().await?;
            Ok(true)
        })
        .await
    }

    /// Tài khoản bị xoá: bỏ phần dữ liệu (`before`, `after`, `details` — có email, tên) của
    /// mọi dòng cùng `subject` với event xoá (các event về chính tài khoản đó), chỉ giữ ai
    /// làm gì lúc nào. Chạy lại vô hại. `payload_hash` giữ nguyên nên chuỗi băm
    /// vẫn kiểm được.
    async fn forget(&self, event: &Delivered) -> Result<(), Error> {
        let Some(subject) = &event.subject else {
            return Ok(());
        };
        let transaction = event.tenant.db().begin_write().await?;
        let cleared = transaction
            .update::<AuditEntry>()
            .set(AuditEntry::BEFORE, None)
            .set(AuditEntry::AFTER, None)
            .set(AuditEntry::DETAILS, None)
            .filter(AuditEntry::SUBJECT.eq(Some(subject.clone())))
            .filter(AuditEntry::ID.ne(event.id))
            .exec()
            .await?;
        transaction.commit().await?;
        tracing::info!(rows = cleared, "audit entries of a deleted user cleared");
        Ok(())
    }
}

/// Tiền tố `subject` của event về một tài khoản (`auth.user:<id>`), cũng là subject của event xoá tài khoản.
const USER_SUBJECT: &str = "auth.user:";

/// Event mang địa chỉ email của người nhận mà không gắn với tài khoản nào (nên không xoá được
/// theo `subject` khi tài khoản bị xoá): audit chỉ giữ bản băm của địa chỉ. Bên nhận
/// khác (bản tin, webhook) vẫn nhận địa chỉ đầy đủ. Mỗi mục: tên event, đường tới trường trong payload.
/// Lời mời: người được mời có thể không bao giờ có tài khoản, và dòng lời mời bị dọn sau thời hạn — audit không giữ
/// email của họ mãi.
const EMAIL_FIELDS: [(&str, &[&str]); 4] = [
    ("mail.delivery_failed", &["to"]),
    ("auth.invitation_created", &["after", "email"]),
    ("auth.invitation_revoked", &["before", "email"]),
    ("auth.invitation_revoked", &["after", "email"]),
];

/// Payload sẽ lưu: các trường email ở [`EMAIL_FIELDS`] thay bằng `sha256:<hex>` của địa chỉ đã
/// chuẩn hoá (chữ thường, bỏ khoảng trắng hai đầu).
fn redacted(event: &Delivered) -> Value {
    let mut payload = event.payload.clone();
    for (name, path) in EMAIL_FIELDS {
        if event.name == name
            && let Some(value) =
                path.iter().try_fold(&mut payload, |value, field| value.get_mut(*field))
            && let Some(email) = value.as_str()
        {
            let hash = autoxide_kernel::secret::sha256(&email.trim().to_lowercase());
            *value = Value::String(format!("sha256:{hash}"));
        }
    }
    payload
}

/// Tách payload thành (trước, sau, phần còn lại), mỗi phần dạng JSON chữ.
/// Người làm vào khách qua uỷ quyền hay quyền hỗ trợ (bước 34): ghi `access` vào
/// `details` — phần đã nằm trong chuỗi băm, không đổi cách băm của dòng cũ.
fn with_access(
    details: Option<String>,
    access: autoxide_kernel::access::AccessPath,
) -> Option<String> {
    let Some(id) = access.id() else { return details };
    let mut fields = match details.as_deref().map(serde_json::from_str::<Value>) {
        Some(Ok(Value::Object(fields))) => fields,
        Some(Ok(other)) => {
            let mut fields = serde_json::Map::new();
            fields.insert("value".to_owned(), other);
            fields
        }
        _ => serde_json::Map::new(),
    };
    fields.insert("access".to_owned(), serde_json::json!({"kind": access.as_str(), "id": id}));
    Some(Value::Object(fields).to_string())
}

fn split(payload: &Value) -> (Option<String>, Option<String>, Option<String>) {
    let Value::Object(fields) = payload else {
        return (None, None, Some(payload.to_string()));
    };
    let mut rest = fields.clone();
    let before = rest.remove("before").map(|value| value.to_string());
    let after = rest.remove("after").map(|value| value.to_string());
    let details = (!rest.is_empty()).then(|| Value::Object(rest).to_string());
    (before, after, details)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tach_truoc_sau_va_phan_con_lai() {
        let (before, after, details) =
            split(&json!({"before": {"name": "a"}, "after": {"name": "b"}, "reason": "typo"}));

        assert_eq!(before.as_deref(), Some(r#"{"name":"a"}"#));
        assert_eq!(after.as_deref(), Some(r#"{"name":"b"}"#));
        assert_eq!(details.as_deref(), Some(r#"{"reason":"typo"}"#));
        assert_eq!(split(&json!({})), (None, None, None));
        assert_eq!(split(&json!([1, 2])), (None, None, Some("[1,2]".to_owned())));
    }
}

#[cfg(test)]
mod database_tests {
    use super::*;
    use crate::chain::tests::{database, recorder};
    use autoxide_kernel::event::Actor;
    use autoxide_testkit::TestDatabase;
    use autoxide_testkit::all_tenants;
    use serde_json::json;
    use uuid::Uuid;

    #[tokio::test]
    async fn audit_khong_giu_email_cua_mail_bi_tu_choi() {
        TestDatabase::run(async |test| {
            let database = database(test).await;
            let event = Delivered::new(
                autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
                    .default_tenant(),
                "mail",
                "mail.delivery_failed".to_owned(),
                json!({"to": " Ada@Example.com", "dedupe_key": null, "code": "550"}),
            );
            let stored = redacted(&event);
            let expected = autoxide_kernel::secret::sha256("ada@example.com");
            assert_eq!(stored["to"], format!("sha256:{expected}"));
            assert_eq!(stored["code"], "550");
            let mut other = event.clone();
            other.name = "mail.something_else".to_owned();
            assert_eq!(redacted(&other)["to"], " Ada@Example.com");
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn moi_event_mot_dong_ke_ca_khi_giao_lai() {
        TestDatabase::run(async |test| {
            let database = database(test).await;
            let recorder = recorder(&database);
            let user = Uuid::now_v7();
            let event = Delivered::new(
                autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
                    .default_tenant(),
                "notes",
                "notes.note_renamed".to_owned(),
                json!({"before": {"title": "a"}, "after": {"title": "b"}}),
            )
            .actor(Actor::user(user))
            .subject(Some("notes.note:1".to_owned()))
            .occurred_at(Timestamp::now());

            recorder.handle(&event).await.unwrap();
            recorder.handle(&event).await.unwrap();

            let rows = all_tenants(&database).read().find::<AuditEntry>().all().await.unwrap();
            assert_eq!(rows.len(), 1);
            let row = &rows[0];
            assert_eq!(row.id, event.id);
            assert_eq!((row.module.as_str(), row.action.as_str()), ("notes", "notes.note_renamed"));
            assert_eq!(row.actor_user_id, Some(user));
            assert_eq!(row.actor_kind.as_deref(), Some("user"));
            assert_eq!(row.subject.as_deref(), Some("notes.note:1"));
            assert_eq!(row.before.as_deref(), Some(r#"{"title":"a"}"#));
            assert_eq!(row.after.as_deref(), Some(r#"{"title":"b"}"#));
            assert_eq!(row.occurred_at, event.occurred_at);
        })
        .await
        .unwrap();
    }

    /// Email người được mời chỉ còn bản băm trong audit (lời mời tạo và thu hồi).
    #[tokio::test]
    async fn audit_khong_giu_email_nguoi_duoc_moi() {
        TestDatabase::run(async |test| {
            let database = database(test).await;
            let tenant =
                autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
                    .default_tenant();
            let expected =
                format!("sha256:{}", autoxide_kernel::secret::sha256("guest@example.com"));
            let invited = json!({"email": "Guest@Example.com", "status": "pending"});
            for (name, payload) in [
                ("auth.invitation_created", json!({"before": null, "after": invited})),
                ("auth.invitation_revoked", json!({"before": invited, "after": invited})),
            ] {
                let event = Delivered::new(tenant.clone(), "auth", name.to_owned(), payload);
                let stored = redacted(&event);
                for side in ["before", "after"] {
                    if !stored[side].is_null() {
                        assert_eq!(stored[side]["email"], expected.as_str(), "{name} {side}");
                        assert_eq!(stored[side]["status"], "pending");
                    }
                }
            }
        })
        .await
        .unwrap();
    }

    /// Event về một tài khoản tới SAU event xoá tài khoản đó: dòng của nó cũng không giữ dữ liệu cá nhân.
    #[tokio::test]
    async fn event_toi_sau_khi_xoa_tai_khoan_khong_giu_du_lieu() {
        TestDatabase::run(async |test| {
            let database = database(test).await;
            let recorder = recorder(&database);
            let user = Uuid::now_v7();
            let subject = Some(format!("auth.user:{user}"));
            let happened = |name: &str, payload| {
                Delivered::new(
                    autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
                        .default_tenant(),
                    "auth",
                    name.to_owned(),
                    payload,
                )
                .actor(Actor::user(user))
                .subject(subject.clone())
                .occurred_at(Timestamp::now())
            };
            let deleted =
                happened(autoxide_kernel::privacy::USER_DELETED, json!({"before": {"id": user}}));
            let late = happened(
                "auth.user_updated",
                json!({"after": {"email": "ada@example.com", "name": "Ada"}}),
            );
            recorder.handle(&deleted).await.unwrap();
            recorder.handle(&late).await.unwrap();
            let stored = all_tenants(&database)
                .read()
                .find::<AuditEntry>()
                .filter(AuditEntry::ID.eq(late.id))
                .one()
                .await
                .unwrap()
                .unwrap();
            assert_eq!((stored.before, stored.after, stored.details), (None, None, None));
            assert_eq!(stored.action, "auth.user_updated");
            assert!(stored.payload_hash.is_some(), "chuỗi băm vẫn kiểm được");
        })
        .await
        .unwrap();
    }

    /// Tài khoản bị xoá: các dòng về tài khoản đó mất email, tên; dòng khác giữ nguyên.
    #[tokio::test]
    async fn xoa_tai_khoan_thi_bo_du_lieu_cua_cac_dong_ve_no() {
        TestDatabase::run(async |test| {
            let database = database(test).await;
            let recorder = recorder(&database);
            let user = Uuid::now_v7();
            let subject = Some(format!("auth.user:{user}"));
            let happened = |name: &str, subject: Option<String>, payload| {
                Delivered::new(
                    autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
                        .default_tenant(),
                    "auth",
                    name.to_owned(),
                    payload,
                )
                .actor(Actor::user(user))
                .subject(subject)
                .occurred_at(Timestamp::now())
            };
            let created = happened(
                "auth.user_created",
                subject.clone(),
                json!({"after": {"email": "ada@example.com", "name": "Ada"}}),
            );
            let other = happened(
                "auth.user_updated",
                Some("auth.user:other".to_owned()),
                json!({"after": {"name": "Bob"}}),
            );
            let deleted = happened(
                autoxide_kernel::privacy::USER_DELETED,
                subject.clone(),
                json!({"before": {"id": user}}),
            );
            for event in [&created, &other, &deleted, &deleted] {
                recorder.handle(event).await.unwrap();
            }

            let row = async |id: Uuid| {
                all_tenants(&database)
                    .read()
                    .find::<AuditEntry>()
                    .filter(AuditEntry::ID.eq(id))
                    .one()
                    .await
            };
            let kept = row(created.id).await.unwrap().unwrap();
            assert_eq!((kept.before, kept.after, kept.details), (None, None, None));
            assert_eq!(kept.action, "auth.user_created");
            assert_eq!(kept.actor_user_id, Some(user));
            assert!(row(other.id).await.unwrap().unwrap().after.unwrap().contains("Bob"));
            assert!(row(deleted.id).await.unwrap().unwrap().before.is_some());
        })
        .await
        .unwrap();
    }
}
