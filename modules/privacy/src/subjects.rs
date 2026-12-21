//! Chủ thể dữ liệu không có tài khoản (khách vãng lai, người nhận tin, khách do nhân viên nhập) — Luật 91/2025/QH15 áp
//! cho mọi người có dữ liệu bị xử lý, không chỉ người dùng.
//!
//! - Chủ thể là một cặp loại + giá trị: `email`, `phone`, `contact` (ID bản ghi người của module khác), `user` (ID
//!   người dùng — để ghi ngày sinh của người dùng là trẻ em).
//! - Email / số điện thoại được chuẩn hoá rồi CHỈ lưu mã băm có khoá (HMAC-SHA256, khoá dẫn xuất riêng cho từng khách
//!   từ khoá gốc của server): đủ để tra, không đọc ngược được; lộ bảng cũng không lộ địa chỉ, và một địa chỉ ở hai khách
//!   có hai mã khác nhau. Tra theo mọi khoá còn giữ (`verification_keys_for`), nên đổi khoá gốc không làm mất chủ thể.
//! - ID chủ thể nằm ở cột `user_id` của sổ đồng ý như ID người dùng (UUIDv7 sinh riêng, không trùng) — mọi quy tắc
//!   đồng ý, hạn chế, lịch sử dùng chung một đường. Chủ thể `user` lấy đúng ID người dùng.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::provider::{hex, hmac_sha256};
use uuid::Uuid;

use crate::entity::{ConsentState, Subject};
use crate::events::{self, SubjectSnapshot};
use crate::permissions::{CONSENTS_READ, CONSENTS_RECORD, REQUESTS_EXPORT, REQUESTS_MANAGE};
use crate::service::{PrivacyService, invalid, staff};

pub(crate) const USER: &str = "user";
pub(crate) const EMAIL: &str = "email";
pub(crate) const PHONE: &str = "phone";
pub(crate) const CONTACT: &str = "contact";
pub(crate) const KINDS: [&str; 4] = [USER, EMAIL, PHONE, CONTACT];

/// Bằng chứng của dòng sổ vô hiệu đồng ý khi cờ người đại diện đổi.
const REPRESENTATIVE_CHANGED: &str = "legal representative changed";

/// Mục đích của khoá băm (dẫn xuất riêng cho từng khách từ khoá gốc).
pub(crate) const LOOKUP_KEY: &str = "autoxide/privacy/subject/v1";

/// Một chủ thể đã chuẩn hoá, chưa tra.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Identifier {
    kind: &'static str,
    /// Giá trị đã chuẩn hoá (đầu vào của mã băm; không lưu).
    normalized: String,
    /// `user`, `contact`: ID.
    id: Option<Uuid>,
}

impl Identifier {
    /// Kiểm và chuẩn hoá loại + giá trị do người gọi gửi; lỗi gom ở trường `kind` / `value`.
    pub(crate) fn parse(kind: &str, value: &str) -> Result<Self, Error> {
        let identifier = match kind {
            // Luật email chung của kernel: lỗi nói rõ phải sửa gì (`email`, `email_mixed_scripts`, `email_confusable`).
            EMAIL => {
                let mut problems = Vec::new();
                return autoxide_kernel::unstable::email::checked(value, "value", &mut problems)
                    .map(|email| Identifier::text(EMAIL, email))
                    .ok_or_else(|| Error::validation(problems));
            }
            PHONE => normalize_phone(value).map(|phone| Identifier::text(PHONE, phone)),
            USER | CONTACT => value.trim().parse::<Uuid>().ok().map(|id| Identifier {
                kind: if kind == USER { USER } else { CONTACT },
                normalized: id.to_string(),
                id: Some(id),
            }),
            _ => {
                return Err(Error::validation(vec![
                    FieldError::new("kind", "one_of", "must be one of: {allowed}")
                        .with_param("allowed", KINDS.join(", ")),
                ]));
            }
        };
        identifier.ok_or_else(|| {
            let problem = match kind {
                PHONE => FieldError::new(
                    "value",
                    "format",
                    "must be a phone number in international format: `+`, then the country code and number (8 to 15 digits)",
                ),
                _ => FieldError::new("value", "format", "must be an id (UUID)"),
            };
            Error::validation(vec![problem])
        })
    }

    /// Chủ thể theo hợp đồng `api::Subject` của module khác.
    pub(crate) fn of(subject: &crate::api::Subject) -> Result<Self, Error> {
        match subject {
            crate::api::Subject::User(id) => Self::parse(USER, &id.to_string()),
            crate::api::Subject::Email(email) => Self::parse(EMAIL, email),
            crate::api::Subject::Phone(phone) => Self::parse(PHONE, phone),
            crate::api::Subject::Contact(id) => Self::parse(CONTACT, &id.to_string()),
        }
    }

    pub(crate) fn text(kind: &'static str, normalized: String) -> Self {
        Identifier { kind, normalized, id: None }
    }

    /// ID người dùng, với loại `user`.
    pub(crate) fn user_id(&self) -> Option<Uuid> {
        (self.kind == USER).then_some(self.id).flatten()
    }
}

/// Số điện thoại đã chuẩn hoá theo E.164: bỏ khoảng trắng, `.`, `-`, `(`, `)`; `00` đầu thành `+`; phải là `+` rồi 8
/// tới 15 chữ số, chữ số đầu khác 0. Số nội địa (không mã nước) bị từ chối: một số có thể thuộc nhiều nước. `None`:
/// không hợp lệ.
pub(crate) fn normalize_phone(value: &str) -> Option<String> {
    let compact: String =
        value.chars().filter(|c| !matches!(c, ' ' | '.' | '-' | '(' | ')' | '\t')).collect();
    let digits = compact.strip_prefix('+').or_else(|| compact.strip_prefix("00"))?;
    let valid = (8..=15).contains(&digits.len())
        && digits.bytes().all(|b| b.is_ascii_digit())
        && !digits.starts_with('0');
    valid.then(|| format!("+{digits}"))
}

/// Mã băm của chủ thể với một khoá.
pub(crate) fn hash_with(key: &[u8; 32], identifier: &Identifier) -> String {
    let input = format!("{}\n{}", identifier.kind, identifier.normalized);
    hex(&hmac_sha256(key, input.as_bytes()))
}

/// Dòng chủ thể `subject_id` trong transaction ghi, khoá chia sẻ (lệnh xoá chủ thể chờ). `None`: người dùng chưa ghi
/// ngày sinh.
pub(crate) async fn subject_for_share(
    transaction: &TenantTx,
    subject_id: Uuid,
) -> Result<Option<Subject>, Error> {
    transaction.find::<Subject>().filter(Subject::SUBJECT_ID.eq(subject_id)).for_share().one().await
}

pub(crate) fn subject_not_found(id: Uuid) -> Error {
    Error::not_found(
        "privacy.subject_not_found",
        "There is no data subject `{id}`. Find or register it with `POST /api/v1/privacy/subjects/resolve`.",
    )
    .with_param("id", id)
}

/// Ghi mã băm `current` cho dòng `subject` nếu dòng vẫn mang mã băm cũ (`subject.lookup_hash`); trả số dòng đã đổi (0:
/// bên khác vừa băm lại, hay chủ thể vừa bị xoá). `updated_at` không đổi: mã băm là chi tiết nội bộ.
pub(crate) async fn renew_hash(
    tenant: &TenantContext,
    subject: &Subject,
    current: &str,
) -> Result<u64, Error> {
    let transaction = tenant.db().begin_write().await?;
    let changed = transaction
        .update::<Subject>()
        .set(Subject::LOOKUP_HASH, current.to_owned())
        .filter(Subject::ID.eq(subject.id))
        .filter(Subject::LOOKUP_HASH.eq(subject.lookup_hash.clone()))
        // Phòng thủ: lệnh xoá hiện đổi mã băm thành `erased:…`, nhưng dòng đã xoá thì không bao giờ được ghi mã tra được.
        .filter(Subject::ERASED_AT.is_null())
        .exec()
        .await?;
    transaction.commit().await?;
    Ok(changed)
}

impl PrivacyService {
    /// Mã băm của `identifier` theo mọi khoá còn giữ của khách: khoá hiện tại trước (để ghi), rồi các khoá cũ (để tra).
    async fn hashes(
        &self,
        tenant: &TenantContext,
        identifier: &Identifier,
    ) -> Result<Vec<String>, Error> {
        let keys = self.secrets.verification_keys_for(tenant.id(), LOOKUP_KEY).await?;
        Ok(keys.iter().map(|key| hash_with(key, identifier)).collect())
    }

    /// Chủ thể đã đăng ký với giá trị này, chưa xoá, nếu có (đọc bản vừa commit: dẫn tới quyết định xử lý). Người dùng
    /// tra theo ID (mã băm theo khoá của khách nguồn không còn đúng sau khi gộp khách).
    pub(crate) async fn find_subject(
        &self,
        tenant: &TenantContext,
        identifier: &Identifier,
    ) -> Result<Option<Subject>, Error> {
        let read = tenant.db().read_latest();
        let found = match identifier.user_id() {
            Some(user_id) => {
                read.find::<Subject>()
                    .filter(Subject::SUBJECT_ID.eq(user_id))
                    .filter(Subject::KIND.eq(USER.to_owned()))
                    .all()
                    .await?
            }
            None => {
                let hashes = self.hashes(tenant, identifier).await?;
                let mut found = read
                    .find::<Subject>()
                    .filter(Subject::LOOKUP_HASH.is_in(hashes.clone()))
                    .all()
                    .await?;
                // Dòng theo khoá hiện tại trước (thứ tự của `hashes`): xoay khoá mà quên đặt khoá cũ thì có thể có hai
                // dòng của cùng một người — dòng mới là dòng đang dùng.
                found.sort_by_key(|subject| {
                    hashes.iter().position(|hash| *hash == subject.lookup_hash)
                });
                found
            }
        };
        Ok(found.into_iter().find(|subject| subject.erased_at.is_none()))
    }

    /// Chủ thể `subject` tìm ra bằng mã băm theo khoá gốc cũ (`AUTOXIDE_SECRET_KEY_PREVIOUS`): ghi lại mã băm theo khoá
    /// hiện tại `current`, để vẫn tra được sau khi khoá cũ bị gỡ (giá trị gốc không được lưu, chỉ lúc tra trúng mới băm
    /// lại được). Có điều kiện (mã băm chưa đổi): hai lần cùng lúc chỉ một lần ghi; chủ thể vừa bị xoá (mã băm đã thành
    /// `erased:…`) thì không đổi. Không chạm dòng nào thì đọc lại: trả dòng bên kia vừa băm lại, hay `None` khi chủ thể vừa
    /// bị xoá. Lỗi ghi chỉ ghi log: lần tra vẫn trả chủ thể, lần sau thử lại.
    async fn rehash(
        &self,
        tenant: &TenantContext,
        identifier: &Identifier,
        subject: Subject,
        current: &str,
    ) -> Result<Option<Subject>, Error> {
        match renew_hash(tenant, &subject, current).await {
            Ok(0) => self.find_subject(tenant, identifier).await,
            Ok(_) => Ok(Some(Subject { lookup_hash: current.to_owned(), ..subject })),
            Err(error) => {
                tracing::warn!(subject_id = %subject.subject_id, error = %error, "data subject hash not renewed");
                Ok(Some(subject))
            }
        }
    }

    /// Chủ thể `subject` (của `identifier`) vừa quay lại qua một đường có ghi (vd job xin link): mã băm theo khoá cũ thì
    /// băm lại theo khoá hiện tại, như [`resolve`](Self::resolve). Gọi ngoài transaction khác (đọc khoá trước khi ghi).
    pub(crate) async fn renew_if_stale(
        &self,
        tenant: &TenantContext,
        identifier: &Identifier,
        subject: Subject,
    ) -> Result<(), Error> {
        let hashes = self.hashes(tenant, identifier).await?;
        let Some(current) = hashes.first() else { return Ok(()) };
        if subject.kind != USER && subject.lookup_hash != *current {
            self.rehash(tenant, identifier, subject, current).await?;
        }
        Ok(())
    }

    /// Chủ thể của `identifier`, đăng ký lần đầu (cùng một ID mọi lần sau). Hai lệnh cùng lúc cho cùng một giá trị:
    /// index duy nhất `(tenant_id, lookup_hash)` cho một bên thắng, bên kia đọc lại dòng của bên thắng.
    pub(crate) async fn resolve(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        identifier: &Identifier,
    ) -> Result<Subject, Error> {
        let hashes = self.hashes(tenant, identifier).await?;
        let hash =
            hashes.first().cloned().ok_or_else(|| Error::internal("privacy: no lookup key"))?;
        // Chủ thể quay lại (đăng ký / tra của nhân sự hay module): mã băm theo khoá cũ thì băm lại. Chỉ ở đây — các lần tra
        // chỉ đọc (`has_subject_consent`, kiểm địa chỉ của chính chủ thể) không mở transaction ghi.
        let found = match self.find_subject(tenant, identifier).await? {
            Some(found) if found.kind != USER && found.lookup_hash != hash => {
                self.rehash(tenant, identifier, found, &hash).await?
            }
            found => found,
        };
        if let Some(found) = found {
            return Ok(found);
        }
        let at = Timestamp::now();
        let subject = Subject {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            subject_id: identifier.user_id().unwrap_or_else(Uuid::now_v7),
            kind: identifier.kind.to_owned(),
            lookup_hash: hash,
            contact_id: if identifier.kind == CONTACT { identifier.id } else { None },
            birth_date: None,
            representative_basis: None,
            erased_at: None,
            created_at: at,
            updated_at: at,
        };
        let transaction = tenant.db().begin_write().await?;
        match transaction.insert(subject.clone()).exec().await {
            Ok(_) => {
                let event =
                    events::SubjectRegistered(Change::created(SubjectSnapshot::from(&subject)));
                let name = events::subject_subject(subject.subject_id);
                self.outbox.record(&transaction, tenant, actor, name, &event).await?;
                transaction.commit().await?;
                Ok(subject)
            }
            Err(error) if is_unique_violation(&error) => {
                // Bên kia vừa đăng ký: bỏ transaction này (Postgres đã huỷ nó), đọc dòng của bên thắng. Không thấy: ID
                // người dùng nêu trùng ID một chủ thể khác (hay chủ thể đã xoá) của khách này.
                drop(transaction);
                self.find_subject(tenant, identifier).await?.ok_or_else(|| {
                    Error::conflict(
                        "privacy.subject_id_taken",
                        "Id `{id}` already names another data subject of this tenant, or an erased one.",
                    )
                    .with_param("id", subject.subject_id)
                })
            }
            Err(error) => Err(error),
        }
    }

    /// Nhân sự tra (hay đăng ký) chủ thể theo loại + giá trị. Cần `privacy.consents.record` ở nút gốc: tra được cũng là
    /// biết một email có trong sổ — chỉ người ghi đồng ý cần.
    pub(crate) async fn resolve_subject(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        value: &str,
    ) -> Result<Subject, Error> {
        staff(principal, &CONSENTS_RECORD)?;
        let identifier = Identifier::parse(kind, value)?;
        self.resolve(tenant, Actor::from(principal), &identifier).await
    }

    /// Chủ thể `id` (chưa xoá), đọc bản vừa commit.
    pub(crate) async fn live_subject(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Subject, Error> {
        tenant
            .db()
            .read_latest()
            .find::<Subject>()
            .filter(Subject::SUBJECT_ID.eq(id))
            .one()
            .await?
            .filter(|subject| subject.erased_at.is_none())
            .ok_or_else(|| subject_not_found(id))
    }

    /// Nhân sự ghi đồng ý / rút đồng ý của chủ thể đã đăng ký `id` (đường `/subjects/{id}`): ID chưa đăng ký hay đã xoá
    /// là 404 — không ghi nhầm cho một ID không ai biết là gì. Cần `privacy.consents.record` ở nút gốc.
    pub(crate) async fn record_subject_consent_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: crate::consent::ConsentInput,
    ) -> Result<crate::consent::CurrentConsent, Error> {
        staff(principal, &CONSENTS_RECORD)?;
        self.live_subject(tenant, id).await?;
        self.record_consent_for(tenant, principal, id, input).await
    }

    /// Chủ thể `id`. Cần `privacy.consents.read` ở nút gốc.
    pub(crate) async fn get_subject(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Subject, Error> {
        staff(principal, &CONSENTS_READ)?;
        self.live_subject(tenant, id).await
    }

    /// Ghi (hay xoá, `None`) ngày sinh của chủ thể `id` (`YYYY-MM-DD`): từ đó đồng ý cho trẻ em cần cha mẹ / người giám
    /// hộ. Không ở tương lai, không trước 1900. Cần `privacy.consents.record` ở nút gốc.
    pub(crate) async fn set_birth_date(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        birth_date: Option<String>,
    ) -> Result<Subject, Error> {
        staff(principal, &CONSENTS_RECORD)?;
        let birth_date = birth_date.map(|text| parse_birth_date(&text)).transpose()?;
        self.write_birth_date(tenant, Actor::from(principal), id, birth_date, false).await
    }

    /// Người dùng tự khai ngày sinh của mình (màn đăng ký hỏi tuổi), đăng ký chủ thể loại `user` lần đầu. Chỉ khai được
    /// khi chưa có ngày nào: ngày đã ghi chỉ nhân sự sửa — không thì một trẻ em tự sửa thành người lớn để bỏ qua đồng ý
    /// của cha mẹ. Khai lại đúng ngày đã ghi thì không đổi gì.
    pub(crate) async fn set_own_birth_date(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        birth_date: &str,
    ) -> Result<Subject, Error> {
        crate::requests::require_person(principal)?;
        let birth_date = parse_birth_date(birth_date)?;
        let actor = Actor::from(principal);
        let identifier = Identifier::of(&crate::api::Subject::User(principal.user_id()))?;
        let subject = self.resolve(tenant, actor, &identifier).await?;
        self.write_birth_date(tenant, actor, subject.subject_id, Some(birth_date), true).await
    }

    /// Module khác ghi ngày sinh của `subject` (đăng ký lần đầu), sau khi tự kiểm tuổi (Nghị định 330/2026/NĐ-CP Điều
    /// 60): như nhân sự, được ghi đè.
    pub(crate) async fn record_birth_date_by_module(
        &self,
        tenant: &TenantContext,
        subject: &crate::api::Subject,
        birth_date: Date,
    ) -> Result<(), Error> {
        let latest = crate::rules::vietnam_date(Timestamp::now());
        if birth_date.year() < 1900 || birth_date > latest {
            return Err(Error::validation(vec![FieldError::new(
                "birth_date",
                "range",
                "must not be in the future nor before 1900",
            )]));
        }
        let identifier = Identifier::of(subject)?;
        let found = self.resolve(tenant, Actor::system(), &identifier).await?;
        self.write_birth_date(tenant, Actor::system(), found.subject_id, Some(birth_date), false)
            .await
            .map(|_| ())
    }

    /// Ghi ngày sinh vào dòng chủ thể (khoá dòng), kèm event. `keep_recorded`: ngày khác đã ghi thì từ chối
    /// (`privacy.birth_date_recorded`), cùng ngày thì không ghi gì.
    async fn write_birth_date(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
        birth_date: Option<Date>,
        keep_recorded: bool,
    ) -> Result<Subject, Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = live_for_update(&transaction, id).await?;
        if keep_recorded && before.birth_date.is_some() {
            if before.birth_date == birth_date {
                return Ok(before);
            }
            return Err(Error::conflict(
                "privacy.birth_date_recorded",
                "A birth date is already recorded for you. Ask the staff handling personal data to correct it.",
            ));
        }
        let mut after = before.clone();
        after.birth_date = birth_date;
        after.updated_at = Timestamp::now();
        transaction
            .update::<Subject>()
            .set(Subject::BIRTH_DATE, after.birth_date)
            .set(Subject::UPDATED_AT, after.updated_at)
            .filter(Subject::ID.eq(before.id))
            .exec()
            .await?;
        let change = Change::updated(SubjectSnapshot::from(&before), SubjectSnapshot::from(&after));
        let event = events::SubjectUpdated(change);
        let name = events::subject_subject(id);
        self.outbox.record(&transaction, tenant, actor, name, &event).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Ghi (hay gỡ, `None`) căn cứ người thành niên `id` có người đại diện theo pháp luật (vd. số quyết định của Toà án
    /// về mất / hạn chế năng lực hành vi dân sự, khó khăn trong nhận thức, làm chủ hành vi; 1 tới 500 ký tự): từ đó chỉ
    /// đồng ý của người đại diện tính và yêu cầu phải do người đại diện gửi thay, như trẻ em dưới tuổi tự đồng ý. Gỡ thì
    /// ngược lại. Mỗi lần đổi, câu trả lời đang giữ thôi tính (phải hỏi lại). Với trẻ em theo ngày sinh, cờ thay luật
    /// theo tuổi (chỉ người đại diện). Cần `privacy.consents.record` ở nút gốc.
    pub(crate) async fn set_representative(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        basis: Option<String>,
    ) -> Result<Subject, Error> {
        staff(principal, &CONSENTS_RECORD)?;
        let mut problems = Vec::new();
        let basis = basis.map(|value| crate::service::text(&mut problems, "basis", &value, 1, 500));
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let before = live_for_update(&transaction, id).await?;
        let mut after = before.clone();
        after.representative_basis = basis;
        after.updated_at = Timestamp::now();
        // Đổi cờ (đặt, gỡ, hay đổi căn cứ — người đại diện khác): câu trả lời đang giữ được đưa ra dưới tình trạng cũ
        // (của người đó khi chưa / không có năng lực, hay của người đại diện cũ) — không để chúng tự có hiệu lực lại
        // khi cờ đổi lần sau: vô hiệu như `takeover.rs` (dòng sổ rút kênh `voided`, event `privacy.consent_recorded`
        // cho module khác dừng xử lý), hỏi lại bên được đòi. Khoá ghi dòng chủ thể ở trên: lần ghi đồng ý đang chạy
        // (khoá chia sẻ) xong trước, lần sau thấy cờ mới.
        if after.representative_basis != before.representative_basis {
            self.void_for_representative(&transaction, tenant, principal, &before).await?;
        }
        transaction
            .update::<Subject>()
            .set(Subject::REPRESENTATIVE_BASIS, after.representative_basis.clone())
            .set(Subject::UPDATED_AT, after.updated_at)
            .filter(Subject::ID.eq(before.id))
            .exec()
            .await?;
        let change = Change::updated(SubjectSnapshot::from(&before), SubjectSnapshot::from(&after));
        let event = events::SubjectUpdated(change);
        let name = events::subject_subject(id);
        self.outbox.record(&transaction, tenant, Actor::from(principal), name, &event).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Vô hiệu mọi câu trả lời đồng ý đang giữ của `subject` (của chính người đó hay người đại diện), trong
    /// transaction của lần đổi cờ người đại diện.
    async fn void_for_representative(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        subject: &Subject,
    ) -> Result<(), Error> {
        use crate::entity::{Consent, Purpose};
        let states = transaction
            .find::<ConsentState>()
            .filter(ConsentState::USER_ID.eq(subject.subject_id))
            .order_asc(ConsentState::ID)
            .all()
            .await?;
        let states: Vec<ConsentState> =
            states.into_iter().filter(|state| state.granted || state.guardian_granted).collect();
        if states.is_empty() {
            return Ok(());
        }
        let purposes = transaction
            .find::<Purpose>()
            .filter(Purpose::ID.is_in(states.iter().map(|state| state.purpose_id)))
            .all()
            .await?;
        let at = Timestamp::now();
        for state in states {
            transaction
                .update::<ConsentState>()
                .set(ConsentState::GRANTED, false)
                .set(ConsentState::GUARDIAN_GRANTED, false)
                .set(ConsentState::CHANNEL, crate::takeover::VOIDED_CHANNEL.to_owned())
                .set(ConsentState::UPDATED_AT, at)
                .filter(ConsentState::ID.eq(state.id))
                .exec()
                .await?;
            let record = Consent {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                user_id: subject.subject_id,
                purpose_id: state.purpose_id,
                notice_version: state.notice_version,
                granted: false,
                channel: crate::takeover::VOIDED_CHANNEL.to_owned(),
                recorded_by: Some(principal.user_id()),
                evidence: Some(REPRESENTATIVE_CHANGED.to_owned()),
                recorded_at: at,
                party: "subject".to_owned(),
                guardian_relation: None,
                guardian_name: None,
            };
            transaction.insert(record.clone()).exec().await?;
            let key = purposes
                .iter()
                .find(|purpose| purpose.id == state.purpose_id)
                .map(|purpose| purpose.key.clone())
                .unwrap_or_default();
            let snapshot = events::ConsentSnapshot::of(&record, &subject.kind, &key);
            let event = events::ConsentRecorded(Change::created(snapshot));
            let name = events::purpose_subject(state.purpose_id);
            self.outbox.record(transaction, tenant, Actor::from(principal), name, &event).await?;
        }
        Ok(())
    }

    /// Bản xuất dữ liệu module giữ về chủ thể không tài khoản `id`: chủ thể (loại, ngày sinh) và toàn bộ sổ đồng ý, cũ
    /// trước. Không có email / số điện thoại (module không giữ bản thô). Người dùng thì xuất theo đường của tài khoản.
    /// Cần `privacy.requests.export` ở nút gốc.
    pub(crate) async fn export_subject(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(Subject, Vec<crate::entity::Consent>), Error> {
        staff(principal, &REQUESTS_EXPORT)?;
        let subject = self.live_subject(tenant, id).await?;
        if subject.kind == USER {
            return Err(subject_is_user(id));
        }
        let consents = tenant
            .db()
            .read_latest()
            .find::<crate::entity::Consent>()
            .filter(crate::entity::Consent::USER_ID.eq(id))
            .order_asc(crate::entity::Consent::ID)
            .all()
            .await?;
        Ok((subject, consents))
    }

    /// Xoá chủ thể không tài khoản `id`: bỏ mã băm (giá trị không còn tra ra họ), ngày sinh và trạng thái đồng ý hiện
    /// tại (không còn đồng ý nào tính); dòng giữ làm dấu "đã xoá" (không ai ghi được đồng ý cho ID này nữa); sổ đồng ý
    /// giữ dưới ID trần làm bằng chứng (Nghị định 356/2025 Điều 6). Event `privacy.subject_erased` báo module giữ dữ liệu
    /// của `contact_id`. Người dùng thì xoá tài khoản. Cần `privacy.requests.manage` ở nút gốc.
    pub(crate) async fn erase_subject(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        staff(principal, &REQUESTS_MANAGE)?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá ghi: lần ghi đồng ý đang chạy (khoá chia sẻ) xong trước; lần sau thấy dấu đã xoá và bị từ chối.
        let subject = live_for_update(&transaction, id).await?;
        if subject.kind == USER {
            return Err(subject_is_user(id));
        }
        let at = Timestamp::now();
        transaction.delete::<ConsentState>().filter(ConsentState::USER_ID.eq(id)).exec().await?;
        // Email thô của các lần người đó xin link (`request_links.rs`): không giữ sau khi xoá.
        transaction
            .delete::<crate::entity::RequestLink>()
            .filter(crate::entity::RequestLink::SUBJECT_ID.eq(Some(id)))
            .exec()
            .await?;
        transaction
            .update::<Subject>()
            // Không còn là mã băm nào (giữ chỉ mục duy nhất): giá trị cũ không tra ra dòng này nữa.
            .set(Subject::LOOKUP_HASH, format!("erased:{}", subject.id.simple()))
            .set(Subject::BIRTH_DATE, None::<Date>)
            .set(Subject::REPRESENTATIVE_BASIS, None::<String>)
            .set(Subject::ERASED_AT, Some(at))
            .set(Subject::UPDATED_AT, at)
            .filter(Subject::ID.eq(subject.id))
            .exec()
            .await?;
        // Yêu cầu của họ: đóng các yêu cầu còn mở (xoá `completed`, còn lại `cancelled`), xoá nội dung tự do.
        let actor = Actor::from(principal);
        let by = principal.user_id();
        crate::forget::erase_subject_requests(&transaction, &self.outbox, tenant, actor, id, by)
            .await?;
        let event = events::SubjectErased(SubjectSnapshot::from(&subject));
        let name = events::subject_subject(id);
        self.outbox.record(&transaction, tenant, Actor::from(principal), name, &event).await?;
        transaction.commit().await?;
        Ok(())
    }
}

/// Dòng chủ thể `id` chưa xoá, khoá ghi.
async fn live_for_update(transaction: &TenantTx, id: Uuid) -> Result<Subject, Error> {
    transaction
        .find::<Subject>()
        .filter(Subject::SUBJECT_ID.eq(id))
        .for_update()
        .one()
        .await?
        .filter(|subject| subject.erased_at.is_none())
        .ok_or_else(|| subject_not_found(id))
}

/// Phần chủ thể của bản xuất dữ liệu của người dùng: ngày sinh và căn cứ người đại diện đã ghi; `null` khi chưa ghi gì.
pub(crate) async fn export_user(
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<serde_json::Value, Error> {
    let subject = tenant
        .db()
        .read()
        .find::<Subject>()
        .filter(Subject::SUBJECT_ID.eq(user_id))
        .filter(Subject::KIND.eq(USER.to_owned()))
        .one()
        .await?;
    Ok(subject.map_or(serde_json::Value::Null, |subject| {
        serde_json::json!({
            "birth_date": subject.birth_date.map(|date| date.to_string()),
            "representative_basis": subject.representative_basis,
        })
    }))
}

/// Tài khoản bị xoá: bỏ dòng chủ thể `user` của họ (ngày sinh). Không event: việc xoá tài khoản đã có event.
pub(crate) async fn forget_user(tenant: &TenantContext, user_id: Uuid) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    transaction
        .delete::<Subject>()
        .filter(Subject::SUBJECT_ID.eq(user_id))
        .filter(Subject::KIND.eq(USER.to_owned()))
        .exec()
        .await?;
    transaction.commit().await
}

pub(crate) fn subject_is_user(id: Uuid) -> Error {
    Error::conflict(
        "privacy.subject_is_user",
        "Data subject `{id}` is a user account: export or delete its data through the account \
         (`GET /api/v1/auth/me/export`, account deletion).",
    )
    .with_param("id", id)
}

/// Ngày sinh `YYYY-MM-DD`: không ở tương lai (giờ Việt Nam), không trước 1900.
fn parse_birth_date(text: &str) -> Result<Date, Error> {
    let latest = crate::rules::vietnam_date(Timestamp::now());
    let parsed = Date::parse_from_str(text.trim(), "%Y-%m-%d")
        .ok()
        .filter(|date| date.year() >= 1900 && *date <= latest);
    let mut problems = Vec::new();
    if parsed.is_none() {
        problems.push(FieldError::new(
            "birth_date",
            "format",
            "must be a date `YYYY-MM-DD`, not in the future nor before 1900",
        ));
    }
    invalid(problems)?;
    parsed.ok_or_else(|| Error::internal("privacy: birth date checked above"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Email theo luật chung của kernel: chuẩn hoá chữ thường, bỏ khoảng trắng; địa chỉ kernel từ chối (sai dạng, tên
    /// miền một nhãn, trộn hệ chữ, chữ trông như Latin như `КОТ`) là lỗi kiểm với mã nói rõ phải sửa gì.
    #[test]
    fn email_theo_luat_chung_cua_kernel() {
        let parsed = Identifier::parse(EMAIL, "  Ada.Lovelace@Example.COM \n").unwrap();
        assert_eq!(parsed.normalized, "ada.lovelace@example.com");
        for (bad, code) in [
            ("", "email"),
            ("ada", "email"),
            ("ada@", "email"),
            ("@example.com", "email"),
            ("ada@example", "email"),
            ("a da@example.com", "email"),
            ("a@b@c.com", "email"),
            ("a@.com", "email"),
            ("\u{41a}\u{41e}\u{422}@example.com", "email_confusable"),
        ] {
            let error = Identifier::parse(EMAIL, bad).unwrap_err();
            let codes: Vec<&str> = error.fields().iter().map(|field| field.code.as_str()).collect();
            assert_eq!(codes, [code], "{bad}");
        }
    }

    #[test]
    fn so_dien_thoai_theo_e164() {
        assert_eq!(normalize_phone("+84 912.345-678").unwrap(), "+84912345678");
        assert_eq!(normalize_phone("0084 (912) 345 678").unwrap(), "+84912345678");
        for bad in ["0912345678", "+0912345678", "+84 abc", "+1234567", "+1234567890123456"] {
            assert!(normalize_phone(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn ma_bam_khac_theo_loai_va_khoa() {
        let email = Identifier::parse(EMAIL, "a@b.co").unwrap();
        let same = Identifier::parse(EMAIL, " A@B.CO ").unwrap();
        assert_eq!(hash_with(&[1; 32], &email), hash_with(&[1; 32], &same));
        assert_ne!(hash_with(&[1; 32], &email), hash_with(&[2; 32], &email));
        let contact = Identifier::parse(CONTACT, &Uuid::from_u128(1).to_string()).unwrap();
        let user = Identifier::parse(USER, &Uuid::from_u128(1).to_string()).unwrap();
        assert_ne!(hash_with(&[1; 32], &contact), hash_with(&[1; 32], &user));
        assert!(Identifier::parse("fax", "1").is_err());
    }
}
