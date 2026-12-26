//! Sổ đồng ý / rút đồng ý (Luật 91/2025/QH15 Điều 9, 10; Nghị định 356/2025/NĐ-CP Điều 6). Mục đích và thông báo ở
//! `purposes.rs`; chủ thể không có tài khoản ở `subjects.rs`; trẻ em ở `children.rs`.
//!
//! Sổ đồng ý chỉ THÊM dòng (`privacy_consent`), không có lệnh sửa hay xoá dòng: lịch sử là bằng chứng (phần kèm có hạn
//! sau khi người đó bị xoá: `consent_proof.rs`). Trạng thái hiện
//! tại (`privacy_consent_state`) cập nhật trong CÙNG transaction, để hỏi "còn đồng ý không" bằng một lần đọc.
//!
//! Hai bên có thể trả lời cho một chủ thể: chính người đó (`granted`) và cha, mẹ, người giám hộ (`guardian_granted`).
//! Đồng ý của mỗi bên chỉ đặt cột của bên đó; RÚT đồng ý của bất kỳ bên nào (cả link rút trong thư) đặt cả hai về
//! `false` — chặt hơn: sau một lần rút, phải xin lại mọi đồng ý cần có.

use std::collections::HashMap;

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::children::Requires;
use crate::entity::{Consent, ConsentState, Purpose};
use crate::events::{self, ConsentSnapshot};
use crate::permissions::{CONSENTS_READ, CONSENTS_RECORD};
use crate::purposes::purpose_not_found;
use crate::restrictions::Stops;
use crate::service::{PrivacyService, invalid, one_of, staff, text};

/// Loại đối tượng "tài khoản người dùng" trong sổ đối tượng của kernel.
pub(crate) const ACCOUNT: &str = "auth.user";
/// Kênh chính chủ tự ghi qua API.
pub(crate) const SELF_CHANNELS: [&str; 3] = ["web", "app", "api"];
/// Kênh nhân sự ghi thay (Nghị định 356/2025 Điều 6 khoản 1: văn bản, cuộc gọi ghi âm, tin nhắn, thư điện tử…).
pub(crate) const STAFF_CHANNELS: [&str; 5] = ["paper", "call", "sms", "email", "other"];
/// Kênh của việc rút đồng ý khi đóng một yêu cầu rút đồng ý.
pub(crate) const REQUEST_CHANNEL: &str = "request";
/// Kênh của việc rút đồng ý qua link trong thư (`POST /privacy/withdrawals`).
pub(crate) const LINK_CHANNEL: &str = "link";
/// Hai máy chủ của cùng hệ thống được lệch giờ tới chừng này mà thứ tự "nói không" / "agent xin" vẫn không bị hiểu ngược: lúc xin do kernel
/// ghi, module không xếp hàng được với nó. Trong khoảng này thì coi như lời từ chối đến SAU — agent xin lại sau vài phút là được, còn ghi đè ý
/// chí của người ta thì không gỡ được. Rộng hơn nhiều so với lệch thường gặp của máy có NTP (dưới một giây).
pub(crate) const CLOCK_SKEW: Duration = Duration::from_mins(5);
/// Quan hệ của người đồng ý thay trẻ em: cha / mẹ, người giám hộ, người do Toà án chỉ định (Bộ luật Dân sự 2015 Điều
/// 136 khoản 1–3).
pub(crate) const GUARDIAN_RELATIONS: [&str; 3] = ["parent", "guardian", "court_appointed"];

/// Cha, mẹ, người giám hộ như người gọi REST / MCP nêu, chưa kiểm (`relation` thuộc [`GUARDIAN_RELATIONS`]: kiểm cùng
/// các trường khác, báo mọi lỗi một lần). Module khác đi qua `autoxide_kernel::privacy::Guardian`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Guardian {
    pub relation: String,
    pub name: String,
}

impl Guardian {
    pub(crate) fn new(relation: impl Into<String>, name: impl Into<String>) -> Self {
        Guardian { relation: relation.into(), name: name.into() }
    }
}

/// Ai trả lời.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Party {
    /// Chính chủ thể.
    Subject,
    /// Cha, mẹ hay người giám hộ trả lời thay (trẻ em).
    Guardian(Guardian),
    /// Link rút đồng ý trong thư: không biết ai bấm; chỉ rút được.
    Link,
}

impl Party {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Party::Subject => "subject",
            Party::Guardian(_) => "guardian",
            Party::Link => "link",
        }
    }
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
    pub party: Party,
}

/// Ai ghi dòng sổ: người đăng nhập (chính chủ hay nhân sự), module khác, hay người bấm link rút (không đăng nhập).
#[derive(Clone, Copy)]
pub(crate) enum Recorder<'a> {
    Principal(&'a Principal),
    Module,
    Public,
}

impl<'a> Recorder<'a> {
    pub(crate) fn actor(self) -> Actor {
        match self {
            Recorder::Principal(principal) => Actor::from(principal),
            Recorder::Module => Actor::system(),
            Recorder::Public => Actor::public(),
        }
    }

    /// AI agent đang ghi: client gọi qua MCP (dù bằng credential của người) hay credential loại agent.
    pub(crate) fn agent(self) -> Option<&'a Principal> {
        match self {
            Recorder::Principal(principal)
                if principal.via_mcp() || principal.actor_kind() == ActorKind::Agent =>
            {
                Some(principal)
            }
            _ => None,
        }
    }

    pub(crate) fn user_id(self) -> Option<Uuid> {
        match self {
            Recorder::Principal(principal) => Some(principal.user_id()),
            Recorder::Module | Recorder::Public => None,
        }
    }
}

/// Trạng thái đồng ý hiện tại của một người với một mục đích, kèm câu trả lời "còn tính không" — cùng một quy tắc với
/// `Consents::has_consent` ([`counts_for`]), để REST, MCP và module khác luôn trả lời như nhau.
#[derive(Debug, Clone)]
pub(crate) struct CurrentConsent {
    pub state: ConsentState,
    /// Đồng ý cần có với người này lúc này (trẻ em: thêm cha mẹ / người giám hộ).
    pub requires: Requires,
    /// Đồng ý còn tính lúc này: đúng điều `has_consent` trả lời.
    pub effective: bool,
    /// Có câu trả lời gần nhất là đồng ý nhưng không còn tính trong khi mục đích vẫn bật: phải hỏi lại (người đó, hay
    /// với trẻ em cả cha mẹ / người giám hộ — xem `requires`) theo thông báo đang dùng.
    pub reconsent_required: bool,
}

impl CurrentConsent {
    pub(crate) fn of(state: ConsentState, purpose: &Purpose, requires: Requires) -> Self {
        let effective = counts_for(purpose, &state, requires);
        let answered = state.granted || state.guardian_granted;
        let reconsent_required = answered && purpose.active && !effective;
        CurrentConsent { state, requires, effective, reconsent_required }
    }

    /// Người đó đang hạn chế / phản đối xử lý cho mục đích này: đồng ý không tính (không phải "xin lại").
    fn restricted(mut self, restricted: bool) -> Self {
        self.effective &= !restricted;
        self
    }
}

/// Một lần đồng ý của CHÍNH chủ thể còn tính khi: câu trả lời gần nhất là đồng ý; mục đích đang bật; thông báo đang
/// dùng do chính khách này đăng (mục đích chuyển sang từ khách đã gộp thì chưa — Luật 91/2025 Điều 9 khoản 2 điểm b);
/// và người đó đồng ý với một phiên bản chưa bị thay bởi thông báo đổi trọng yếu hay lần đổi khoá
/// (`consent_from_version` — Điều 9 khoản 2: đồng ý chỉ có hiệu lực khi biết rõ loại dữ liệu, mục đích, bên kiểm soát,
/// quyền).
/// Áp cho đúng những bên `requires` đòi: trẻ em cần đồng ý của cha mẹ / người giám hộ, từ một độ tuổi thêm
/// đồng ý của chính trẻ (`children.rs`). Mỗi câu trả lời cần có phải là đồng ý cho một phiên bản còn tính.
///
/// Mục đích không dựa trên đồng ý (`legal_basis` khác `consent`): không cần câu trả lời nào — chỉ cần mục đích bật và
/// thông báo do chính khách này đăng.
pub(crate) fn counts_for(purpose: &Purpose, state: &ConsentState, requires: Requires) -> bool {
    let valid = |granted: bool, version: Option<i32>| {
        granted
            && version.is_some_and(|version| {
                version >= purpose.consent_from_version
                    // Luôn đúng khi hai bản đọc cùng lúc (đồng ý ghi theo bản đang dùng; bản chỉ tăng). Hai bản đọc
                    // lệch nhau thì chặn ghép mục đích đọc trước với một lần đồng ý theo bản đăng sau đó — có thể sau
                    // một lần đổi khoá, khi khoá đã hỏi không còn chỉ mục đích này.
                    && version <= purpose.version
            })
    };
    let own = valid(state.granted, Some(state.notice_version));
    let guardian = valid(state.guardian_granted, state.guardian_notice_version);
    let answers = match requires {
        Requires::Subject => own,
        Requires::Guardian => guardian,
        Requires::GuardianAndSubject => guardian && own,
    };
    state.purpose_id == purpose.id && in_force(purpose) && (answers || !needs_consent(purpose))
}

/// Mục đích đang bật và thông báo đang dùng do chính khách này đăng.
pub(crate) fn in_force(purpose: &Purpose) -> bool {
    purpose.active && purpose.controller_id == purpose.tenant_id.as_uuid()
}

/// Mục đích dựa trên đồng ý của chủ thể (căn cứ `consent`).
pub(crate) fn needs_consent(purpose: &Purpose) -> bool {
    purpose.legal_basis == crate::rules::CONSENT_BASIS
}

/// Mốc gỡ hạn chế: lần đồng ý SỚM nhất trong các bên `requires` đòi (trẻ em: cả cha mẹ / người giám hộ lẫn trẻ khi
/// cần). Một yêu cầu hạn chế / phản đối ghi TRƯỚC mốc này đã bị gỡ cho mục đích ấy (`restrictions.rs`) — tức mọi bên
/// bắt buộc đều đã đồng ý lại sau nó; một bên không bắt buộc (người giám hộ của người
/// thành niên) không gỡ được gì. `None`: thiếu một bên bắt buộc.
pub(crate) fn consented_at(state: &ConsentState, requires: Requires) -> Option<Timestamp> {
    let own = state.granted.then_some(state.updated_at);
    let guardian = state.guardian_updated_at.filter(|_| state.guardian_granted);
    match requires {
        Requires::Subject => own,
        Requires::Guardian => guardian,
        // Lần SỚM hơn: phải mọi bên bắt buộc cùng đồng ý sau yêu cầu thì mới gỡ nó.
        Requires::GuardianAndSubject => own.zip(guardian).map(|(own, guardian)| own.min(guardian)),
    }
}

impl PrivacyService {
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
        if crate::settle::account_is_here(principal) {
            self.settle_later(&transaction, tenant, principal.user_id()).await?;
        }
        transaction.commit().await?;
        Ok(state)
    }

    /// Nhân sự ghi thay đồng ý / rút đồng ý nhận qua kênh khác (giấy, cuộc gọi…), của người đó hay của cha mẹ /
    /// người giám hộ. `subject_id`: ID người dùng hay ID chủ thể (`subjects.rs`). Cần `privacy.consents.record` ở nút
    /// gốc.
    pub(crate) async fn record_consent_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        subject_id: Uuid,
        input: ConsentInput,
    ) -> Result<CurrentConsent, Error> {
        staff(principal, &CONSENTS_RECORD)?;
        let mut problems = Vec::new();
        one_of(&mut problems, "channel", &input.channel, &STAFF_CHANNELS);
        check_recorded(&mut problems, &input);
        invalid(problems)?;
        self.require_someone(tenant, subject_id).await?;
        let transaction = tenant.db().begin_write().await?;
        let state = self
            .append(&transaction, tenant, Recorder::Principal(principal), subject_id, input)
            .await?;
        self.settle_later(&transaction, tenant, subject_id).await?;
        transaction.commit().await?;
        Ok(state)
    }

    /// `subject_id` là chủ thể không tài khoản đã đăng ký, hay một tài khoản còn đó. Tài khoản đã xoá thì 404: ghi thêm cho ID ấy là lưu tên
    /// và giấy tờ không có hạn (`consent_proof.rs` đã chạy xong lúc xoá). App không có module tài khoản thì không hỏi được.
    /// Đọc bản vừa commit ở cả hai chỗ (`ResourceResolver::resolve`). Không hỏi khi module khác ghi: nó tự biết nó ghi cho ai.
    pub(crate) async fn require_someone(
        &self,
        tenant: &TenantContext,
        subject_id: Uuid,
    ) -> Result<(), Error> {
        if self.account_exists(tenant, subject_id).await? {
            return Ok(());
        }
        Err(crate::subjects::subject_not_found(subject_id))
    }

    /// `subject_id` không phải một tài khoản đã xoá: là chủ thể không tài khoản, hay tài khoản còn đó. Người dùng có dòng chủ thể (ngày
    /// sinh) vẫn phải hỏi tài khoản: dòng ấy dọn sau câu trả lời của họ (`forget.rs`).
    pub(crate) async fn account_exists(
        &self,
        tenant: &TenantContext,
        subject_id: Uuid,
    ) -> Result<bool, Error> {
        if !self.resources.knows(ACCOUNT) {
            return Ok(true);
        }
        let without_account = tenant
            .db()
            .read_latest()
            .find::<crate::entity::Subject>()
            .filter(crate::entity::Subject::SUBJECT_ID.eq(subject_id))
            .filter(crate::entity::Subject::KIND.ne(crate::subjects::USER.to_owned()))
            .exists()
            .await?;
        let id = subject_id.to_string();
        Ok(without_account || self.resources.resolve(tenant, ACCOUNT, &id).await?.is_some())
    }

    /// Module khác ghi thay (`SubjectConsents::record_subject_consent` của kernel): kênh rộng hơn nhân sự (form web của
    /// module; `ConsentChannel` chỉ có giá trị hợp lệ), người ghi là hệ thống.
    pub(crate) async fn record_consent_by_module(
        &self,
        tenant: &TenantContext,
        subject_id: Uuid,
        input: ConsentInput,
    ) -> Result<CurrentConsent, Error> {
        let mut problems = Vec::new();
        check_recorded(&mut problems, &input);
        invalid(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let state = self.append(&transaction, tenant, Recorder::Module, subject_id, input).await?;
        transaction.commit().await?;
        Ok(state)
    }

    /// Ghi một dòng sổ do người đăng nhập `principal` ghi, trong `transaction` của người gọi.
    pub(crate) async fn append_consent(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        subject_id: Uuid,
        input: ConsentInput,
    ) -> Result<CurrentConsent, Error> {
        self.append(transaction, tenant, Recorder::Principal(principal), subject_id, input).await
    }

    /// Ghi một dòng vào sổ đồng ý và cập nhật trạng thái hiện tại, trong `transaction` của người gọi.
    pub(crate) async fn append(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        by: Recorder<'_>,
        subject_id: Uuid,
        input: ConsentInput,
    ) -> Result<CurrentConsent, Error> {
        let agent = by.agent();
        let approval = agent.and_then(Principal::approval).cloned();
        // Chốt chung cho mọi đường (REST, MCP, GraphQL): agent không tự ghi "đồng ý" cho ai, kể cả cho chủ của nó — sự đồng
        // ý phải là ý chí của chính người đó (Luật 91/2025/QH15 Điều 9 khoản 2), nên một người phải duyệt. RÚT thì không bao giờ chờ.
        if input.granted && agent.is_some() && approval.is_none() {
            return Err(approval_required());
        }
        // Xếp hàng với yêu cầu rút / hạn chế / phản đối đang ghi (`insert_request`): yêu cầu nào commit trước thì `Stops::of` thấy, yêu
        // cầu ghi sau thì chờ lần này xong. Cả lần RÚT cũng giữ: để lệnh dọn người đã xoá (`forget.rs`) chờ và dọn cả nó.
        transaction.lock_key(&answer_key(subject_id)).await?;
        let purpose = transaction
            .find::<Purpose>()
            .filter(Purpose::ID.eq(input.purpose_id))
            // Khoá chia sẻ: lệnh đăng phiên bản mới / tắt mục đích (khoá ghi) phải chờ lần ghi đồng ý này xong, và
            // ngược lại — không thể lưu đồng ý theo phiên bản vừa bị thay.
            .for_share()
            .one()
            .await?
            .ok_or_else(|| purpose_not_found(input.purpose_id))?;
        // Chủ thể không tài khoản (hay người dùng đã ghi ngày sinh): khoá chia sẻ, để lệnh xoá chủ thể chờ lần ghi này
        // xong. Không có dòng: người dùng — loại `user`, tính như người thành niên.
        let subject = crate::subjects::subject_for_share(transaction, subject_id).await?;
        // Chủ thể đã xoá: ID trần không nhận câu trả lời nào nữa (sổ đồng ý của nó chỉ còn là bằng chứng).
        if subject.as_ref().is_some_and(|subject| subject.erased_at.is_some()) {
            return Err(crate::subjects::subject_not_found(subject_id));
        }
        let requires = self.requires(subject.as_ref());
        if input.granted {
            check_grantable(&purpose, &input, tenant)?;
            // Đồng ý thay chỉ có nghĩa với trẻ em (theo ngày sinh đã ghi) hay người có người đại diện đã ghi: với người
            // thành niên khác nó không phải ý chí của chủ thể, và không được gỡ một lần phản đối của họ.
            if matches!(input.party, Party::Guardian(_)) && requires == Requires::Subject {
                return Err(crate::intake::not_a_child(subject_id));
            }
        }
        // Phản đối còn hiệu lực hay không tính theo câu trả lời TRƯỚC lần ghi này: đọc trước upsert, khoá dòng.
        let stops = if input.granted {
            Some(Stops::of(transaction, subject_id, &purpose, requires).await?)
        } else {
            None
        };
        let at = stops.as_ref().map_or_else(Timestamp::now, Stops::next_answer);
        let tenant_key = TenantKey::new(tenant.id());
        let guardian_grant = input.granted && matches!(input.party, Party::Guardian(_));
        let own_grant = input.granted && !guardian_grant;
        // Trạng thái hiện tại TRƯỚC: upsert khoá dòng (người, mục đích), nên lần ghi đồng thời thứ hai chờ tới khi lần
        // đầu commit — rồi mới sinh ID của dòng sổ, nên thứ tự ID trong sổ đúng thứ tự trạng thái. Nhiều máy lệch đồng
        // hồ vẫn có thể đảo thứ tự ID: trạng thái hiện tại mới là nguồn đúng.
        let state = ConsentState {
            id: Uuid::now_v7(),
            tenant_id: tenant_key,
            user_id: subject_id,
            purpose_id: purpose.id,
            granted: own_grant,
            notice_version: purpose.version,
            channel: input.channel.clone(),
            updated_at: at,
            guardian_granted: guardian_grant,
            guardian_notice_version: guardian_grant.then_some(purpose.version),
            guardian_updated_at: (!own_grant).then_some(at),
            refused_at: (!input.granted).then_some(at),
        };
        // Cột cập nhật khi dòng đã có: đồng ý của một bên chỉ đổi cột của bên đó; rút đồng ý đổi cả hai.
        let target = [
            ConsentState::TENANT_ID.key(),
            ConsentState::USER_ID.key(),
            ConsentState::PURPOSE_ID.key(),
        ];
        let own = [
            ConsentState::GRANTED.updated(),
            ConsentState::NOTICE_VERSION.updated(),
            ConsentState::CHANNEL.updated(),
            ConsentState::UPDATED_AT.updated(),
        ];
        let guardian = [
            ConsentState::GUARDIAN_GRANTED.updated(),
            ConsentState::GUARDIAN_NOTICE_VERSION.updated(),
            ConsentState::GUARDIAN_UPDATED_AT.updated(),
        ];
        let insert = transaction.insert(state);
        let insert = if guardian_grant {
            insert.on_conflict_update(target, guardian)
        } else if own_grant {
            insert.on_conflict_update(target, own)
        } else {
            let [granted, version, channel, updated_at] = own;
            let [guardian_granted, guardian_version, guardian_at] = guardian;
            insert.on_conflict_update(
                target,
                [
                    granted,
                    version,
                    channel,
                    updated_at,
                    guardian_granted,
                    guardian_version,
                    guardian_at,
                    ConsentState::REFUSED_AT.updated(),
                ],
            )
        };
        insert.exec().await?;
        // ID và thời điểm của dòng sổ lấy SAU upsert (sau khi chờ khoá), để thứ tự sổ theo đúng thứ tự trạng thái.
        let (guardian_relation, guardian_name) = match &input.party {
            Party::Guardian(guardian) => {
                (Some(guardian.relation.clone()), Some(guardian.name.trim().to_owned()))
            }
            Party::Subject | Party::Link => (None, None),
        };
        let record = Consent {
            id: Uuid::now_v7(),
            tenant_id: tenant_key,
            user_id: subject_id,
            purpose_id: purpose.id,
            notice_version: purpose.version,
            granted: input.granted,
            channel: input.channel,
            recorded_by: by.user_id(),
            evidence: input.evidence.map(|evidence| evidence.trim().to_owned()),
            recorded_at: Timestamp::now(),
            party: input.party.as_str().to_owned(),
            guardian_relation,
            guardian_name,
            proof_until: None,
            by_agent: agent.is_some(),
            agent_credential_id: agent.and_then(Principal::credential_id),
            approval_id: approval.as_ref().map(|approval| approval.id),
            approved_by: approval.as_ref().map(|approval| approval.approved_by),
        };
        transaction.insert(record.clone()).exec().await?;
        let kind = subject.as_ref().map_or(crate::subjects::USER, |subject| subject.kind.as_str());
        let snapshot = ConsentSnapshot::of(&record, kind, &purpose.key);
        let event = events::ConsentRecorded(Change::created(snapshot));
        let subject_name = events::purpose_subject(purpose.id);
        self.outbox.record(transaction, tenant, by.actor(), subject_name, &event).await?;
        // Đọc lại trong transaction: trạng thái có thể đã có từ trước (giữ ID cũ).
        let state = transaction
            .find::<ConsentState>()
            .filter(ConsentState::USER_ID.eq(subject_id))
            .filter(ConsentState::PURPOSE_ID.eq(purpose.id))
            .one()
            .await?
            .ok_or_else(|| Error::internal("privacy: consent state missing after upsert"))?;
        // Người đó nói không trong lúc yêu cầu của agent chờ duyệt: người duyệt có thể chưa biết. Xét SAU upsert (dòng trạng thái
        // đã khoá, lần rút chen ngang đã commit thì thấy ở đây; đồng ý không đụng `refused_at`). Lỗi: transaction của người
        // gọi bỏ mọi thứ vừa ghi.
        if let (Some(approval), Some(stops)) = (&approval, stops) {
            let since = approval.requested_at - CLOCK_SKEW;
            if state.refused_at.is_some_and(|at| at >= since) || stops.said_since(since) {
                return Err(refused_since_asked(&purpose));
            }
            if stops.in_force() {
                return Err(restriction_in_force(&purpose));
            }
        }
        // `purpose` khoá chia sẻ tới cuối transaction: không lệnh nào đổi nó giữa chừng, nên câu trả lời đúng lúc commit.
        Ok(CurrentConsent::of(state, &purpose, requires))
    }

    /// Trạng thái đồng ý hiện tại của chủ thể `user_id` (người dùng hay chủ thể không tài khoản), một dòng mỗi mục đích
    /// đã từng trả lời. Chính chủ, hay nhân sự có `privacy.consents.read` ở nút gốc.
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
        // Ai phải đồng ý đọc trước lần đọc lại trạng thái (lý do ở `consent_counts`): một câu cho cả trang.
        let requires = self.requires_of(&read, user_id).await?;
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
        // Hạn chế / phản đối của người đó, một câu cho cả trang: `effective` theo đúng quy tắc của `has_consent`.
        let restrictions = crate::restrictions::restrictions(&read, user_id).await?;
        let pagination = states.pagination;
        let mut data = Vec::with_capacity(states.data.len());
        for listed in states.data {
            let Some(state) = fresh.remove(&listed.id) else {
                continue;
            };
            let restricted = crate::restrictions::restricts(
                &restrictions,
                state.purpose_id,
                consented_at(&state, requires),
            );
            // Mục đích đã chuyển sang khách khác (gộp khách) mà trạng thái còn ở lại: không tính, không hỏi lại được.
            data.push(match purposes.get(&state.purpose_id) {
                Some(purpose) => {
                    CurrentConsent::of(state, purpose, requires).restricted(restricted)
                }
                None => {
                    CurrentConsent { state, requires, effective: false, reconsent_required: false }
                }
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

/// Agent (hay lời gọi qua MCP) ghi "đồng ý" mà chưa có người duyệt.
fn approval_required() -> Error {
    Error::forbidden(
        "privacy.consent_approval_required",
        "An AI agent, or any call through MCP, does not record a consent on its own: send it to the REST endpoint, \
         where an agent's call waits for a person's approval (202). A withdrawal needs no approval.",
    )
}

/// Người đó đã nói không sau lúc agent xin, trước đó dưới [`CLOCK_SKEW`] (hay lúc đó còn một yêu cầu rút đang mở): người duyệt có thể chưa biết, ý chí mới hơn
/// của chính họ thắng.
fn refused_since_asked(purpose: &Purpose) -> Error {
    Error::conflict(
        "privacy.refused_since_asked",
        "The person withdrew consent to `{key}`, or asked to stop the processing, after this was asked, less than \
         {minutes} minutes before, or in a request that was open at that time. Nothing was recorded; ask the person again \
         before asking for a new approval.",
    )
    .with_param("key", &purpose.key)
    .with_param("minutes", CLOCK_SKEW.as_mins())
}

/// Yêu cầu hạn chế / phản đối của người đó còn hiệu lực, dù ghi trước lúc agent xin: chỉ chính họ, hay nhân sự biết rõ họ đã đổi ý,
/// ghi đồng ý lên trên nó.
fn restriction_in_force(purpose: &Purpose) -> Error {
    Error::conflict(
        "privacy.restriction_in_force",
        "The person asked to restrict, or objected to, the processing for `{key}`, and that request still holds: a \
         consent recorded by an AI agent does not end it. Nothing was recorded. The person consents again themselves, or \
         staff record their consent or lift the request.",
    )
    .with_param("key", &purpose.key)
}

/// Khoá theo tên cho các câu trả lời của `subject_id` mà không có dòng nào để khoá (người dùng thường).
pub(crate) fn answer_key(subject_id: Uuid) -> String {
    format!("privacy.answers:{subject_id}")
}

/// Kiểm phần chung của lần ghi thay (nhân sự, module): bằng chứng, người đồng ý thay.
fn check_recorded(problems: &mut Vec<FieldError>, input: &ConsentInput) {
    if let Some(evidence) = &input.evidence {
        text(problems, "evidence", evidence, 1, 500);
    }
    if let Party::Guardian(guardian) = &input.party {
        one_of(problems, "guardian.relation", &guardian.relation, &GUARDIAN_RELATIONS);
        text(problems, "guardian.name", &guardian.name, 1, 200);
        // Bằng chứng tối thiểu ai đã đồng ý thay (Nghị định 356/2025 Điều 6 khoản 1–2: kiểm chứng được người đồng ý).
        if input.granted && input.evidence.is_none() {
            problems.push(FieldError::new(
                "evidence",
                "required",
                "is required when a parent or guardian consents: how they were identified (a signed form, a call \
                 recording id)",
            ));
        }
    }
}

/// Đồng ý mới chỉ nhận khi mục đích bật, thông báo do chính khách đăng, đúng phiên bản đang dùng; link rút không bao
/// giờ đồng ý được.
fn check_grantable(
    purpose: &Purpose,
    input: &ConsentInput,
    tenant: &TenantContext,
) -> Result<(), Error> {
    if input.party == Party::Link {
        return Err(Error::internal("privacy: a withdrawal link cannot give consent"));
    }
    if !purpose.active {
        return Err(Error::conflict(
            "privacy.purpose_inactive",
            "The purpose `{key}` is turned off and takes no new consent.",
        )
        .with_param("key", &purpose.key));
    }
    // Mục đích chuyển sang từ khách đã gộp: thông báo hiện hành nêu bên kiểm soát khác (Luật 91/2025 Điều 9 khoản 2
    // điểm b) — khách này phải đăng thông báo của mình trước.
    if purpose.controller_id != tenant.id().as_uuid() {
        return Err(Error::conflict(
            "privacy.notice_of_other_controller",
            "The notice of `{key}` was published by another tenant that was merged into this one. Publish your own \
             notice version before asking for consent.",
        )
        .with_param("key", &purpose.key));
    }
    // Mục đích không dựa trên đồng ý (Luật 91/2025 Điều 19 khoản 1): xin đồng ý sẽ làm người đó tưởng rút được — mà
    // rút không dừng việc xử lý.
    if purpose.legal_basis != crate::rules::CONSENT_BASIS {
        return Err(Error::conflict(
            "privacy.consent_not_basis",
            "The purpose `{key}` rests on `{basis}`, not on consent: do not ask for consent to it.",
        )
        .with_param("key", &purpose.key)
        .with_param("basis", &purpose.legal_basis));
    }
    // Khoá đã đổi: thông báo đang dùng nói về mục đích dưới khoá cũ — phải đăng bản mới trước.
    if purpose.consent_from_version > purpose.version {
        return Err(Error::conflict(
            "privacy.notice_required",
            "The key of `{key}` changed after its notice was published. Publish a new notice version before asking \
             for consent.",
        )
        .with_param("key", &purpose.key));
    }
    // Đồng ý chỉ có hiệu lực khi người đó biết rõ nội dung (Luật 91/2025 Điều 9 khoản 2): phải là bản hiện hành, không
    // phải bản cũ họ từng thấy.
    if input.notice_version != purpose.version {
        return Err(Error::conflict(
            "privacy.notice_outdated",
            "The notice of `{key}` is now version {version}. Show it to the person and send that version.",
        )
        .with_param("key", &purpose.key)
        .with_param("version", purpose.version));
    }
    Ok(())
}

/// Chính chủ, hoặc nhân sự có `privacy.consents.read` ở nút gốc.
fn own_or(principal: &Principal, user_id: Uuid) -> Result<(), Error> {
    if principal.user_id() == user_id { Ok(()) } else { staff(principal, &CONSENTS_READ) }
}

/// Bằng chứng kèm một dòng sổ, cho chính chủ thể đọc. Dòng do cha mẹ / người giám hộ trả lời thay thì bằng chứng nói cách
/// nhận ra người đó (giấy tờ của họ): dữ liệu của người khác, không đưa ra.
pub(crate) fn own_evidence(record: &Consent) -> Option<&str> {
    record.evidence.as_deref().filter(|_| record.party != "guardian")
}

/// Trường của một dòng sổ đã bỏ khỏi bản cho chủ thể.
pub(crate) fn left_out(record: &Consent) -> Vec<&'static str> {
    let hidden = record.evidence.is_some() && own_evidence(record).is_none();
    if hidden { vec!["evidence"] } else { Vec::new() }
}

/// Sổ đồng ý của chủ thể, cho bản xuất dữ liệu cá nhân.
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
                "party": record.party,
                "guardian_relation": record.guardian_relation,
                "guardian_name": record.guardian_name,
                "notice_version": record.notice_version,
                "channel": record.channel,
                "evidence": own_evidence(record),
                "left_out": left_out(record),
                "recorded_by_ai_agent": record.by_agent,
                "recorded_at": record.recorded_at,
            })
        })
        .collect();
    Ok(Value::Array(records))
}
