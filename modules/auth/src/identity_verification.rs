//! Tài khoản đã xác thực danh tính (bảng `auth_identity_verification`, một dòng cho mỗi phương thức): phương thức, nhà
//! cung cấp, lúc xác thực, chủ tự làm hay người khác ghi hộ. KHÔNG có số định danh, họ tên, ngày sinh.
//!
//! - Ghi, hai đường: module nối nhà cung cấp (repo riêng) gọi hợp đồng ổn định [`IdentityRecorder`] của kernel; nhân
//!   viên có permission riêng ghi "đã đối chiếu giấy tờ" ([`verify_in_person`](IdentityVerificationService::verify_in_person)),
//!   phương thức có sẵn duy nhất. `auth` không gọi mạng, không biết nhà cung cấp nào.
//! - Đọc: module khác qua `AccountVerification::identities`; chủ tài khoản và quản trị viên qua REST / MCP.
//! - Không bao giờ dùng để đăng nhập, khôi phục tài khoản hay làm yếu tố thứ hai (NĐ 69/2024/NĐ-CP Điều 19 khoản 4: kết
//!   quả xác thực không có giá trị làm yếu tố xác thực trong giao dịch khác).
//! - Mã tham chiếu của nhà cung cấp chỉ lưu HMAC gắn với khách, tài khoản và nhà cung cấp: bảng bị lộ thì không dò
//!   ngược, không nối được hai tài khoản của cùng một người.

use autoxide_kernel::access::{
    IdentityConfirmation, IdentityMethod, IdentityRecorder, IdentityVerification, Principal,
};
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::RelocationContext;
use uuid::Uuid;

use crate::events;
use crate::user::entity::{SERVICE, UserRow};
use crate::user::lock_row_in;

/// Mục đích của khoá băm mã tham chiếu (dẫn từ khoá gốc, theo khách).
const REFERENCE_KEY_PURPOSE: &str = "auth/identity-reference/v1";

/// Lý do gỡ trong `auth.identity_verification_removed`.
pub(crate) const BY_PROVIDER: &str = "provider";
pub(crate) const BY_ADMINISTRATOR: &str = "administrator";
pub(crate) const LOCKED_OUT: &str = "locked_out";

/// Tên nhà cung cấp của lần nhân viên đối chiếu giấy tờ bằng chức năng có sẵn.
pub(crate) const BUILT_IN_PROVIDER: &str = "autoxide";

/// Loại giấy tờ nhân viên đã đối chiếu: chỉ LOẠI, không bao giờ số giấy tờ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IdentityDocument {
    IdentityCard,
    Passport,
    Other,
}

impl IdentityDocument {
    /// Loại giấy tờ có mã `code`; mã lạ thì lỗi ô `document`. (Tool MCP không nhận kiểu lồng nên nhận chuỗi rồi đổi ở đây.)
    pub(crate) fn parse(code: &str) -> Result<Self, Error> {
        [Self::IdentityCard, Self::Passport, Self::Other]
            .into_iter()
            .find(|document| document.code() == code)
            .ok_or_else(|| {
                Error::validation(vec![FieldError::new(
                    "document",
                    "invalid",
                    "must be `identity_card`, `passport` or `other`",
                )])
            })
    }

    const fn code(self) -> &'static str {
        match self {
            IdentityDocument::IdentityCard => "identity_card",
            IdentityDocument::Passport => "passport",
            IdentityDocument::Other => "other",
        }
    }
}

/// Phần chỉ lần ghi hộ mới có.
#[derive(Debug, Default)]
struct RecordedBy {
    document: Option<IdentityDocument>,
    staff: Option<Uuid>,
}

/// Một dòng của `auth_identity_verification`; khoá chính ghép (khách, tài khoản, phương thức).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "auth_identity_verification", scope = tenant)]
pub(crate) struct IdentityVerificationRow {
    pub tenant_id: TenantKey,
    pub user_id: Uuid,
    /// `IdentityMethod::code`.
    pub method: String,
    /// Chủ tài khoản tự xác thực với nhà cung cấp; `false`: người khác ghi hộ.
    pub by_owner: bool,
    pub provider: String,
    pub verified_at: Timestamp,
    /// HMAC-SHA256 (hex) của mã tham chiếu; không bao giờ mã thô.
    pub reference_hash: Option<String>,
    /// Loại giấy tờ nhân viên đã đối chiếu (`IdentityDocument::code`).
    pub document: Option<String>,
    /// Nhân viên ghi, chỉ khi ghi bằng chức năng có sẵn; `None` sau khi tài khoản của họ bị xoá.
    pub recorded_by: Option<Uuid>,
}

/// Tách: nhân viên đã ghi xác thực mà không sang khách mới thì ID của họ cũng không sang, như khi tài khoản họ bị xoá: ở khách
/// mới đó là ID của một người lạ. `document` ở lại nên vẫn biết là nhân viên đã đối chiếu giấy tờ.
pub(crate) async fn forget_strangers(
    context: &RelocationContext,
    created: &TenantTx,
) -> Result<(), Error> {
    let strangers: Vec<Option<Uuid>> = created
        .find::<IdentityVerificationRow>()
        .filter(IdentityVerificationRow::RECORDED_BY.is_not_null())
        .select((IdentityVerificationRow::RECORDED_BY,))
        .group_by(IdentityVerificationRow::RECORDED_BY)
        .all()
        .await?
        .into_iter()
        .map(|(id,)| id)
        .filter(|id| id.is_some_and(|id| !context.moved(id)))
        .collect();
    for strangers in strangers.chunks(500) {
        created
            .update::<IdentityVerificationRow>()
            .set(IdentityVerificationRow::RECORDED_BY, None)
            .filter(IdentityVerificationRow::RECORDED_BY.is_in(strangers.to_vec()))
            .exec()
            .await?;
    }
    Ok(())
}

impl IdentityVerificationRow {
    /// Dòng đã lưu ở dạng của hợp đồng. Mã phương thức lạ (bản mới hơn ghi, rồi lùi phiên bản) thành `Other`: không bao
    /// giờ đọc thành một phương thức có sẵn.
    fn verification(&self) -> Result<IdentityVerification, Error> {
        let method = IdentityMethod::from_code(&self.method);
        if self.by_owner {
            IdentityVerification::by_owner(method, &self.provider, self.verified_at)
        } else {
            IdentityVerification::by_operator(method, &self.provider, self.verified_at)
        }
    }

    fn snapshot(&self) -> events::IdentitySnapshot {
        events::IdentitySnapshot {
            method: self.method.clone(),
            by_owner: self.by_owner,
            provider: self.provider.clone(),
            verified_at: self.verified_at,
            document: self.document.clone(),
        }
    }
}

pub(crate) struct IdentityVerificationService {
    pub secrets: SecretKey,
    pub outbox: Outbox,
}

/// Các lần xác thực danh tính của tài khoản `user_id`, mới nhất trước; bản vừa commit (`read_latest`): module hỏi ngay
/// trước khi cho làm, bản sao trễ thì tài khoản vừa bị gỡ vẫn làm được.
pub(crate) async fn current(
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<Vec<IdentityVerification>, Error> {
    latest_rows(tenant, user_id).await?.iter().map(IdentityVerificationRow::verification).collect()
}

/// Như [`current`], cả phần chỉ REST / MCP cho thấy (loại giấy tờ, nhân viên ghi).
pub(crate) async fn latest_rows(
    tenant: &TenantContext,
    user_id: Uuid,
) -> Result<Vec<IdentityVerificationRow>, Error> {
    let latest = tenant.db().read_latest();
    let mut rows = latest
        .find::<IdentityVerificationRow>()
        .filter(IdentityVerificationRow::USER_ID.eq(user_id))
        .all()
        .await?;
    // Vài dòng mỗi tài khoản (một cho mỗi phương thức): sắp trong bộ nhớ. Cùng giờ thì theo mã, để thứ tự cố định.
    rows.sort_by(|a, b| b.verified_at.cmp(&a.verified_at).then_with(|| a.method.cmp(&b.method)));
    Ok(rows)
}

impl IdentityVerificationService {
    /// Quản trị viên gỡ xác thực của `user_id` (người gọi đã kiểm quyền): của mọi nhà cung cấp, chỉ phương thức `method`
    /// khi có nêu. `false`: không có gì để gỡ.
    pub(crate) async fn remove_by_administrator(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        method: Option<&str>,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        lock_row_in(&transaction, user_id).await?;
        let which =
            |row: &IdentityVerificationRow| method.is_none_or(|method| row.method == method);
        let removed =
            remove_in(&transaction, tenant, &self.outbox, actor, user_id, BY_ADMINISTRATOR, which)
                .await?;
        transaction.commit().await?;
        Ok(removed)
    }

    /// Nhân viên `principal` ghi đã đối chiếu giấy tờ `document` của `user_id` với chính người đó (người gọi đã kiểm
    /// permission và quyền trên tài khoản kia). Phải là người thật của khách này, đang đăng nhập (key hay agent không
    /// nhìn được giấy tờ), và không phải cho chính mình.
    pub(crate) async fn verify_in_person(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        user_id: Uuid,
        document: IdentityDocument,
    ) -> Result<(), Error> {
        crate::access::require_session(principal)?;
        crate::access::require_home_account(principal)?;
        // Trao cho tài khoản kia thứ có giá trị về sau: máy ở quầy bỏ mở phiên từ sáng không ghi được.
        principal.require_fresh(&crate::permissions::IDENTITY_VERIFICATIONS_VERIFY)?;
        let identity = IdentityVerification::by_operator(
            IdentityMethod::InPerson,
            BUILT_IN_PROVIDER,
            Timestamp::now(),
        )?;
        let by = RecordedBy { document: Some(document), staff: Some(principal.user_id()) };
        let confirmation = IdentityConfirmation::by(principal);
        self.store(tenant, Actor::from(principal), user_id, identity, confirmation, by).await
    }

    async fn store(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        identity: IdentityVerification,
        confirmation: IdentityConfirmation,
        by: RecordedBy,
    ) -> Result<(), Error> {
        let session = match confirmation.session() {
            Some((_, None)) => return Err(crate::access::session_required()),
            Some((user, Some(session))) => Some((user, session)),
            None => None,
        };
        if identity.is_by_owner() && session.is_some_and(|(user, _)| user != user_id) {
            return Err(Error::internal(
                "a verification by the owner of an account began in the session of another account",
            ));
        }
        // Khoá băm lấy TRƯỚC transaction ghi: lần đầu trong tiến trình có thể phải đọc khoá gốc từ database.
        let reference_hash = match confirmation.given_reference() {
            Some(reference) => {
                let key = self.secrets.derive_for(tenant.id(), REFERENCE_KEY_PURPOSE).await?;
                Some(hash_with(&key, user_id, identity.provider(), reference))
            }
            None => None,
        };
        // Đồng hồ nhà cung cấp chạy nhanh: không lưu giờ ở tương lai. Cắt về micro giây (độ chính xác của Postgres): không
        // thì giờ có nano giây đọc lại thành khác, ghi lại y hệt sinh thêm event.
        let given = identity.verified_at();
        let verified_at = Timestamp::from_unix_micros(given.as_unix_micros())
            .unwrap_or(given)
            .min(Timestamp::now());
        let mut row = IdentityVerificationRow {
            tenant_id: TenantKey::new(tenant.id()),
            user_id,
            method: identity.method().code().into_owned(),
            by_owner: identity.is_by_owner(),
            provider: identity.provider().to_owned(),
            verified_at,
            reference_hash,
            document: by.document.map(|document| document.code().to_owned()),
            recorded_by: by.staff,
        };
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng tài khoản: hai lần ghi đồng thời (chưa có dòng xác thực nào để khoá) và lần khoá / nhận / xoá tài
        // khoản xét lần lượt, nên `before` của event luôn đúng. Cả dòng của người bắt đầu (nhân viên): xoá hay khoá họ
        // chen giữa thì thấy ở lần kiểm phiên bên dưới. Theo thứ tự ID: hai nhân viên ghi cho nhau không khoá chéo.
        let mut ids = vec![user_id];
        ids.extend(session.map(|(user, _)| user).filter(|user| *user != user_id));
        ids.sort_unstable();
        let mut users = Vec::with_capacity(ids.len());
        for id in ids {
            let find = transaction.find::<UserRow>().filter(UserRow::ID.eq(id));
            users.extend(find.for_update().one().await?);
        }
        let user = users
            .iter()
            .find(|user| user.id == user_id)
            .ok_or_else(|| crate::user::user_not_found(user_id))?;
        if user.kind == SERVICE {
            return Err(crate::user::not_a_person(user_id));
        }
        // Tài khoản tự đăng ký chưa xác minh email có thể là của người giữ chỗ email người khác.
        if crate::pending_registration::is_pending_in(&transaction, user_id).await? {
            return Err(crate::pending_registration::verify_email_first());
        }
        if let Some((begun_by, session)) = session
            && !crate::session::session_of_live_in(&transaction, begun_by, session).await?
        {
            return Err(crate::token::session_ended());
        }
        // Tự xác thực: cùng tài khoản, hay cùng email — email chỉ duy nhất trong từng loại tài khoản, nên một người có thể
        // có cả tài khoản nhân sự lẫn tài khoản người dùng cuối với cùng email.
        if let Some(staff) = by.staff {
            let same_email = |other: &UserRow| !user.email.is_empty() && other.email == user.email;
            if staff == user_id || users.iter().any(|other| other.id == staff && same_email(other))
            {
                return Err(self_verification());
            }
        }
        let before = rows_in(&transaction, user_id)
            .await?
            .into_iter()
            .find(|before| before.method == row.method);
        // Ghi lại y hệt mà lần này không kèm mã tham chiếu: giữ mã đã có.
        if let Some(before) = &before
            && row.reference_hash.is_none()
            && before.snapshot() == row.snapshot()
        {
            row.reference_hash.clone_from(&before.reference_hash);
        }
        if before.as_ref() == Some(&row) {
            return Ok(());
        }
        let after = row.snapshot();
        transaction
            .insert(row)
            .on_conflict_update(
                [
                    IdentityVerificationRow::TENANT_ID.key(),
                    IdentityVerificationRow::USER_ID.key(),
                    IdentityVerificationRow::METHOD.key(),
                ],
                [
                    IdentityVerificationRow::BY_OWNER.updated(),
                    IdentityVerificationRow::PROVIDER.updated(),
                    IdentityVerificationRow::VERIFIED_AT.updated(),
                    IdentityVerificationRow::REFERENCE_HASH.updated(),
                    IdentityVerificationRow::DOCUMENT.updated(),
                    IdentityVerificationRow::RECORDED_BY.updated(),
                ],
            )
            .exec()
            .await?;
        let before = before.map(|row| row.snapshot());
        // Chỉ mã tham chiếu hay người ghi đổi: module khác không cần biết.
        if before.as_ref() != Some(&after) {
            let event = events::IdentityVerified { before, after };
            self.outbox
                .record(&transaction, tenant, actor, events::user_subject(user_id), &event)
                .await?;
        }
        transaction.commit().await
    }
}

#[autoxide_kernel::async_trait]
impl IdentityRecorder for IdentityVerificationService {
    async fn record(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        identity: IdentityVerification,
        confirmation: IdentityConfirmation,
    ) -> Result<(), Error> {
        refuse_built_in(identity.provider())?;
        self.store(tenant, actor, user_id, identity, confirmation, RecordedBy::default()).await
    }

    async fn remove(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        user_id: Uuid,
        provider: &str,
    ) -> Result<bool, Error> {
        refuse_built_in(provider)?;
        let transaction = tenant.db().begin_write().await?;
        lock_row_in(&transaction, user_id).await?;
        // Chỉ của nhà cung cấp này, xét dưới khoá: nhà cung cấp cũ báo gỡ muộn không gỡ nhầm lần xác thực mới của bên khác.
        let which = |row: &IdentityVerificationRow| row.provider == provider;
        let removed =
            remove_in(&transaction, tenant, &self.outbox, actor, user_id, BY_PROVIDER, which)
                .await?;
        transaction.commit().await?;
        Ok(removed)
    }

    async fn matches_reference(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        provider: &str,
        reference: &str,
    ) -> Result<bool, Error> {
        let stored: Vec<String> = latest_rows(tenant, user_id)
            .await?
            .into_iter()
            .filter(|row| row.provider == provider)
            .filter_map(|row| row.reference_hash)
            .collect();
        if stored.is_empty() {
            return Ok(false);
        }
        // Mọi khoá còn kiểm được: đổi khoá gốc không làm mất khả năng đối soát khi khoá cũ còn ở `_PREVIOUS`.
        let keys = self.secrets.verification_keys_for(tenant.id(), REFERENCE_KEY_PURPOSE).await?;
        Ok(keys.iter().any(|key| {
            let given = hash_with(key, user_id, provider, reference.trim());
            stored.iter().any(|stored| {
                autoxide_kernel::secret::constant_time_eq(given.as_bytes(), stored.as_bytes())
            })
        }))
    }
}

/// Tên nhà cung cấp của phương thức có sẵn: module ngoài không ghi dưới tên đó, không gỡ lần nhân viên đã ghi.
fn refuse_built_in(provider: &str) -> Result<(), Error> {
    if provider == BUILT_IN_PROVIDER {
        return Err(Error::internal(
            "the identity provider name `autoxide` is taken by the verification built into `auth`; use your own",
        ));
    }
    Ok(())
}

fn self_verification() -> Error {
    Error::forbidden(
        "auth.identity_self_verification",
        "You cannot verify your own identity. Ask another member of staff to check your documents.",
    )
}

/// Người dùng không có lần xác thực bằng phương thức được nêu.
pub(crate) fn verification_not_found(method: &str) -> Error {
    Error::not_found(
        "auth.identity_verification_not_found",
        "The user has no identity verification by the method `{method}`. See `GET \
         /api/v1/auth/users/{id}/identity-verification` for the methods.",
    )
    .with_param("method", method)
}

/// Các dòng của `user_id`, đọc trong `transaction`. Bên gọi giữ khoá dòng tài khoản, nên không ai khác đổi chúng.
async fn rows_in(
    transaction: &TenantTx,
    user_id: Uuid,
) -> Result<Vec<IdentityVerificationRow>, Error> {
    transaction
        .find::<IdentityVerificationRow>()
        .filter(IdentityVerificationRow::USER_ID.eq(user_id))
        .all()
        .await
}

/// Gỡ các lần xác thực danh tính của `user_id` mà `which` chọn, trong `transaction`; mỗi lần gỡ ghi một
/// `auth.identity_verification_removed` với lý do `reason`. `false`: không có gì để gỡ. Bên gọi đã khoá dòng tài khoản.
pub(crate) async fn remove_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
    reason: &str,
    which: impl Fn(&IdentityVerificationRow) -> bool,
) -> Result<bool, Error> {
    let chosen: Vec<_> =
        rows_in(transaction, user_id).await?.into_iter().filter(|row| which(row)).collect();
    for row in &chosen {
        transaction
            .delete::<IdentityVerificationRow>()
            .filter(IdentityVerificationRow::USER_ID.eq(user_id))
            .filter(IdentityVerificationRow::METHOD.eq(row.method.clone()))
            .exec()
            .await?;
        let event = events::IdentityVerificationRemoved {
            before: row.snapshot(),
            after: events::RemovedIdentity { reason: reason.to_owned() },
        };
        outbox.record(transaction, tenant, actor, events::user_subject(user_id), &event).await?;
    }
    Ok(!chosen.is_empty())
}

/// Bỏ ID của nhân viên `staff` (tài khoản đang bị xoá) ở mọi lần xác thực họ đã ghi: dữ liệu về người khác thì ở lại, ID
/// người đã xoá thì không.
pub(crate) async fn forget_recorder_in(transaction: &TenantTx, staff: Uuid) -> Result<(), Error> {
    transaction
        .update::<IdentityVerificationRow>()
        .set(IdentityVerificationRow::RECORDED_BY, None)
        .filter(IdentityVerificationRow::RECORDED_BY.eq(Some(staff)))
        .exec()
        .await?;
    Ok(())
}

/// Tên nhà cung cấp không chứa `:` (`IdentityVerification` kiểm), nên ghép bằng `:` không nhập nhằng.
fn hash_with(key: &[u8; 32], user_id: Uuid, provider: &str, reference: &str) -> String {
    use autoxide_kernel::secret::{hex, hmac_sha256};
    hex(&hmac_sha256(key, format!("{user_id}:{provider}:{reference}").as_bytes()))
}
