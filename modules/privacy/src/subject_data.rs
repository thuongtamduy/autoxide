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
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::privacy::Subject as Person;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use serde_json::Value;
use uuid::Uuid;

use crate::entity::{Consent, ConsentState, Request, RequestLink, Subject};
use crate::events::{self, SubjectReached};
use crate::permissions::{REQUESTS_EXPORT, REQUESTS_MANAGE};
use crate::service::{PrivacyService, staff};
use crate::subjects::{CONTACT, EMAIL, Identifier, USER, live_for_update, subject_is_user};

/// Cách tìm dữ liệu các module khác giữ về chủ thể.
#[derive(Default)]
pub(crate) struct Reach {
    /// Email / số điện thoại của chủ thể, như người gọi gõ.
    pub value: Option<String>,
    /// Bỏ qua các module khác: không ai còn biết giá trị, hay mã băm không kiểm được nữa (khách đã gộp, khoá cũ đã gỡ).
    /// Không áp cho bản ghi người (`contact`): ID đã biết.
    pub skip_modules: bool,
}

/// Bản xuất của một chủ thể không tài khoản.
pub(crate) struct SubjectParts {
    pub subject: Subject,
    pub consents: Vec<Consent>,
    /// Yêu cầu của người đó, như trong bản xuất của người có tài khoản.
    pub requests: Vec<Value>,
    /// Phần của các module khác; `None`: không hỏi ([`Reach::skip_modules`]).
    pub modules: Option<BTreeMap<&'static str, Value>>,
}

/// Người không có tài khoản cần xuất / xoá.
struct Found {
    /// Người để hỏi các module khác; `None`: người gọi chủ ý bỏ qua chúng.
    person: Option<Person>,
    /// Mọi dòng chủ thể còn sống của người đó, theo ID. Thường một dòng; hai khi khoá gốc từng được xoay mà quên đặt khoá
    /// cũ (`find_subject`): xoá một dòng thì dòng kia, và đồng ý của nó, sẽ được tra ra lại.
    rows: Vec<Subject>,
}

impl PrivacyService {
    /// Bản xuất dữ liệu về chủ thể không tài khoản `id`: chủ thể (loại, ngày sinh), toàn bộ sổ đồng ý, cũ trước, yêu cầu
    /// của họ, và phần của mọi module khác. Ghi event (ai đã lấy dữ liệu của ai). Người dùng thì xuất theo đường của tài
    /// khoản. Cần `privacy.requests.export` ở nút gốc.
    pub(crate) async fn export_subject(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        reach: Reach,
    ) -> Result<SubjectParts, Error> {
        staff(principal, &REQUESTS_EXPORT)?;
        let subject = self.live_subject(tenant, id).await?;
        let found = self.find_person(tenant, &subject, reach).await?;
        let modules = match &found.person {
            Some(person) => Some(self.export.subjects().export(tenant, person).await?),
            None => None,
        };
        let ids: Vec<Uuid> = found.rows.iter().map(|row| row.subject_id).collect();
        let consents = tenant
            .db()
            .read_latest()
            .find::<Consent>()
            .filter(Consent::USER_ID.is_in(ids.iter().copied()))
            .order_asc(Consent::ID)
            .all()
            .await?;
        let requests = crate::requests::export(tenant, &ids).await?;
        // Đọc mọi module NGOÀI transaction ghi (có thể lâu); event ghi sau trong một transaction ngắn.
        let transaction = tenant.db().begin_write().await?;
        let names: Option<Vec<&'static str>> =
            modules.as_ref().map(|modules| modules.keys().copied().collect());
        let event = events::SubjectDataExported(SubjectReached::new(&subject, names.as_deref()));
        let name = events::subject_subject(id);
        self.outbox.record(&transaction, tenant, Actor::from(principal), name, &event).await?;
        transaction.commit().await?;
        Ok(SubjectParts { subject, consents, requests, modules })
    }

    /// Xoá chủ thể không tài khoản `id`: dữ liệu mọi module khác giữ về họ, rồi ở module này bỏ mã băm (giá trị không còn
    /// tra ra họ), ngày sinh và trạng thái đồng ý hiện tại (không còn đồng ý nào tính); dòng giữ làm dấu "đã xoá" (không
    /// ai ghi được đồng ý cho ID này nữa); sổ đồng ý giữ dưới ID trần làm bằng chứng (Nghị định 356/2025 Điều 6), tên
    /// người giám hộ và `evidence` của nó có hạn (`consent_proof.rs`). Người dùng thì xoá tài khoản, trừ người không có tài khoản ở khách này
    /// ([`erase_absent_user`](Self::erase_absent_user)). Cần `privacy.requests.manage` ở nút gốc.
    pub(crate) async fn erase_subject(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        reach: Reach,
    ) -> Result<(), Error> {
        staff(principal, &REQUESTS_MANAGE)?;
        let subject = self.live_subject(tenant, id).await?;
        if subject.kind == USER {
            return self.erase_absent_user(tenant, principal, id, reach).await;
        }
        let found = self.find_person(tenant, &subject, reach).await?;
        let modules = match &found.person {
            Some(person) => Some(self.export.subjects().erase(tenant, person).await?),
            None => None,
        };
        let transaction = tenant.db().begin_write().await?;
        // Chờ câu trả lời, và lệnh đóng yêu cầu rút, đang ghi của họ — trước mọi khoá dòng, như các bên đó.
        for row in &found.rows {
            transaction.lock_key(&crate::consent::answer_key(row.subject_id)).await?;
        }
        // Khoá theo thứ tự ID (hai lệnh cho hai dòng của cùng một người không khoá chéo nhau).
        for row in &found.rows {
            match self.erase_row(&transaction, tenant, principal, row, modules.as_deref()).await {
                // Dòng thứ hai của người đó vừa bị lệnh khác xoá: đúng điều cần. Chính dòng được gọi thì báo 404.
                Err(error)
                    if row.subject_id != id && error.code() == "privacy.subject_not_found" => {}
                done => done?,
            }
        }
        // Lần xin link vừa gửi, chưa kịp tra ra chủ thể: cũng mang email thô của họ.
        if let Some(Person::Email(email)) = found.person {
            transaction.delete::<RequestLink>().filter(RequestLink::EMAIL.eq(email)).exec().await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Xoá dữ liệu về người dùng `id` không có tài khoản, cũng không có đường vào, ở khách này: khách này tách ra từ khách giữ tài khoản, hay
    /// khách đó không còn. Khách này là bên kiểm soát dữ liệu của họ nên phải thực hiện được yêu cầu xoá, mà không có tài khoản nào để xoá.
    /// Đi đúng đường của lần xoá tài khoản: mọi module, cả module này, dọn khi event tới, yêu cầu xoá của họ tự đóng (`finishing.rs`).
    async fn erase_absent_user(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        reach: Reach,
    ) -> Result<(), Error> {
        if reach.value.is_some() {
            return Err(Error::validation(vec![FieldError::new(
                "value",
                "forbidden",
                "is only for a subject of kind `email` or `phone`",
            )]));
        }
        let Some(accounts) = self.accounts()? else { return Err(subject_is_user(id)) };
        if accounts.forget_on_request(tenant, Actor::from(principal), id).await? {
            Ok(())
        } else {
            Err(subject_is_user(id))
        }
    }

    /// Xoá một dòng chủ thể (`row`) và phần của module này về nó, kèm event.
    async fn erase_row(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        row: &Subject,
        modules: Option<&[&'static str]>,
    ) -> Result<(), Error> {
        let id = row.subject_id;
        // Khoá ghi: lần ghi đồng ý đang chạy (khoá chia sẻ) xong trước; lần sau thấy dấu đã xoá và bị từ chối.
        let subject = live_for_update(transaction, id).await?;
        let at = Timestamp::now();
        transaction.delete::<ConsentState>().filter(ConsentState::USER_ID.eq(id)).exec().await?;
        crate::consent_proof::limit(transaction, id).await?;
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
        crate::forget::erase_subject_requests(transaction, &self.outbox, tenant, actor, id, by)
            .await?;
        let event = events::SubjectErased(SubjectReached::new(&subject, modules));
        let name = events::subject_subject(id);
        self.outbox.record(transaction, tenant, actor, name, &event).await?;
        Ok(())
    }

    /// Người của dòng `subject`, và mọi dòng của họ: bản ghi người (ID đã lưu), hay email / số điện thoại người gọi nêu,
    /// sau khi khớp mã băm của chủ thể theo một khoá còn giữ. Người dùng: từ chối.
    async fn find_person(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        reach: Reach,
    ) -> Result<Found, Error> {
        if subject.kind == USER {
            return Err(subject_is_user(subject.subject_id));
        }
        let refused = |problem: FieldError| Err(Error::validation(vec![problem]));
        // Bản ghi người: ID đã lưu, luôn hỏi được module khác, nên `skip_modules` không có gì để bỏ qua.
        if reach.skip_modules && subject.kind != CONTACT {
            return match reach.value {
                // Không có giá trị để tìm dòng khác của người đó.
                None => Ok(Found {
                    person: None,
                    rows: self.rows_of(tenant, subject, Vec::new()).await?,
                }),
                Some(_) => refused(FieldError::new(
                    "skip_modules",
                    "forbidden",
                    "must not be `true` with `value`: the other modules can be asked",
                )),
            };
        }
        let identifier = if subject.kind == CONTACT {
            match (reach.value, subject.contact_id) {
                (None, Some(id)) => Identifier::of(&Person::Contact(id))?,
                (None, None) => return Err(Error::internal("privacy: a contact without its id")),
                (Some(_), _) => {
                    return refused(FieldError::new(
                        "value",
                        "forbidden",
                        "is only for a subject of kind `email` or `phone`",
                    ));
                }
            }
        } else if let Some(value) = reach.value {
            let identifier = Identifier::parse(&subject.kind, &value)?;
            if !self.names(tenant, &identifier, subject).await? {
                return refused(FieldError::new(
                    "value",
                    "mismatch",
                    "is not the email address or phone number this subject was registered with",
                ));
            }
            identifier
        } else if let Some(identifier) = self.address_left(tenant, subject).await? {
            identifier
        } else {
            return refused(FieldError::new(
                "value",
                "required",
                "is required: the email address or phone number of the person, to find what the other modules hold \
                 (only a hash of it is kept here); if nobody knows it any more, send `skip_modules: true`",
            ));
        };
        let hashes = self.hashes(tenant, &identifier).await?;
        let rows = self.rows_of(tenant, subject, hashes).await?;
        Ok(Found { person: Some(identifier.person()?), rows })
    }

    /// Mọi dòng còn sống của người ở dòng `subject`, theo ID: mang một trong `hashes`, hay (bản ghi người) cùng ID bản ghi
    /// — dòng chuyển sang từ khách đã gộp băm theo khoá khác nên chỉ ID đó khớp. Luôn có `subject`.
    async fn rows_of(
        &self,
        tenant: &TenantContext,
        subject: &Subject,
        hashes: Vec<String>,
    ) -> Result<Vec<Subject>, Error> {
        let same = match subject.contact_id {
            Some(id) => Subject::CONTACT_ID.eq(Some(id)),
            None => Subject::LOOKUP_HASH.is_in(hashes),
        };
        let mut rows = tenant
            .db()
            .read_latest()
            .find::<Subject>()
            .filter(same)
            .filter(Subject::ERASED_AT.is_null())
            .all()
            .await?;
        if !rows.iter().any(|row| row.id == subject.id) {
            rows.push(subject.clone());
        }
        rows.sort_by_key(|row| row.id);
        Ok(rows)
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
    ) -> Result<Option<Identifier>, Error> {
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
                return Ok(Some(identifier));
            }
        }
        Ok(None)
    }

    /// Yêu cầu `request` là của người không có tài khoản: bản xuất theo tài khoản không thấy gì về họ.
    pub(crate) async fn without_account(
        &self,
        tenant: &TenantContext,
        request: &Request,
    ) -> Result<bool, Error> {
        let subject = tenant
            .db()
            .read_latest()
            .find::<Subject>()
            .filter(Subject::SUBJECT_ID.eq(request.user_id))
            .one()
            .await?;
        Ok(subject.is_some_and(|subject| subject.kind != USER))
    }
}

/// Lỗi khi xuất theo yêu cầu của người không có tài khoản `id`: chỉ sang đường của chủ thể thay vì trả bản thiếu.
pub(crate) fn subject_without_account(id: Uuid) -> Error {
    Error::conflict(
        "privacy.subject_without_account",
        "The subject `{id}` of this request has no account. Export their data with \
         `POST /api/v1/privacy/subjects/{id}/export`.",
    )
    .with_param("id", id)
}
