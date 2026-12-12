//! Mục đích xử lý, nội dung thông báo theo phiên bản, sổ đồng ý / rút đồng ý (Luật 91/2025/QH15 Điều 9, 10; Nghị
//! định 356/2025/NĐ-CP Điều 6).
//!
//! Sổ đồng ý chỉ THÊM dòng (`privacy_consent`), không có lệnh sửa hay xoá dòng: lịch sử là bằng chứng. Trạng thái hiện
//! tại (`privacy_consent_state`) cập nhật trong CÙNG transaction, để hỏi "còn đồng ý không" bằng một lần đọc.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::Consents;
use crate::entity::{Consent, ConsentState, Notice, Purpose};
use crate::events::{self, ConsentSnapshot, PurposeSnapshot};
use crate::permissions::{CONSENTS_READ, CONSENTS_RECORD, PURPOSES_MANAGE};
use crate::service::{PrivacyService, data_kinds, invalid, now, one_of, split_kinds, staff, text};

/// Kênh chính chủ tự ghi qua API.
pub(crate) const SELF_CHANNELS: [&str; 3] = ["web", "app", "api"];
/// Kênh nhân sự ghi thay (Nghị định 356/2025 Điều 6 khoản 1: văn bản, cuộc gọi ghi âm, tin nhắn, thư điện tử…).
pub(crate) const STAFF_CHANNELS: [&str; 5] = ["paper", "call", "sms", "email", "other"];
/// Kênh của việc rút đồng ý khi đóng một yêu cầu rút đồng ý.
pub(crate) const REQUEST_CHANNEL: &str = "request";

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

/// Một lần đồng ý / rút đồng ý cần ghi.
#[derive(Debug, Clone)]
pub(crate) struct ConsentInput {
    pub purpose_id: Uuid,
    pub granted: bool,
    /// Phiên bản thông báo người đó đã đọc; đồng ý phải là phiên bản hiện hành.
    pub notice_version: i32,
    pub channel: String,
    pub evidence: Option<String>,
}

/// Mục đích kèm thông báo hiện hành.
pub(crate) type PurposeWithNotice = (Purpose, Notice);

/// Trạng thái đồng ý hiện tại của một người với một mục đích, kèm câu trả lời "còn tính không" — cùng một quy tắc với
/// `Consents::has_consent` ([`counts`]), để REST, MCP và module khác luôn trả lời như nhau.
#[derive(Debug, Clone)]
pub(crate) struct CurrentConsent {
    pub state: ConsentState,
    /// Đồng ý còn tính lúc này: đúng điều `has_consent` trả lời.
    pub effective: bool,
    /// Câu trả lời gần nhất là đồng ý nhưng không còn tính trong khi mục đích vẫn bật: phải hỏi lại người đó theo
    /// thông báo đang dùng.
    pub reconsent_required: bool,
}

impl CurrentConsent {
    pub(crate) fn of(state: ConsentState, purpose: &Purpose) -> Self {
        let effective = counts(purpose, &state);
        let reconsent_required = state.granted && purpose.active && !effective;
        CurrentConsent { state, effective, reconsent_required }
    }
}

/// Một lần đồng ý còn tính khi: câu trả lời gần nhất là đồng ý; mục đích đang bật; thông báo đang dùng do chính khách
/// này đăng (mục đích chuyển sang từ khách đã gộp thì chưa — Luật 91/2025 Điều 9 khoản 2 điểm b); và người đó đồng ý
/// với một phiên bản chưa bị thay bởi thông báo đổi trọng yếu hay lần đổi khoá (`consent_from_version` — Điều 9
/// khoản 2: đồng ý chỉ có hiệu lực khi biết rõ loại dữ liệu, mục đích, bên kiểm soát, quyền).
pub(crate) fn counts(purpose: &Purpose, state: &ConsentState) -> bool {
    state.purpose_id == purpose.id
        && state.granted
        && purpose.active
        && purpose.controller_id == purpose.tenant_id.as_uuid()
        && state.notice_version >= purpose.consent_from_version
        // Luôn đúng khi hai bản đọc cùng lúc (đồng ý ghi theo bản đang dùng; bản chỉ tăng). Hai bản đọc lệch nhau thì
        // chặn ghép mục đích đọc trước với một lần đồng ý theo bản đăng sau đó — có thể sau một lần đổi khoá, khi
        // khoá đã hỏi không còn chỉ mục đích này.
        && state.notice_version <= purpose.version
}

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
        invalid(problems)?;
        let at = now();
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

    /// Đổi tên, mô tả, bật / tắt một mục đích. Cần `privacy.purposes.manage` ở nút gốc.
    pub(crate) async fn update_purpose(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: PurposeChanges,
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
        after.updated_at = now();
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
    ) -> Result<PurposeWithNotice, Error> {
        staff(principal, &PURPOSES_MANAGE)?;
        let mut problems = Vec::new();
        let (notice_text, kinds) = check_notice(&mut problems, &input);
        // Lỗi nội dung báo ngay, trước khi mở transaction; lỗi `reconsent` cần bản đang dùng nên kiểm sau.
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let before = purpose_for_update(&transaction, id).await?;
        let previous = current_notice(&transaction, &before).await?;
        let controller = tenant.id().as_uuid();
        let material =
            material_change(&previous, &kinds, input.sensitive, before.controller_id != controller);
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
        after.updated_at = now();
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
        };
        transaction.insert(notice.clone()).exec().await?;
        transaction
            .update::<Purpose>()
            .set(Purpose::VERSION, after.version)
            .set(Purpose::CONSENT_FROM_VERSION, after.consent_from_version)
            .set(Purpose::CONTROLLER_ID, after.controller_id)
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

    /// Chính chủ đồng ý hay rút đồng ý.
    pub(crate) async fn record_own_consent(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: ConsentInput,
    ) -> Result<CurrentConsent, Error> {
        crate::requests::require_person(principal)?;
        let mut problems = Vec::new();
        one_of(&mut problems, "channel", &input.channel, &SELF_CHANNELS);
        if input.evidence.is_some() {
            problems.push(FieldError::new(
                "evidence",
                "not_allowed",
                "is only for consents recorded by staff on behalf of a person",
            ));
        }
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let state = self
            .append_consent(&transaction, tenant, principal, principal.user_id(), input)
            .await?;
        transaction.commit().await?;
        Ok(state)
    }

    /// Nhân sự ghi thay đồng ý / rút đồng ý nhận qua kênh khác (giấy, cuộc gọi…). Cần `privacy.consents.record` ở
    /// nút gốc.
    pub(crate) async fn record_consent_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        user_id: Uuid,
        input: ConsentInput,
    ) -> Result<CurrentConsent, Error> {
        staff(principal, &CONSENTS_RECORD)?;
        let mut problems = Vec::new();
        one_of(&mut problems, "channel", &input.channel, &STAFF_CHANNELS);
        if let Some(evidence) = &input.evidence {
            text(&mut problems, "evidence", evidence, 1, 500);
        }
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let state = self.append_consent(&transaction, tenant, principal, user_id, input).await?;
        transaction.commit().await?;
        Ok(state)
    }

    /// Ghi một dòng vào sổ đồng ý và cập nhật trạng thái hiện tại, trong `transaction` của người gọi.
    pub(crate) async fn append_consent(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        user_id: Uuid,
        input: ConsentInput,
    ) -> Result<CurrentConsent, Error> {
        let purpose = transaction
            .find::<Purpose>()
            .filter(Purpose::ID.eq(input.purpose_id))
            // Khoá chia sẻ: lệnh đăng phiên bản mới / tắt mục đích (khoá ghi) phải chờ lần ghi đồng ý này xong, và
            // ngược lại — không thể lưu đồng ý theo phiên bản vừa bị thay.
            .for_share()
            .one()
            .await?
            .ok_or_else(|| purpose_not_found(input.purpose_id))?;
        if input.granted {
            if !purpose.active {
                return Err(Error::conflict(
                    "privacy.purpose_inactive",
                    "The purpose `{key}` is turned off and takes no new consent.",
                )
                .with_param("key", &purpose.key));
            }
            // Mục đích chuyển sang từ khách đã gộp: thông báo hiện hành nêu bên kiểm soát khác (Luật 91/2025 Điều 9
            // khoản 2 điểm b) — khách này phải đăng thông báo của mình trước.
            if purpose.controller_id != tenant.id().as_uuid() {
                return Err(Error::conflict(
                    "privacy.notice_of_other_controller",
                    "The notice of `{key}` was published by another tenant that was merged into this one. Publish \
                     your own notice version before asking for consent.",
                )
                .with_param("key", &purpose.key));
            }
            // Khoá đã đổi: thông báo đang dùng nói về mục đích dưới khoá cũ — phải đăng bản mới trước.
            if purpose.consent_from_version > purpose.version {
                return Err(Error::conflict(
                    "privacy.notice_required",
                    "The key of `{key}` changed after its notice was published. Publish a new notice version before \
                     asking for consent.",
                )
                .with_param("key", &purpose.key));
            }
            // Đồng ý chỉ có hiệu lực khi người đó biết rõ nội dung (Luật 91/2025 Điều 9 khoản 2): phải là bản hiện
            // hành, không phải bản cũ họ từng thấy.
            if input.notice_version != purpose.version {
                return Err(Error::conflict(
                    "privacy.notice_outdated",
                    "The notice of `{key}` is now version {version}. Show it to the person and send that version.",
                )
                .with_param("key", &purpose.key)
                .with_param("version", purpose.version));
            }
        }
        let at = now();
        let tenant_key = TenantKey::new(tenant.id());
        // Trạng thái hiện tại TRƯỚC: upsert khoá dòng (người, mục đích), nên lần ghi đồng thời thứ hai chờ tới khi lần
        // đầu commit — rồi mới sinh ID của dòng sổ, nên thứ tự ID trong sổ đúng thứ tự trạng thái. Nhiều máy lệch đồng
        // hồ vẫn có thể đảo thứ tự ID: trạng thái hiện tại mới là nguồn đúng.
        let state = ConsentState {
            id: Uuid::now_v7(),
            tenant_id: tenant_key,
            user_id,
            purpose_id: purpose.id,
            granted: input.granted,
            notice_version: purpose.version,
            channel: input.channel.clone(),
            updated_at: at,
        };
        transaction
            .insert(state.clone())
            .on_conflict_update(
                [
                    ConsentState::TENANT_ID.key(),
                    ConsentState::USER_ID.key(),
                    ConsentState::PURPOSE_ID.key(),
                ],
                [
                    ConsentState::GRANTED.updated(),
                    ConsentState::NOTICE_VERSION.updated(),
                    ConsentState::CHANNEL.updated(),
                    ConsentState::UPDATED_AT.updated(),
                ],
            )
            .exec()
            .await?;
        // ID và thời điểm của dòng sổ lấy SAU upsert (sau khi chờ khoá), để thứ tự sổ theo đúng thứ tự trạng thái.
        let recorded_at = now();
        let record = Consent {
            id: Uuid::now_v7(),
            tenant_id: tenant_key,
            user_id,
            purpose_id: purpose.id,
            notice_version: purpose.version,
            granted: input.granted,
            channel: input.channel,
            recorded_by: Some(principal.user_id()),
            evidence: input.evidence.map(|evidence| evidence.trim().to_owned()),
            recorded_at,
        };
        transaction.insert(record.clone()).exec().await?;
        let snapshot = ConsentSnapshot {
            id: record.id,
            user_id,
            purpose_id: purpose.id,
            purpose_key: purpose.key.clone(),
            granted: record.granted,
            notice_version: record.notice_version,
            channel: record.channel.clone(),
        };
        let event = events::ConsentRecorded(Change::created(snapshot));
        let subject = events::purpose_subject(purpose.id);
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, &event).await?;
        // Đọc lại trong transaction: trạng thái có thể đã có từ trước (giữ ID cũ).
        let state = transaction
            .find::<ConsentState>()
            .filter(ConsentState::USER_ID.eq(user_id))
            .filter(ConsentState::PURPOSE_ID.eq(purpose.id))
            .one()
            .await?
            .ok_or_else(|| Error::internal("privacy: consent state missing after upsert"))?;
        // `purpose` khoá chia sẻ tới cuối transaction: không lệnh nào đổi nó giữa chừng, nên câu trả lời đúng lúc commit.
        Ok(CurrentConsent::of(state, &purpose))
    }

    /// Trạng thái đồng ý hiện tại của `user_id`, một dòng mỗi mục đích đã từng trả lời. Chính chủ, hay nhân sự có
    /// `privacy.consents.read` ở nút gốc.
    pub(crate) async fn list_consents(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        user_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<CurrentConsent>, Error> {
        own_or(principal, user_id)?;
        // `read_latest()` như `has_consent`: `effective` phải đúng câu trả lời module khác nhận, kể cả ngay sau một lần
        // rút đồng ý (bản sao đọc có thể trễ). Danh sách của một người, theo index: rẻ.
        let read = tenant.db().read_latest();
        let states = read
            .find::<ConsentState>()
            .filter(ConsentState::USER_ID.eq(user_id))
            .page(ConsentState::ID, page)
            .await?;
        let ids: std::collections::BTreeSet<Uuid> =
            states.data.iter().map(|state| state.purpose_id).collect();
        let purposes: HashMap<Uuid, Purpose> = read
            .find::<Purpose>()
            .filter(Purpose::ID.is_in(ids))
            .all()
            .await?
            .into_iter()
            .map(|purpose| (purpose.id, purpose))
            .collect();
        // Đọc lại các trạng thái SAU mục đích, cùng thứ tự với `has_consent` (lý do ở đó): ghép trạng thái đọc trước với
        // mục đích đọc sau có thể ra `effective` chưa từng đúng lúc nào. Trạng thái giữ ID khi cập nhật; dòng đã xoá
        // (người dùng bị xoá) thì bỏ khỏi trang.
        let page_ids: Vec<Uuid> = states.data.iter().map(|state| state.id).collect();
        let mut fresh: HashMap<Uuid, ConsentState> = read
            .find::<ConsentState>()
            .filter(ConsentState::USER_ID.eq(user_id))
            .filter(ConsentState::ID.is_in(page_ids))
            .all()
            .await?
            .into_iter()
            .map(|state| (state.id, state))
            .collect();
        let pagination = states.pagination;
        let mut data = Vec::with_capacity(states.data.len());
        for listed in states.data {
            let Some(state) = fresh.remove(&listed.id) else {
                continue;
            };
            // Mục đích đã chuyển sang khách khác (gộp khách) mà trạng thái còn ở lại: không tính, không hỏi lại được.
            data.push(match purposes.get(&state.purpose_id) {
                Some(purpose) => CurrentConsent::of(state, purpose),
                None => CurrentConsent { state, effective: false, reconsent_required: false },
            });
        }
        Ok(Page { data, pagination })
    }

    /// Sổ đồng ý / rút đồng ý của `user_id`, mới trước theo mặc định. Chính chủ, hay nhân sự có
    /// `privacy.consents.read` ở nút gốc.
    pub(crate) async fn consent_history(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        user_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Consent>, Error> {
        own_or(principal, user_id)?;
        tenant
            .db()
            .read()
            .find::<Consent>()
            .filter(Consent::USER_ID.eq(user_id))
            .page(Consent::ID, page)
            .await
    }
}

/// Chính chủ, hoặc nhân sự có `privacy.consents.read` ở nút gốc.
fn own_or(principal: &Principal, user_id: Uuid) -> Result<(), Error> {
    if principal.user_id() == user_id { Ok(()) } else { staff(principal, &CONSENTS_READ) }
}

#[autoxide_kernel::async_trait]
impl Consents for PrivacyService {
    async fn has_consent(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        purpose: &str,
    ) -> Result<bool, Error> {
        // `read_latest()`: quyết định xử lý dữ liệu dựa vào đây; bản sao trễ có thể chưa thấy lần rút đồng ý vừa ghi.
        let read = tenant.db().read_latest();
        let found = read
            .find::<Purpose>()
            .filter(Purpose::KEY.eq(purpose.to_owned()))
            .one()
            .await?
            .ok_or_else(|| {
                Error::not_found("privacy.purpose_not_found", "There is no purpose `{id}`.")
                    .with_param("id", purpose)
            })?;
        // Mục đích đọc TRƯỚC trạng thái (hai câu, không cùng một thời điểm), và câu trả lời ghép hai bản đó — đúng tại
        // một thời điểm có thật: trạng thái có từ trước câu đọc mục đích thì đúng lúc đọc mục đích; trạng thái ghi sau
        // đó đã qua `append_consent`, hàm kiểm mục đích bật, bên kiểm soát và phiên bản lúc ghi (dưới khoá), và
        // `consent_from_version` chỉ tăng — nên đúng lúc ghi, miễn khoá chưa đổi giữa chừng: đổi khoá buộc đăng bản
        // mới trước khi nhận đồng ý, nên `counts` từ chối đồng ý theo bản mới hơn bản đã đọc. Đọc mục đích sau trạng
        // thái thì sai: mục đích bật lại được, ghép với một lần đồng ý đã rút ngay sau câu đọc trạng thái.
        let state = read
            .find::<ConsentState>()
            .filter(ConsentState::USER_ID.eq(user_id))
            .filter(ConsentState::PURPOSE_ID.eq(found.id))
            .one()
            .await?;
        Ok(state.is_some_and(|state| counts(&found, &state)))
    }
}

/// Sổ đồng ý của người dùng, cho bản xuất dữ liệu cá nhân.
pub(crate) async fn export(tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
    let read = tenant.db().read();
    let records = read
        .find::<Consent>()
        .filter(Consent::USER_ID.eq(user_id))
        .order_asc(Consent::ID)
        .all()
        .await?;
    let ids: std::collections::BTreeSet<Uuid> =
        records.iter().map(|record| record.purpose_id).collect();
    let purposes = read.find::<Purpose>().filter(Purpose::ID.is_in(ids)).all().await?;
    let keys: HashMap<Uuid, String> =
        purposes.into_iter().map(|purpose| (purpose.id, purpose.key)).collect();
    let records: Vec<Value> = records
        .iter()
        .map(|record| {
            json!({
                "purpose": keys.get(&record.purpose_id),
                "granted": record.granted,
                "notice_version": record.notice_version,
                "channel": record.channel,
                "recorded_at": record.recorded_at,
            })
        })
        .collect();
    Ok(Value::Array(records))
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
) -> Option<FieldError> {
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

pub(crate) fn purpose_not_found(id: Uuid) -> Error {
    Error::not_found("privacy.purpose_not_found", "There is no purpose `{id}`.")
        .with_param("id", id)
}

/// Loại dữ liệu của một thông báo, cho câu trả lời.
pub(crate) fn notice_kinds(notice: &Notice) -> Vec<String> {
    split_kinds(&notice.data_kinds)
}
