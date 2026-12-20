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

use autoxide_kernel::unstable::tenancy::TenantStatus;

use crate::chain;
use crate::entity::{AuditEntry, ForgottenSubject};

/// Ghi audit log. Không giữ database: dòng ghi vào database của khách mang event.
pub(crate) struct Recorder {
    /// Khoá chuỗi của mọi khách.
    pub keys: DataKeys,
    /// Trường cần băm của từng event (`EventInfo::hashed` trong danh mục event của mọi module), theo tên event.
    hashed: std::collections::HashMap<String, &'static [&'static str]>,
    /// Khoá gốc: khoá băm trường `hashed` dẫn xuất theo khách từ nó ([`HASH_KEY`]). `None` khi chưa có danh mục
    /// (không trường nào cần băm).
    secrets: Option<autoxide_kernel::secret::SecretKey>,
}

/// Mục đích của khoá băm (HMAC-SHA256) trường event khai `hashed`, dẫn xuất theo khách (`SecretKey::derive_for`):
/// cùng giá trị trong một khách ra cùng mã (so khớp được), khác khách ra mã khác; không có khoá gốc thì không dò ngược
/// được bằng cách thử mọi số điện thoại / email.
pub(crate) const HASH_KEY: &str = "audit.hashed_field";

/// Tiền tố của giá trị đã băm trong dòng audit.
pub(crate) const HASH_PREFIX: &str = "hmac:";

impl Recorder {
    /// Bộ ghi chưa biết event nào khai trường cần băm (test dựng tay); chương trình dùng [`with_catalog`](Self::with_catalog).
    pub(crate) fn new(keys: DataKeys) -> Self {
        Recorder { keys, hashed: std::collections::HashMap::new(), secrets: None }
    }

    /// Đọc trường cần băm từ danh mục event của mọi module (thêm module không phải sửa audit); `secrets` là khoá gốc
    /// để dẫn xuất khoá băm của từng khách.
    pub(crate) fn with_catalog(
        mut self,
        events: &autoxide_kernel::unstable::event::EventCatalog,
        secrets: autoxide_kernel::secret::SecretKey,
    ) -> Self {
        self.hashed = events
            .iter()
            .filter(|event| !event.hashed_fields().is_empty())
            .map(|event| (event.name().to_owned(), event.hashed_fields()))
            .collect();
        self.secrets = Some(secrets);
        self
    }

    /// Khoá băm của khách mang `event`, khi event có trường cần băm.
    async fn hash_key(
        &self,
        event: &Delivered,
        hashed: &[&str],
    ) -> Result<Option<[u8; 32]>, Error> {
        if hashed.is_empty() {
            return Ok(None);
        }
        let secrets = self.secrets.as_ref().ok_or_else(|| {
            Error::internal("the audit recorder has hashed fields but no secret key to hash them")
        })?;
        Ok(Some(secrets.derive_for(event.tenant.id(), HASH_KEY).await?))
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for Recorder {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        // Khách đã gộp / đã xoá hẳn: chuỗi của nó đã dọn (gộp: dòng đã ghi lại ở khách nhận) hay không còn khoá chuỗi.
        // Event tới muộn (vd. `kernel.relocation_started` của lượt gộp, kernel cố ý vẫn giao) không ghi được: bỏ qua, có
        // log, thay vì lỗi lặp lại tới khi thành giao hỏng. Khách nhận đã có `kernel.relocation_finished`.
        if matches!(event.tenant.status(), TenantStatus::Merged | TenantStatus::Deleted) {
            tracing::info!(
                tenant_id = %event.tenant.id(),
                event = %event.name,
                "event of a merged or deleted tenant not recorded in the audit log"
            );
            return Ok(());
        }
        let hashed = self.hashed.get(&event.name).copied().unwrap_or_default();
        let hash_key = self.hash_key(event, hashed).await?;
        let (before, after, details) = split(&redacted(event, hashed, hash_key.as_ref()));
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
            org_id: event
                .org_id()
                .unwrap_or_else(|| autoxide_kernel::tenancy::root_of(event.tenant.id()))
                .as_uuid(),
            before,
            after,
            details,
            occurred_at: occurred_at(event),
            recorded_at: Timestamp::now(),
            sequence: None,
            payload_hash: Some(payload_hash),
            chain_hash: None,
            chain_key_id: None,
            // Nguồn request (`None` với event của job / lệnh); `chain::link` ký nó cùng lúc nối dòng.
            request_id: event.origin.as_ref().map(|origin| origin.request_id.clone()),
            client_ip: event
                .origin
                .as_ref()
                .and_then(|origin| origin.client_ip)
                .map(|ip| ip.to_string()),
            client_port: event.origin.as_ref().and_then(|origin| origin.client_port).map(i32::from),
            origin_mac: None,
        };
        // Khoá chuỗi lấy trước transaction: không gọi nhà cung cấp khoá khi đang giữ transaction ghi. Đầu chuỗi
        // thường ký bằng chính khoá đang hoạt động; ký bằng khoá khác (vừa xoay khoá) thì đọc mọi khoá rồi chạy lại —
        // với khoá đang hoạt động lấy từ danh sách vừa đọc: bản nhớ đệm (`ACTIVE_TTL`) có thể là khoá vừa nghỉ, ký bằng
        // nó sau mốc nghỉ là hỏng chuỗi.
        let keys = self.keys.for_tenant(&event.tenant);
        let key = chain::active_key(&keys).await?;
        let mut known: chain::ChainKeys = [(key.id(), key.clone())].into_iter().collect();
        if !self.append(event, row.clone(), &key, &known).await? {
            known = chain::keys_of(&keys).await?;
            let key = chain::signing_key(&keys, &known).await?;
            if !known.contains_key(&key.id()) {
                known = chain::keys_of(&keys).await?;
            }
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
            // Event về một tài khoản đã bị xoá tới SAU event xoá (giao lại, thử lại theo từng bên nhận — không có thứ
            // tự): bước xoá dữ liệu đã chạy rồi, nên dòng này ghi sẵn như đã xoá — chỉ giữ ai làm gì lúc nào. Khoá đầu
            // chuỗi đang giữ, nên không chen được giữa lúc đó và lúc ghi event xoá.
            // Chỉ event về một tài khoản (subject `auth.user:<id>`, như event xoá) mới cần tra; câu tra đi thẳng index
            // `(tenant_id, subject, action)` và dừng ở dòng đầu (`exists`): không phụ thuộc số dòng của tài khoản.
            // Dòng xoá đã bị dọn theo thời hạn lưu thì bằng chứng của nó ở `audit_forgotten` (bước dọn ghi trước khi xoá
            // dòng; tra theo khoá chính) vẫn còn.
            let user_subject = deleted_user(event).is_none()
                && row.subject.as_deref().is_some_and(|subject| subject.starts_with(USER_SUBJECT));
            let erased = user_subject
                && (transaction
                    .find::<AuditEntry>()
                    .filter(AuditEntry::SUBJECT.eq(row.subject.clone()))
                    .filter(
                        AuditEntry::ACTION.eq(autoxide_kernel::privacy::USER_DELETED.to_owned()),
                    )
                    .exists()
                    .await?
                    || transaction
                        .find::<ForgottenSubject>()
                        .filter(
                            ForgottenSubject::SUBJECT.eq(row.subject.clone().unwrap_or_default()),
                        )
                        .exists()
                        .await?);
            let row = &if erased {
                AuditEntry { before: None, after: None, details: None, ..row.clone() }
            } else {
                row.clone()
            };
            // Kiểm đầu chuỗi trước khi thêm (không tốn câu nào): đầu chuỗi bị sửa thì báo đúng lỗi "bị sửa", không lẫn
            // vào lỗi trùng số thứ tự của câu thêm.
            match chain::head_state(&head, tenant, known) {
                chain::HeadState::Signed(_) => {}
                chain::HeadState::UnknownKey => return Ok(false),
                // Đầu chuỗi chưa ký hay ký sai: không nối, không ký lại (ký lại là "rửa" chuỗi đã bị sửa).
                state => return Err(chain::head_refused(state)),
            }
            // Lượt xoay khoá chuỗi chưa xong: nối dòng mới thì bằng chứng chưa ký lại không còn được nhận — không nối
            // (event được giao lại sau khi người vận hành chạy xong task xoay khoá).
            if crate::forgotten::handover_pending(&transaction, tenant, &head, known).await? {
                transaction.rollback().await?;
                return Err(crate::forgotten::rotation_unfinished(tenant));
            }
            let linked = chain::link(key, tenant, &head, row);
            let (sequence, hash) = (
                linked.sequence.unwrap_or_default(),
                linked.chain_hash.clone().unwrap_or_default(),
            );
            // Thêm dòng, bỏ qua nếu khách này đã có (cùng ID = cùng event): khỏi một câu "đã ghi chưa" riêng mỗi event.
            // Kiểm SAU khi khoá đầu chuỗi: hai lần giao cùng một event không cùng qua được. Khoá chính là (`tenant_id`,
            // `id`): cùng event ở khách khác (bản ghi lại khi tách / gộp) không đụng tới.
            if transaction
                .insert(linked)
                .on_conflict_do_nothing([AuditEntry::TENANT_ID.key(), AuditEntry::ID.key()])
                .exec()
                .await?
                == 0
            {
                transaction.rollback().await?;
                return Ok(true);
            }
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

/// Lúc thay đổi xảy ra, ở độ chính xác micro giây (của cả hai database): `occurred_at` của event, trừ khi thời điểm trong
/// `id` (UUIDv7) sớm hơn — event ghi bù với `id` cố định (bản xuất dữ liệu của kernel dựng `id` từ lúc đổi bản ghi, ghi
/// lại được nhiều ngày sau) mang `occurred_at` là lúc ghi bù. Lấy lúc sớm hơn thì `id` và `occurred_at` của mọi dòng
/// lệch nhau không quá vài mili giây, nên bộ lọc thời gian đi theo khoảng `id` được (`AuditService::condition`).
pub(crate) fn occurred_at(event: &Delivered) -> Timestamp {
    let at = event.occurred_at.truncate_to(TimeUnit::Microsecond);
    let from_id = event.id.get_timestamp().and_then(|stamp| {
        let (seconds, nanos) = stamp.to_unix();
        Timestamp::from_unix(i64::try_from(seconds).ok()?, nanos)
    });
    // UUIDv7 chỉ giữ tới mili giây, nên lệch dưới một giây là cùng một lúc: giữ `occurred_at` (chính xác hơn).
    match from_id {
        Some(early) if early + autoxide_kernel::time::Duration::from_secs(1) < at => {
            early.truncate_to(TimeUnit::Microsecond)
        }
        _ => at,
    }
}

/// Tiền tố `subject` của event về một tài khoản (`auth.user:<id>`), cũng là subject của event xoá tài khoản.
const USER_SUBJECT: &str = "auth.user:";

/// Giá trị thay cho một trường mang bí mật (xem [`is_secret_field`]).
pub(crate) const REDACTED: &str = "[redacted]";

/// Từ trong tên trường cho thấy trường mang bí mật: mật khẩu, khoá, token, mã một lần. Module không bao giờ nên đưa
/// bí mật vào payload event; lỡ đưa thì audit log — nơi giữ lâu nhất, nhiều người đọc nhất — vẫn không giữ nó.
const SECRET_WORDS: [&str; 15] = [
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "apikey",
    "otp",
    "pin",
    "cvv",
    "cvc",
    "credential",
    "credentials",
    "cookie",
    "authorization",
    "totp",
];

/// Cặp từ liền nhau cho thấy bí mật (một từ riêng lẻ thì không: `key`, `number`, `code` thường vô hại).
const SECRET_PAIRS: [(&str, &str); 9] = [
    ("api", "key"),
    ("private", "key"),
    ("access", "key"),
    ("signing", "key"),
    ("secret", "key"),
    ("encryption", "key"),
    ("recovery", "code"),
    ("recovery", "codes"),
    ("card", "number"),
];

/// Từ cuối cho thấy trường chỉ nói VỀ bí mật (id, thời điểm, đếm, tên, gợi ý), không chứa nó: `token_id`,
/// `password_changed_at`, `api_key_name`.
const ABOUT_WORDS: [&str; 12] = [
    "id", "ids", "at", "count", "changed", "kind", "type", "name", "expires", "hint", "set",
    "enabled",
];

/// Các từ của một tên trường, chữ thường: tách ở `_`, `-`, `.`, khoảng trắng và chỗ chữ thường → chữ hoa
/// (`clientSecret` → `client`, `secret`).
fn words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut previous_lower = false;
    for character in name.chars() {
        if !character.is_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            previous_lower = false;
            continue;
        }
        if character.is_uppercase() && previous_lower && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        previous_lower = character.is_lowercase() || character.is_ascii_digit();
        current.extend(character.to_lowercase());
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Trường `name` mang bí mật: có một từ ở [`SECRET_WORDS`] hay một cặp ở [`SECRET_PAIRS`], và từ cuối không phải
/// [`ABOUT_WORDS`].
fn is_secret_field(name: &str) -> bool {
    let words = words(name);
    if words.last().is_some_and(|last| ABOUT_WORDS.contains(&last.as_str())) {
        return false;
    }
    words.iter().any(|word| SECRET_WORDS.contains(&word.as_str()))
        || words.windows(2).any(|pair| SECRET_PAIRS.contains(&(pair[0].as_str(), pair[1].as_str())))
}

/// Thay giá trị của mọi trường mang bí mật (ở mọi độ sâu) bằng [`REDACTED`]; giá trị `null` / `true` / `false` giữ
/// nguyên (chỉ là cờ "có / không", không phải bí mật).
fn redact_secrets(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (name, field) in fields.iter_mut() {
                if is_secret_field(name) && !matches!(field, Value::Null | Value::Bool(_)) {
                    *field = Value::String(REDACTED.to_owned());
                } else {
                    redact_secrets(field);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_secrets),
        _ => {}
    }
}

/// Payload sẽ lưu: trường mang bí mật thay bằng [`REDACTED`]; trường event khai `EventInfo::hashed` (`hashed`: đường chấm
/// trong payload, vd email của người được mời — người không có tài khoản, không xoá được theo `subject`) thay bằng
/// `hmac:<hex>`, HMAC-SHA256 bằng khoá băm của khách `key` ([`HASH_KEY`]; bộ ghi luôn có khoá khi có trường cần băm —
/// `None` chỉ ở lời gọi không băm gì, và khi đó giá trị bị bỏ hẳn chứ không để nguyên). Bên nhận khác (webhook) vẫn
/// nhận giá trị đầy đủ.
fn redacted(event: &Delivered, hashed: &[&str], key: Option<&[u8; 32]>) -> Value {
    let mut payload = event.payload.clone();
    redact_secrets(&mut payload);
    let paths = hashed.iter().map(|path| path.split('.').collect::<Vec<_>>());
    for path in paths {
        let Some(value) = path.iter().try_fold(&mut payload, |value, field| value.get_mut(*field))
        else {
            continue;
        };
        // Chuỗi (email, số điện thoại…): băm bản đã chuẩn hoá; giá trị khác (số, đối tượng): băm văn bản JSON của nó —
        // không bao giờ để nguyên trường đã khai cần băm.
        let text = match &*value {
            Value::Null => continue,
            Value::String(text) => text.trim().to_lowercase(),
            other => other.to_string(),
        };
        *value = match key {
            Some(key) => Value::String(keyed_hash(key, &text)),
            None => Value::String(REDACTED.to_owned()),
        };
    }
    payload
}

/// Giá trị đã băm của `text` bằng khoá băm của khách `key`: `hmac:<hex>`.
pub(crate) fn keyed_hash(key: &[u8; 32], text: &str) -> String {
    use autoxide_kernel::unstable::provider::{hex, hmac_sha256};
    format!("{HASH_PREFIX}{}", hex(&hmac_sha256(key, text.as_bytes())))
}

/// Tách payload thành (trước, sau, phần còn lại), mỗi phần dạng JSON chữ.
/// Người làm vào khách qua uỷ quyền hay quyền hỗ trợ: ghi `access` vào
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

    #[test]
    fn che_truong_mang_bi_mat_o_moi_do_sau() {
        let mut payload = json!({
            "after": {
                "name": "Ada",
                "password": "hunter2",
                "client_secret": "s3cr3t",
                "secret_changed": true,
                "api_key_id": "0190",
                "token_id": "0191",
                "items": [{"refresh_token": "rt", "note": "ok"}],
                "smtp": {"Password": "p", "pin_code": "1234", "port": 25},
                "otp": null,
                "clientSecret": "c",
                "accessToken": "a",
                "password_hash": "h",
                "recovery_codes": ["x", "y"],
                "private-key": "k",
                "password_changed_at": "2026-12-09T00:00:00Z",
                "keyboard": "qwerty",
                "postcode": "70000"
            }
        });
        redact_secrets(&mut payload);
        let after = &payload["after"];
        assert_eq!(after["name"], "Ada");
        assert_eq!(after["password"], REDACTED);
        assert_eq!(after["client_secret"], REDACTED);
        assert_eq!(after["secret_changed"], true);
        assert_eq!(after["api_key_id"], "0190");
        assert_eq!(after["token_id"], "0191");
        assert_eq!(after["items"][0]["refresh_token"], REDACTED);
        assert_eq!(after["items"][0]["note"], "ok");
        assert_eq!(after["smtp"]["Password"], REDACTED);
        assert_eq!(after["smtp"]["pin_code"], REDACTED);
        assert_eq!(after["smtp"]["port"], 25);
        assert_eq!(after["otp"], Value::Null);
        for field in
            ["clientSecret", "accessToken", "password_hash", "recovery_codes", "private-key"]
        {
            assert_eq!(after[field], REDACTED, "{field}");
        }
        for (field, kept) in [
            ("password_changed_at", json!("2026-12-09T00:00:00Z")),
            ("keyboard", json!("qwerty")),
            ("postcode", json!("70000")),
        ] {
            assert_eq!(after[field], kept, "{field}");
        }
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
            let key = [7u8; 32];
            let expected = keyed_hash(&key, "guest@example.com");
            let invited = json!({"email": "Guest@Example.com", "status": "pending"});
            // Đường `auth` khai bằng `EventInfo::hashed` cho hai event lời mời.
            for (name, payload, hashed) in [
                (
                    "auth.invitation_created",
                    json!({"before": null, "after": invited}),
                    &["after.email"][..],
                ),
                (
                    "auth.invitation_revoked",
                    json!({"before": invited, "after": invited}),
                    &["before.email", "after.email"][..],
                ),
            ] {
                let event = Delivered::new(tenant.clone(), "auth", name.to_owned(), payload);
                let stored = redacted(&event, hashed, Some(&key));
                assert!(!stored.to_string().contains("sha256"), "{stored}");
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

    /// Mã băm có khoá theo khách: cùng giá trị trong một khách ra cùng mã (so khớp được), hai khách ra hai mã khác nhau,
    /// và không phải SHA-256 trần của giá trị (không dò ngược được khi không có khoá gốc).
    #[tokio::test]
    async fn ma_bam_theo_khach() {
        TestDatabase::run(async |test| {
            let database = database(test).await;
            let secrets = autoxide_kernel::secret::SecretKey::new(database.clone(), None);
            let one = autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
            let other = autoxide_kernel::tenancy::TenantId::from_uuid(uuid::Uuid::now_v7());
            let key = |tenant| {
                let secrets = secrets.clone();
                async move { secrets.derive_for(tenant, HASH_KEY).await.unwrap() }
            };
            let (first, again, elsewhere) = (key(one).await, key(one).await, key(other).await);
            let phone = "+84901234567";
            assert_eq!(keyed_hash(&first, phone), keyed_hash(&again, phone));
            assert_ne!(keyed_hash(&first, phone), keyed_hash(&elsewhere, phone));
            assert!(keyed_hash(&first, phone).starts_with(HASH_PREFIX));
            assert!(!keyed_hash(&first, phone).contains(&autoxide_kernel::secret::sha256(phone)));
        })
        .await
        .unwrap();
    }

    /// Trường event khai `EventInfo::hashed` chỉ còn bản băm, ở mọi module: bộ ghi đọc danh mục event, không cần sửa audit.
    #[tokio::test]
    async fn bam_truong_event_khai_trong_danh_muc() {
        TestDatabase::run(async |test| {
            let database = database(test).await;
            let tenant =
                autoxide_kernel::unstable::tenancy::DatabaseRegistry::single(database.clone())
                    .default_tenant();
            const SENT: autoxide_kernel::event::EventInfo = autoxide_kernel::event::EventInfo::new(
                "shop.receipt_sent",
                "A receipt was mailed.",
            )
            .hashed(&["after.to", "after.phone", "copy"]);
            let catalog =
                autoxide_kernel::unstable::event::EventCatalog::new(vec![("shop", vec![SENT])])
                    .unwrap();
            let secrets = autoxide_kernel::secret::SecretKey::new(database.clone(), None);
            let recorder = crate::recorder::Recorder::new(crate::chain::tests::keys(&database))
                .with_catalog(&catalog, secrets.clone());
            let event = Delivered::new(
                tenant.clone(),
                "shop",
                "shop.receipt_sent".to_owned(),
                json!({"after": {"to": " Bo@Example.com ", "total": 5, "phone": 84901234567_i64}, "copy": "cc@example.com"}),
            );
            recorder.handle(&event).await.unwrap();
            let row = tenant
                .db()
                .read()
                .find::<AuditEntry>()
                .filter(AuditEntry::ID.eq(event.id))
                .one()
                .await
                .unwrap()
                .unwrap();
            let after: serde_json::Value =
                serde_json::from_str(row.after.as_deref().unwrap()).unwrap();
            let details: serde_json::Value =
                serde_json::from_str(row.details.as_deref().unwrap()).unwrap();
            let key = secrets.derive_for(tenant.id(), HASH_KEY).await.unwrap();
            let hash = |text: &str| keyed_hash(&key, text);
            assert!(!row.after.as_deref().unwrap().contains("sha256"));
            assert_eq!(after["to"], hash("bo@example.com"));
            assert_eq!(after["total"], 5);
            assert_eq!(after["phone"], hash("84901234567"), "giá trị không phải chuỗi cũng băm");
            assert_eq!(details["copy"], hash("cc@example.com"));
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
