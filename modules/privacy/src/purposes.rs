//! Mục đích xử lý và nội dung thông báo theo phiên bản (Luật 91/2025/QH15 Điều 9; Nghị định 356/2025/NĐ-CP Điều 6):
//! khai, đổi, bật / tắt mục đích; đăng phiên bản thông báo mới (không sửa bản cũ — bằng chứng người đó đã đồng ý với
//! nội dung nào). Sổ đồng ý ở `consent.rs`.

use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::{Notice, Purpose};
use crate::events::{self, PurposeSnapshot};
use crate::permissions::PURPOSES_MANAGE;
use crate::service::{PrivacyService, data_kinds, invalid, split_kinds, staff, text};

/// Một mục đích mới.
#[derive(Debug, Clone)]
pub(crate) struct NewPurpose {
    pub key: String,
    pub name: String,
    pub description: String,
    pub notice: NewNotice,
}

/// Một phiên bản thông báo mới.
#[derive(Debug, Clone)]
pub(crate) struct NewNotice {
    pub text: String,
    pub data_kinds: Vec<String>,
    pub sensitive: bool,
    /// Đồng ý cho các bản trước thôi tính, phải xin lại. `None`: có (mặc định an toàn). `Some(false)` chỉ cho sửa
    /// câu chữ: không được khi bản mới thêm loại dữ liệu, thêm dữ liệu nhạy cảm hay đổi bên kiểm soát; sau một lần
    /// đổi khoá thì đồng ý cũ đã thôi tính sẵn, nên bản lưu vẫn là `reconsent = true`. Bỏ qua với phiên bản 1.
    pub reconsent: Option<bool>,
    /// Căn cứ xử lý (`legal_bases` có `purpose` trong `rules/vn.json`). `None`: `consent` với phiên bản 1, căn cứ của
    /// bản đang dùng với bản sau.
    pub legal_basis: Option<String>,
    /// Bắt buộc với căn cứ khác `consent` (1 tới 1000 ký tự): thoả thuận, văn bản luật hay lý do cụ thể. `None` ở bản
    /// sau giữ chi tiết của bản đang dùng khi căn cứ không đổi.
    pub basis_detail: Option<String>,
}

/// Thay đổi một mục đích; trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct PurposeChanges {
    /// Khoá mới: để gỡ trùng khoá trước khi gộp khách (module khác hỏi theo khoá cũ sẽ nhận `purpose_not_found`).
    pub key: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub active: Option<bool>,
}

/// Mục đích kèm thông báo hiện hành.
pub(crate) type PurposeWithNotice = (Purpose, Notice);

impl PrivacyService {
    /// Khai một mục đích, kèm phiên bản thông báo 1. Cần `privacy.purposes.manage` ở nút gốc.
    pub(crate) async fn create_purpose(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewPurpose,
    ) -> Result<PurposeWithNotice, Error> {
        staff(principal, &PURPOSES_MANAGE)?;
        let mut problems = Vec::new();
        let key = check_key(&mut problems, &input.key);
        let name = text(&mut problems, "name", &input.name, 1, 200);
        let description = text(&mut problems, "description", &input.description, 0, 5000);
        let (notice_text, kinds) = check_notice(&mut problems, &input.notice);
        let (legal_basis, basis_detail) = self.check_basis(&mut problems, &input.notice, None);
        invalid(problems)?;
        let at = Timestamp::now();
        let purpose = Purpose {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            key,
            name,
            description,
            version: 1,
            consent_from_version: 1,
            active: true,
            controller_id: tenant.id().as_uuid(),
            created_at: at,
            updated_at: at,
            legal_basis: legal_basis.clone(),
        };
        let notice = Notice {
            id: Uuid::now_v7(),
            tenant_id: purpose.tenant_id,
            purpose_id: purpose.id,
            version: 1,
            text: notice_text,
            data_kinds: kinds,
            sensitive: input.notice.sensitive,
            reconsent: false,
            created_at: at,
            created_by: Some(principal.user_id()),
            legal_basis,
            basis_detail,
        };
        let transaction = tenant.db().begin_write().await?;
        transaction
            .insert(purpose.clone())
            .exec()
            .await
            .map_err(|error| key_conflict(error, &purpose.key))?;
        transaction.insert(notice.clone()).exec().await?;
        let event = events::PurposeCreated(Change::created(PurposeSnapshot::from(&purpose)));
        let actor = Actor::from(principal);
        let subject = events::purpose_subject(purpose.id);
        self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        // Mục đích mới: hồ sơ đánh giá tác động đã nộp phải cập nhật ở mốc định kỳ kế tiếp.
        let reason = crate::dossier_updates::UpdateReason::NewPurpose;
        self.dossiers_need_update(&transaction, tenant, actor, reason, at).await?;
        transaction.commit().await?;
        Ok((purpose, notice))
    }

    /// Một trang mục đích (cũ trước theo mặc định thì `order=asc`), kèm thông báo hiện hành. Ai đăng nhập cũng xem
    /// được: chủ thể cần đọc trước khi đồng ý.
    pub(crate) async fn list_purposes(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<PurposeWithNotice>, Error> {
        let read = tenant.db().read();
        let purposes = read.find::<Purpose>().page(Purpose::ID, page).await?;
        let wanted: Vec<(Uuid, i32)> =
            purposes.data.iter().map(|purpose| (purpose.id, purpose.version)).collect();
        let notices = read
            .find::<Notice>()
            .filter(Notice::PURPOSE_ID.is_in(wanted.iter().map(|(id, _)| *id)))
            .all()
            .await?;
        let mut current: HashMap<(Uuid, i32), Notice> = notices
            .into_iter()
            .map(|notice| ((notice.purpose_id, notice.version), notice))
            .collect();
        let pagination = purposes.pagination;
        let mut data = Vec::new();
        for purpose in purposes.data {
            let notice = current.remove(&(purpose.id, purpose.version)).ok_or_else(|| {
                Error::internal("privacy: a purpose has no notice for its version")
            })?;
            data.push((purpose, notice));
        }
        Ok(Page { data, pagination })
    }

    /// Mục đích `id` kèm thông báo hiện hành.
    pub(crate) async fn get_purpose(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<PurposeWithNotice, Error> {
        let read = tenant.db().read();
        let purpose = read
            .find::<Purpose>()
            .filter(Purpose::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| purpose_not_found(id))?;
        let notice = read
            .find::<Notice>()
            .filter(Notice::PURPOSE_ID.eq(purpose.id))
            .filter(Notice::VERSION.eq(purpose.version))
            .one()
            .await?
            .ok_or_else(|| Error::internal("privacy: a purpose has no notice for its version"))?;
        Ok((purpose, notice))
    }

    /// Thông báo đang dùng của mục đích khoá `key`, cho người sắp đồng ý — kể cả người không đăng nhập (Luật 91/2025
    /// Điều 9 khoản 2: thông báo trước khi xử lý). `privacy.purpose_not_found`, như nhau (không cho biết khoá nào từng
    /// có), khi không có, đã tắt, hay thông báo chưa dùng để đồng ý được (`consent::check_grantable`): do khách đã gộp
    /// đăng (nêu bên kiểm soát khác) hay khoá đã đổi sau khi đăng.
    pub(crate) async fn notice_in_use(
        &self,
        tenant: &TenantContext,
        key: &str,
    ) -> Result<Notice, Error> {
        // Bản vừa commit: phiên bản trả ra được ghi kèm đồng ý ngay sau đó (bản sao trễ cho bản cũ → `notice_outdated`).
        let read = tenant.db().read_latest();
        let purpose = read
            .find::<Purpose>()
            .filter(Purpose::KEY.eq(key.to_owned()))
            .filter(Purpose::ACTIVE.eq(true))
            .one()
            .await?
            .filter(|purpose| {
                purpose.controller_id == purpose.tenant_id.as_uuid()
                    && purpose.consent_from_version <= purpose.version
            })
            .ok_or_else(|| purpose_key_not_found(key))?;
        read.find::<Notice>()
            .filter(Notice::PURPOSE_ID.eq(purpose.id))
            .filter(Notice::VERSION.eq(purpose.version))
            .one()
            .await?
            .ok_or_else(|| Error::internal("privacy: a purpose has no notice for its version"))
    }

    /// Đổi tên, mô tả, bật / tắt một mục đích. Cần `privacy.purposes.manage` ở nút gốc.
    pub(crate) async fn update_purpose(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: PurposeChanges,
        expected: Option<Timestamp>,
    ) -> Result<PurposeWithNotice, Error> {
        staff(principal, &PURPOSES_MANAGE)?;
        let mut problems = Vec::new();
        let key = changes.key.map(|key| check_key(&mut problems, &key));
        let name = changes.name.map(|name| text(&mut problems, "name", &name, 1, 200));
        let description = changes
            .description
            .map(|description| text(&mut problems, "description", &description, 0, 5000));
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let before = purpose_for_update(&transaction, id).await?;
        autoxide_kernel::unstable::version::require(before.updated_at, expected)?;
        let mut after = before.clone();
        after.key = key.unwrap_or(after.key);
        after.active = changes.active.unwrap_or(after.active);
        // Đổi khoá của mục đích đang bật thì `has_consent(khoá)` của module khác lặng lẽ trả lời theo mục đích khác:
        // chỉ đổi khi mục đích tắt (hay tắt cùng lệnh này).
        if after.key != before.key && after.active {
            return Err(Error::conflict(
                "privacy.purpose_active",
                "Turn purpose `{key}` off before changing its key.",
            )
            .with_param("key", &before.key));
        }
        // Khoá mới: module khác hỏi `has_consent` theo khoá, nên đồng ý đã cho dưới khoá cũ không được tự tính cho khoá
        // mới (đổi khoá rồi bật lại, hay tráo khoá hai mục đích). Mọi đồng ý cũ thôi tính; khách đăng phiên bản thông
        // báo mới rồi mới nhận đồng ý.
        if after.key != before.key {
            after.consent_from_version = before.version + 1;
        }
        after.name = name.unwrap_or(after.name);
        after.description = description.unwrap_or(after.description);
        after.updated_at = Timestamp::now();
        transaction
            .update::<Purpose>()
            .set(Purpose::KEY, after.key.clone())
            .set(Purpose::NAME, after.name.clone())
            .set(Purpose::DESCRIPTION, after.description.clone())
            .set(Purpose::ACTIVE, after.active)
            .set(Purpose::CONSENT_FROM_VERSION, after.consent_from_version)
            .set(Purpose::UPDATED_AT, after.updated_at)
            .filter(Purpose::ID.eq(id))
            .exec()
            .await
            .map_err(|error| key_conflict(error, &after.key))?;
        let notice = current_notice(&transaction, &after).await?;
        self.purpose_changed(&transaction, tenant, principal, &before, &after).await?;
        transaction.commit().await?;
        Ok((after, notice))
    }

    /// Đăng phiên bản thông báo mới cho mục đích `id` (nội dung, loại dữ liệu, có dữ liệu nhạy cảm). Đồng ý mới phải
    /// theo phiên bản mới. Bản mới đòi xin lại đồng ý (mặc định) thì đồng ý cho các bản trước thôi tính; chỉ sửa câu
    /// chữ thì giữ. Cần `privacy.purposes.manage` ở nút gốc.
    pub(crate) async fn publish_notice(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: NewNotice,
        expected: Option<Timestamp>,
    ) -> Result<PurposeWithNotice, Error> {
        staff(principal, &PURPOSES_MANAGE)?;
        let mut problems = Vec::new();
        let (notice_text, kinds) = check_notice(&mut problems, &input);
        // Lỗi nội dung báo ngay, trước khi mở transaction; lỗi `reconsent` và căn cứ (mặc định theo bản đang dùng) cần
        // bản đang dùng nên kiểm sau.
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let before = purpose_for_update(&transaction, id).await?;
        autoxide_kernel::unstable::version::require(before.updated_at, expected)?;
        let previous = current_notice(&transaction, &before).await?;
        let mut problems = Vec::new();
        let (legal_basis, basis_detail) = self.check_basis(&mut problems, &input, Some(&previous));
        invalid(problems)?;
        let controller = tenant.id().as_uuid();
        let material = material_change(
            &previous,
            &kinds,
            input.sensitive,
            before.controller_id != controller,
            previous.legal_basis != legal_basis,
        );
        let reconsent = match (input.reconsent, material) {
            (Some(false), Some(problem)) => return Err(Error::validation(vec![problem])),
            (Some(reconsent), _) => reconsent,
            (None, _) => true,
        };
        let mut after = before.clone();
        after.version = before.version + 1;
        if reconsent {
            after.consent_from_version = after.version;
        }
        // Khách đăng thông báo thì là bên kiểm soát nêu trong đó (cả với mục đích chuyển sang từ khách đã gộp).
        after.controller_id = controller;
        after.legal_basis = legal_basis.clone();
        after.updated_at = Timestamp::now();
        let notice = Notice {
            id: Uuid::now_v7(),
            tenant_id: before.tenant_id,
            purpose_id: id,
            version: after.version,
            text: notice_text,
            data_kinds: kinds,
            sensitive: input.sensitive,
            // Đúng điều đã xảy ra: đồng ý cho bản trước thôi tính (cả khi do lần đổi khoá trước đó).
            reconsent: after.consent_from_version == after.version,
            created_at: after.updated_at,
            created_by: Some(principal.user_id()),
            legal_basis,
            basis_detail,
        };
        transaction.insert(notice.clone()).exec().await?;
        transaction
            .update::<Purpose>()
            .set(Purpose::VERSION, after.version)
            .set(Purpose::CONSENT_FROM_VERSION, after.consent_from_version)
            .set(Purpose::CONTROLLER_ID, after.controller_id)
            .set(Purpose::LEGAL_BASIS, after.legal_basis.clone())
            .set(Purpose::UPDATED_AT, after.updated_at)
            .filter(Purpose::ID.eq(id))
            .exec()
            .await?;
        self.purpose_changed(&transaction, tenant, principal, &before, &after).await?;
        transaction.commit().await?;
        Ok((after, notice))
    }

    async fn purpose_changed(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        before: &Purpose,
        after: &Purpose,
    ) -> Result<(), Error> {
        let change = Change::updated(PurposeSnapshot::from(before), PurposeSnapshot::from(after));
        let event = events::PurposeUpdated(change);
        let subject = events::purpose_subject(after.id);
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, &event).await
    }

    /// Mọi phiên bản thông báo của mục đích `id`, mới trước theo mặc định.
    pub(crate) async fn list_notices(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Notice>, Error> {
        let read = tenant.db().read();
        if read.find::<Purpose>().filter(Purpose::ID.eq(id)).one().await?.is_none() {
            return Err(purpose_not_found(id));
        }
        read.find::<Notice>().filter(Notice::PURPOSE_ID.eq(id)).page(Notice::ID, page).await
    }

    /// Phiên bản `version` của thông báo của mục đích `id` (bản ghi mà `POST /purposes/{id}/notices` vừa tạo).
    pub(crate) async fn get_notice(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        version: i32,
    ) -> Result<Notice, Error> {
        let read = tenant.db().read();
        if read.find::<Purpose>().filter(Purpose::ID.eq(id)).one().await?.is_none() {
            return Err(purpose_not_found(id));
        }
        read.find::<Notice>()
            .filter(Notice::PURPOSE_ID.eq(id))
            .filter(Notice::VERSION.eq(version))
            .one()
            .await?
            .ok_or_else(|| {
                Error::not_found(
                    "privacy.notice_not_found",
                    "Purpose `{id}` has no notice version {version}.",
                )
                .with_param("id", id)
                .with_param("version", version)
            })
    }
}

/// Khoá mục đích: 1 tới 100 chữ thường, chữ số, `_`, `.`. Trả bản đã cắt khoảng trắng.
fn check_key(problems: &mut Vec<FieldError>, key: &str) -> String {
    let key = key.trim();
    let valid = (1..=100).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.');
    if !valid {
        problems.push(FieldError::new(
            "key",
            "format",
            "must be 1 to 100 lowercase letters, digits, `_` or `.`",
        ));
    }
    key.to_owned()
}

/// Vi phạm index unique (khách, khoá) thành 409 dễ hiểu; lỗi khác giữ nguyên.
fn key_conflict(error: Error, key: &str) -> Error {
    if is_unique_violation(&error) {
        Error::conflict(
            "privacy.purpose_key_taken",
            "A purpose with key `{key}` already exists. Choose another key.",
        )
        .with_param("key", key)
    } else {
        error
    }
}

impl PrivacyService {
    /// Căn cứ xử lý và chi tiết của một phiên bản thông báo (xem [`NewNotice::legal_basis`]); `previous`: bản đang dùng.
    fn check_basis(
        &self,
        problems: &mut Vec<FieldError>,
        notice: &NewNotice,
        previous: Option<&Notice>,
    ) -> (String, Option<String>) {
        let basis = notice
            .legal_basis
            .clone()
            .or_else(|| previous.map(|previous| previous.legal_basis.clone()))
            .unwrap_or_else(|| crate::rules::CONSENT_BASIS.to_owned());
        let allowed: Vec<&str> = self
            .rules
            .at(Timestamp::now())
            .legal_bases
            .iter()
            .filter(|basis| basis.purpose)
            .map(|basis| basis.key.as_str())
            .collect();
        crate::service::one_of(problems, "legal_basis", &basis, &allowed);
        if basis == crate::rules::CONSENT_BASIS {
            if notice.basis_detail.is_some() {
                problems.push(FieldError::new(
                    "basis_detail",
                    "forbidden",
                    "is only for a legal basis other than `consent`",
                ));
            }
            return (basis, None);
        }
        // Cùng căn cứ với bản đang dùng: giữ chi tiết của nó khi không nêu lại.
        let kept = previous
            .filter(|previous| previous.legal_basis == basis)
            .and_then(|previous| previous.basis_detail.clone());
        match notice.basis_detail.clone().or(kept) {
            Some(detail) => {
                let detail = text(problems, "basis_detail", &detail, 1, 1000);
                (basis, Some(detail))
            }
            None => {
                problems.push(FieldError::new(
                    "basis_detail",
                    "required",
                    "is required for a legal basis other than `consent`: name the agreement, the law or the reason",
                ));
                (basis, None)
            }
        }
    }
}

fn check_notice(problems: &mut Vec<FieldError>, notice: &NewNotice) -> (String, String) {
    let notice_text = text(problems, "notice", &notice.text, 1, 20_000);
    let kinds = data_kinds(problems, &notice.data_kinds);
    (notice_text, kinds)
}

/// Thay đổi trọng yếu máy tự thấy được giữa bản đang dùng và bản mới (Luật 91/2025 Điều 9 khoản 2 điểm a: người đó
/// phải biết rõ loại dữ liệu; Nghị định 356/2025 Điều 6 khoản 4: phải được báo khi có dữ liệu nhạy cảm): thêm loại dữ
/// liệu, bắt đầu có dữ liệu nhạy cảm, hay đổi bên kiểm soát (Điều 9 khoản 2 điểm b). Trả lỗi cho trường `reconsent`
/// nếu người đăng nói "chỉ sửa câu chữ"; `None`: không thấy (nội dung chữ thì người đăng tự đánh giá).
pub(crate) fn material_change(
    previous: &Notice,
    kinds: &str,
    sensitive: bool,
    new_controller: bool,
    new_basis: bool,
) -> Option<FieldError> {
    if new_basis {
        return Some(FieldError::new(
            "reconsent",
            "required",
            "must be true: the new version changes the legal basis",
        ));
    }
    let known = split_kinds(&previous.data_kinds);
    if split_kinds(kinds).iter().any(|kind| !known.contains(kind)) {
        return Some(FieldError::new(
            "reconsent",
            "required",
            "must be true: the new version adds kinds of personal data",
        ));
    }
    if sensitive && !previous.sensitive {
        return Some(FieldError::new(
            "reconsent",
            "required",
            "must be true: the new version adds sensitive personal data",
        ));
    }
    if new_controller {
        return Some(FieldError::new(
            "reconsent",
            "required",
            "must be true: the new version names another controller",
        ));
    }
    None
}

async fn purpose_for_update(transaction: &TenantTx, id: Uuid) -> Result<Purpose, Error> {
    transaction
        .find::<Purpose>()
        .filter(Purpose::ID.eq(id))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| purpose_not_found(id))
}

async fn current_notice(transaction: &TenantTx, purpose: &Purpose) -> Result<Notice, Error> {
    transaction
        .find::<Notice>()
        .filter(Notice::PURPOSE_ID.eq(purpose.id))
        .filter(Notice::VERSION.eq(purpose.version))
        .one()
        .await?
        .ok_or_else(|| Error::internal("privacy: a purpose has no notice for its version"))
}

pub(crate) fn purpose_key_not_found(key: &str) -> Error {
    Error::not_found("privacy.purpose_not_found", "There is no purpose `{id}`.")
        .with_param("id", key)
}

pub(crate) fn purpose_not_found(id: Uuid) -> Error {
    Error::not_found("privacy.purpose_not_found", "There is no purpose `{id}`.")
        .with_param("id", id)
}

/// Loại dữ liệu của một thông báo, cho câu trả lời.
pub(crate) fn notice_kinds(notice: &Notice) -> Vec<String> {
    split_kinds(&notice.data_kinds)
}
