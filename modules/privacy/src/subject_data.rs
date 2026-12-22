//! Xuất / xoá mọi dữ liệu về một chủ thể KHÔNG có tài khoản (Luật Bảo vệ dữ liệu cá nhân 91/2025/QH15 Điều 4 khoản 1:
//! quyền của mọi chủ thể): phần của module này, và phần mọi module khác giữ theo email / số điện thoại / bản ghi người
//! (`SubjectData` của kernel, cả module đang tắt).
//!
//! Module này chỉ giữ mã băm của email / số điện thoại nên không tự biết phải hỏi module khác về ai: nhân sự gửi kèm
//! giá trị (`value`), service so với mã băm của chủ thể (sai thì từ chối — không xoá nhầm người khác) rồi chuyển cho các
//! module, đã chuẩn hoá. Giá trị không được lưu, không vào event, log hay câu lỗi.
//!
//! Xoá: các module TRƯỚC (mỗi module transaction của nó), dòng chủ thể SAU CÙNG. Module nào lỗi thì chủ thể còn nguyên,
//! nhân sự gọi lại đúng lệnh đó; module đã xoá xong không còn gì để xoá. Xoá dòng chủ thể trước thì mất mã băm, không còn
//! gì để kiểm giá trị ở lần gọi lại, mà yêu cầu của người đó đã bị đóng là "đã xoá".

use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::privacy::Subject as Person;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use serde_json::Value;
use uuid::Uuid;

use crate::entity::{Consent, ConsentState, Request, RequestLink, Subject};
use crate::events::{self, SubjectSnapshot};
use crate::permissions::{REQUESTS_EXPORT, REQUESTS_MANAGE};
use crate::service::{PrivacyService, staff};
use crate::subjects::{CONTACT, EMAIL, Identifier, USER, live_for_update, subject_is_user};

/// Cách tìm dữ liệu các module khác giữ về chủ thể.
#[derive(Default)]
pub(crate) struct Reach {
    /// Email / số điện thoại của chủ thể, như người gọi gõ.
    pub value: Option<String>,
    /// Bỏ qua các module khác: không ai còn biết giá trị, hay mã băm không kiểm được nữa (khách đã gộp, khoá cũ đã gỡ).
    pub skip_modules: bool,
}

/// Bản xuất của một chủ thể không tài khoản.
pub(crate) struct SubjectParts {
    pub subject: Subject,
    pub consents: Vec<Consent>,
    /// Phần của các module khác; `None`: không hỏi ([`Reach::skip_modules`]).
    pub modules: Option<BTreeMap<&'static str, Value>>,
}

impl PrivacyService {
    /// Bản xuất dữ liệu về chủ thể không tài khoản `id`: chủ thể (loại, ngày sinh), toàn bộ sổ đồng ý, cũ trước, và phần
    /// của mọi module khác. Ghi event (ai đã lấy dữ liệu của ai). Người dùng thì xuất theo đường của tài khoản. Cần
    /// `privacy.requests.export` ở nút gốc.
    pub(crate) async fn export_subject(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        reach: Reach,
    ) -> Result<SubjectParts, Error> {
        staff(principal, &REQUESTS_EXPORT)?;
        let subject = self.live_subject(tenant, id).await?;
        let modules = match self.person_to_reach(tenant, &subject, reach).await? {
            Some(person) => Some(self.export.subjects().export(tenant, &person).await?),
            None => None,
        };
        let consents = tenant
            .db()
            .read_latest()
            .find::<Consent>()
            .filter(Consent::USER_ID.eq(id))
            .order_asc(Consent::ID)
            .all()
            .await?;
        // Đọc mọi module NGOÀI transaction ghi (có thể lâu); event ghi sau trong một transaction ngắn.
        let transaction = tenant.db().begin_write().await?;
        let event = events::SubjectDataExported(SubjectSnapshot::from(&subject));
        let name = events::subject_subject(id);
        self.outbox.record(&transaction, tenant, Actor::from(principal), name, &event).await?;
        transaction.commit().await?;
        Ok(SubjectParts { subject, consents, modules })
    }

    /// Xoá chủ thể không tài khoản `id`: dữ liệu mọi module khác giữ về họ, rồi ở module này bỏ mã băm (giá trị không còn
    /// tra ra họ), ngày sinh và trạng thái đồng ý hiện tại (không còn đồng ý nào tính); dòng giữ làm dấu "đã xoá" (không
    /// ai ghi được đồng ý cho ID này nữa); sổ đồng ý giữ dưới ID trần làm bằng chứng (Nghị định 356/2025 Điều 6). Người
    /// dùng thì xoá tài khoản. Cần `privacy.requests.manage` ở nút gốc.
    pub(crate) async fn erase_subject(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        reach: Reach,
    ) -> Result<(), Error> {
        staff(principal, &REQUESTS_MANAGE)?;
        let subject = self.live_subject(tenant, id).await?;
        let modules = match self.person_to_reach(tenant, &subject, reach).await? {
            Some(person) => Some(self.export.subjects().erase(tenant, &person).await?),
            None => None,
        };
        let transaction = tenant.db().begin_write().await?;
        // Khoá ghi: lần ghi đồng ý đang chạy (khoá chia sẻ) xong trước; lần sau thấy dấu đã xoá và bị từ chối.
        let subject = live_for_update(&transaction, id).await?;
        let at = Timestamp::now();
        transaction.delete::<ConsentState>().filter(ConsentState::USER_ID.eq(id)).exec().await?;
        // Email thô của các lần người đó xin link (`request_links.rs`): không giữ sau khi xoá.
        transaction
            .delete::<RequestLink>()
            .filter(RequestLink::SUBJECT_ID.eq(Some(id)))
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
        let by = crate::forget::ErasedBy { user_id: principal.user_id(), modules };
        crate::forget::erase_subject_requests(&transaction, &self.outbox, tenant, actor, id, by)
            .await?;
        let event = events::SubjectErased(SubjectSnapshot::from(&subject));
        let name = events::subject_subject(id);
        self.outbox.record(&transaction, tenant, actor, name, &event).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Người để hỏi các module khác: bản ghi người (ID đã lưu), hay email / số điện thoại người gọi nêu, sau khi khớp mã
    /// băm của chủ thể theo một khoá còn giữ. `None`: người gọi chủ ý bỏ qua các module khác. Người dùng: từ chối.
    async fn person_to_reach(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        reach: Reach,
    ) -> Result<Option<Person>, Error> {
        if subject.kind == USER {
            return Err(subject_is_user(subject.subject_id));
        }
        let refused = |problem: FieldError| Err(Error::validation(vec![problem]));
        if reach.skip_modules {
            return match reach.value {
                None => Ok(None),
                Some(_) => refused(FieldError::new(
                    "skip_modules",
                    "forbidden",
                    "must not be `true` with `value`: the other modules can be asked",
                )),
            };
        }
        if subject.kind == CONTACT {
            return match (reach.value, subject.contact_id) {
                (None, Some(id)) => Ok(Some(Person::Contact(id))),
                (None, None) => Err(Error::internal("privacy: a contact without its id")),
                (Some(_), _) => refused(FieldError::new(
                    "value",
                    "forbidden",
                    "is only for a subject of kind `email` or `phone`",
                )),
            };
        }
        let Some(value) = reach.value else {
            if let Some(person) = self.address_left(tenant, subject).await? {
                return Ok(Some(person));
            }
            return refused(FieldError::new(
                "value",
                "required",
                "is required: the email address or phone number of the person, to find what the other modules hold \
                 (only a hash of it is kept here); if nobody knows it any more, send `skip_modules: true`",
            ));
        };
        let identifier = Identifier::parse(&subject.kind, &value)?;
        if !self.names(tenant, &identifier, subject).await? {
            return refused(FieldError::new(
                "value",
                "mismatch",
                "is not the email address or phone number this subject was registered with",
            ));
        }
        identifier.person().map(Some)
    }

    /// Mã băm của `identifier`, theo một khoá còn giữ, là của `subject`.
    async fn names(
        &self,
        tenant: &TenantContext,
        identifier: &Identifier,
        subject: &Subject,
    ) -> Result<bool, Error> {
        Ok(self.hashes(tenant, identifier).await?.contains(&subject.lookup_hash))
    }

    /// Địa chỉ của CHÍNH chủ thể, còn giữ trong một yêu cầu của họ (`contact_email`): người tự xin link chỉ hiện ra với
    /// nhân sự bằng ID, nên nhân sự không có giá trị nào để nêu. Địa chỉ của người giám hộ hay do nhân sự ghi thay không
    /// khớp mã băm nên không được dùng.
    async fn address_left(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
    ) -> Result<Option<Person>, Error> {
        if subject.kind != EMAIL {
            return Ok(None);
        }
        // Vài dòng mỗi người, theo index `(tenant_id, user_id, id)`; địa chỉ bị dọn sau khi yêu cầu đóng.
        let requests = tenant
            .db()
            .read_latest()
            .find::<Request>()
            .filter(Request::USER_ID.eq(subject.subject_id))
            .filter(Request::CONTACT_EMAIL.is_not_null())
            .order_desc(Request::ID)
            .all()
            .await?;
        for email in requests.into_iter().filter_map(|request| request.contact_email) {
            // Địa chỉ luật email nay từ chối: bỏ qua, nhân sự nêu giá trị khác hay bỏ qua module.
            let Ok(identifier) = Identifier::parse(EMAIL, &email) else { continue };
            if self.names(tenant, &identifier, subject).await? {
                return identifier.person().map(Some);
            }
        }
        Ok(None)
    }

    /// Yêu cầu `request` là của người không có tài khoản: bản xuất và bằng chứng xoá theo tài khoản không thấy gì về họ,
    /// nên từ chối thay vì trả bản thiếu hay ghi "không còn dữ liệu".
    pub(crate) async fn require_account(
        &self,
        tenant: &TenantContext,
        request: &Request,
    ) -> Result<(), Error> {
        let without_account = tenant
            .db()
            .read_latest()
            .find::<Subject>()
            .filter(Subject::SUBJECT_ID.eq(request.user_id))
            .one()
            .await?
            .is_some_and(|subject| subject.kind != USER);
        if !without_account {
            return Ok(());
        }
        Err(Error::conflict(
            "privacy.subject_without_account",
            "The subject `{id}` of this request has no account. Export their data with \
             `POST /api/v1/privacy/subjects/{id}/export`, erase it with `POST /api/v1/privacy/subjects/{id}/erase` \
             (which also closes their requests).",
        )
        .with_param("id", request.user_id))
    }
}
