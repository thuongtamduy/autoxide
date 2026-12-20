//! Phản hồi của nhà cung cấp gửi mail (dội cứng, khiếu nại spam) vào sổ dội — khung trung lập, không mang tên hãng.
//!
//! Bộ nối của một hãng (module ở repo riêng) nhận webhook của hãng, tự kiểm chữ ký, rồi gọi `dyn MailFeedback`
//! (cùng process) hay `POST /api/v1/mail/feedback` (bằng API key có `mail.feedback.write`, khi bộ nối chạy ngoài).
//! Hai đường cùng một service bên dưới.
//!
//! **Gán về đúng khách và đúng thư:** `Message-ID` của thư máy chủ gửi là `<token@tên miền gửi>`, `token` dựng như token
//! trong link (`link_token`: khách mặc định chỉ UUID của thư, khách khác `t<ID khách>.<UUID thư>`). Phản hồi nêu
//! `message_id` thì áp vào thư khi khách trong token đúng là khách được ghi VÀ khách đó có bản của thư ấy gửi tới đúng
//! địa chỉ được báo (tra theo `message_id` + mã băm người nhận). Không có bản đó: đường REST của khách (khách gọi chính nó)
//! vẫn ghi khiếu nại theo địa chỉ; đường SMTP chung chỉ ghi khiếu nại khi thư có thật ở khách (gửi tới địa chỉ khác —
//! chuyển tiếp), dội cứng thì cả hai bỏ. Bộ nối của máy chủ SMTP chung (không biết khách) gọi
//! `MailFeedback::record_for_message`: khách lấy từ token qua sổ khách của kernel (lý do xuyên khách
//! [`FEEDBACK_ROUTING`]). Token chỉ là định danh, không phải chữ ký: người nhận thấy `Message-ID` của thư mình nhận (và
//! địa chỉ `to` / `cc`), nên một bên nhận giả được phản hồi về chính thư đó — như mọi luồng phản hồi; bộ nối vẫn phải
//! tự kiểm nguồn (chữ ký webhook của nhà cung cấp).

use autoxide_kernel::access::{Permission, Principal, Risk};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{CrossTenant, TenantContext};
use autoxide_kernel::unstable::tenancy::link_token;
use uuid::Uuid;

use super::{Bounces, address_of, now};
use crate::api::{Feedback, FeedbackKind, FeedbackOutcome, MailFeedback};

/// Ghi phản hồi của nhà cung cấp mail: làm địa chỉ bị chặn được, nên tách khỏi quyền xem.
pub(crate) const FEEDBACK_WRITE: Permission = Permission::new(
    "mail.feedback.write",
    "Report what a mail provider said about this tenant's recipients (hard bounces, spam complaints); \
     it suppresses addresses. For provider connectors.",
)
.with_risk(Risk::Write);

/// Phản hồi của nhà cung cấp SMTP chung nêu `Message-ID` của thư: ghi vào khách đã gửi thư đó.
pub(crate) const FEEDBACK_ROUTING: CrossTenant = CrossTenant::new(
    "mail.feedback_routing",
    "A bounce or spam complaint about a mail sent through the server's shared SMTP server is recorded in the tenant \
     named in that mail's Message-ID, and only when that tenant's log still has that mail: a bounce only for a copy \
     to the reported address, a complaint (a refusal the law says must stop mail at once) also when the mail went to \
     another address (forwarded).",
);

/// Phần trước `@` của `Message-ID` (`<token@tên miền>`, ngoặc nhọn không bắt buộc), chữ thường (token máy chủ dựng chỉ
/// có hex thường; nhà cung cấp đổi hoa / thường thì vẫn khớp); `None`: không phải dạng đó.
fn local_part(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let raw = raw.strip_prefix('<').and_then(|rest| rest.strip_suffix('>')).unwrap_or(raw);
    let (local, domain) = raw.rsplit_once('@')?;
    (!local.is_empty() && !domain.is_empty()).then(|| local.to_ascii_lowercase())
}

fn no_message(raw: &str) -> Error {
    Error::not_found("mail.message_not_found", "There is no mail `{id}` in the log.")
        .with_param("id", raw.chars().take(200).collect::<String>())
}

fn bad_message_id() -> Error {
    Error::validation(vec![FieldError::new(
        "message_id",
        "invalid",
        "must be the `Message-ID` of the mail the report is about",
    )])
}

fn bad_email() -> Error {
    Error::validation(vec![FieldError::new(
        "email",
        "email",
        "must be a mail address, like `ada@example.com`",
    )])
}

impl Bounces {
    /// Ghi một phản hồi; `Principal` đã được kiểm ở bên gọi (REST) hay là chính bộ nối trong process.
    pub(crate) async fn record_feedback(
        &self,
        tenant: &TenantContext,
        feedback: Feedback,
    ) -> Result<FeedbackOutcome, Error> {
        let Some(address) = address_of(&feedback.email) else {
            return Err(bad_email());
        };
        // Phản hồi nêu thư: chỉ áp khi token của thư nêu đúng khách này (thư của khách khác, dạng lạ → 404, không ghi gì).
        // Thư của khách này mà nhật ký không còn dòng (đã dọn theo hạn giữ, tài khoản nhận đã xoá, hay thư xếp hàng
        // trước khi có cột `message_id`): khiếu nại vẫn vào sổ dội theo địa chỉ — lời từ chối nhận, phải chặn ngay (NĐ
        // 91/2020 Điều 13 khoản 4); chỉ chạm sổ của chính khách gọi. Không đổi trạng thái thư nào: thư được nêu không
        // còn, gắn vào "thư gần nhất tới địa chỉ" là sai thư (có thể là thư riêng tư đã dọn, giờ do người khiếu nại chọn). Dội cứng thì bỏ qua: có thể là
        // thư riêng tư mà dòng riêng đã dọn, ghi vào sổ dội công khai là lộ người nhận (như `record_routed`).
        let copy = match feedback.message_id.as_deref() {
            None => None,
            Some(raw) => {
                let Some(local) = local_part(raw) else { return Err(bad_message_id()) };
                let message = autoxide_kernel::unstable::tenancy::split_link_token(&local)
                    .and_then(|(_, part)| {
                        let id = Uuid::try_parse(part).ok()?;
                        (link_token(tenant, part) == local).then_some(id)
                    })
                    .ok_or_else(|| no_message(raw))?;
                let copy = self.copy_of(tenant, message, &address).await?;
                if copy.is_none() && matches!(feedback.kind, FeedbackKind::HardBounce) {
                    // Trả như lần dội cứng đầu của một địa chỉ: không nói dòng đã dọn hay chưa.
                    return Ok(FeedbackOutcome { suppressed: self.hard_limit <= 1 });
                }
                copy
            }
        };
        let named = feedback.message_id.is_some();
        self.apply(tenant, &address, &feedback, copy, named).await
    }

    /// Như [`record_feedback`](Self::record_feedback), khách lấy từ `Message-ID` (`MailFeedback::record_for_message`).
    pub(crate) async fn record_routed(
        &self,
        feedback: Feedback,
    ) -> Result<Option<FeedbackOutcome>, Error> {
        let Some(address) = address_of(&feedback.email) else {
            return Err(bad_email());
        };
        let Some(raw) = feedback.message_id.as_deref() else {
            return Err(bad_message_id());
        };
        let directory = self
            .directory
            .as_ref()
            .ok_or_else(|| Error::internal("mail feedback has no tenant directory"))?;
        let Some(local) = local_part(raw) else { return Ok(None) };
        // Không có khách của request: token nêu khách nào thì mở khách đó (khách không tồn tại, tạm khoá → `None`).
        let Some((tenant, part)) =
            directory.resolve_link_token(&FEEDBACK_ROUTING, None, &local).await?
        else {
            return Ok(None);
        };
        // Khách chỉ đọc (trạng thái hay gói): mọi lần ghi bị chặn, kể cả sổ dội — như không gán được. Khách lấy từ token
        // nên không qua bước kiểm của request.
        if let Some(entitlements) = &self.entitlements
            && let Err(error) = autoxide_kernel::unstable::tenancy::ensure_writable_from_token(
                &tenant,
                entitlements,
            )
            .await
        {
            if error.code() == "tenant_read_only" {
                return Ok(None);
            }
            return Err(error);
        }
        let Ok(message) = Uuid::try_parse(part) else { return Ok(None) };
        let copy = self.copy_of(&tenant, message, &address).await?;
        // Thư có thật ở khách nhưng không có bản tới địa chỉ được báo (thư chuyển tiếp tới địa chỉ khác): khiếu nại vẫn
        // vào sổ dội theo địa chỉ, không đổi trạng thái thư nào, như đường REST (`record_feedback`) — lời từ chối nhận
        // phải chặn ngay (NĐ 91/2020/NĐ-CP Điều 13 khoản 4). Thư không còn ở khách (dọn theo hạn giữ, hay `Message-ID`
        // của hệ thống khác mang dạng UUID): bỏ — token không có chữ ký, chỉ nêu khách thì ai cũng ghép được, ghi là để
        // một báo cáo nhầm / giả chặn địa chỉ bất kỳ ở khách bất kỳ. Dội cứng không khớp bản nào thì luôn bỏ (có thể là
        // thư riêng tư, ghi vào sổ là lộ người nhận).
        if copy.is_none() {
            let messages = self
                .messages
                .as_ref()
                .ok_or_else(|| Error::internal("mail feedback has no mail log"))?;
            if matches!(feedback.kind, FeedbackKind::HardBounce)
                || !messages.knows_message(&tenant, message).await?
            {
                return Ok(None);
            }
        }
        self.apply(&tenant, &address, &feedback, copy, true).await.map(Some)
    }

    /// Dòng nhật ký của bản thư `message` gửi tới `address` ở `tenant`, và có phải thư riêng tư không.
    async fn copy_of(
        &self,
        tenant: &TenantContext,
        message: Uuid,
        address: &str,
    ) -> Result<Option<(Uuid, bool)>, Error> {
        let messages = self
            .messages
            .as_ref()
            .ok_or_else(|| Error::internal("mail feedback has no mail log"))?;
        messages.find_copy(tenant, message, address).await
    }

    /// Ghi phản hồi đã gán vào `tenant`: sổ dội của `address`, và trạng thái thư — dòng `copy` khi phản hồi nêu thư, thư
    /// đã gửi gần nhất tới địa chỉ khi phản hồi không nêu thư (`named` sai), không thư nào khi nêu thư mà không thấy.
    async fn apply(
        &self,
        tenant: &TenantContext,
        address: &str,
        feedback: &Feedback,
        copy: Option<(Uuid, bool)>,
        named: bool,
    ) -> Result<FeedbackOutcome, Error> {
        let at = now();
        // Mã băm người nhận của nhật ký thư: tính trước khi mở transaction (đọc khoá của khách).
        let hash = match (&self.messages, copy, named) {
            (Some(messages), None, false) => {
                Some(messages.recipient_hashes(tenant, address).await?)
            }
            _ => None,
        };
        let code = feedback.code.as_deref().map(str::trim).filter(|code| !code.is_empty());
        let status = match feedback.kind {
            FeedbackKind::HardBounce => crate::messages::Status::Bounced,
            FeedbackKind::Complaint => crate::messages::Status::Complained,
        };
        // Dội cứng của thư riêng tư: dấu chặn theo HMAC thay cho sổ dội (dội báo về ít phút sau khi gửi, giờ ghi trên sổ
        // khớp giờ một yêu cầu qua API công khai là lộ địa chỉ); dòng nhật ký (API không trả) vẫn đổi trạng thái.
        // Khiếu nại thì vào sổ dội như mọi khiếu nại (bên dưới): phải chặn mọi thư, kể cả quảng cáo (NĐ 91/2020/NĐ-CP
        // Điều 13 khoản 4); giờ khiếu nại do chủ địa chỉ quyết, và khiếu nại cũng đến với thư thường.
        if let (Some(messages), Some((id, true)), FeedbackKind::HardBounce) =
            (&self.messages, copy, &feedback.kind)
        {
            let blocks = messages.private_blocks(tenant, address).await?;
            let transaction = tenant.db().begin_write().await?;
            crate::private::block(&transaction, tenant, &blocks, at).await?;
            crate::private::reported(&transaction, id, status).await?;
            transaction.commit().await?;
            // Như lần dội cứng đầu của một địa chỉ mới ở thư thường (`record_hard_at`): không nói địa chỉ đã từng dội
            // thư riêng tư hay chưa, cũng không khác thư thường.
            return Ok(FeedbackOutcome { suppressed: self.hard_limit <= 1 });
        }
        let private = copy.is_some_and(|(_, private)| private);
        let copy = copy.map(|(id, _)| id);
        let transaction = tenant.db().begin_write().await?;
        let suppressed = match feedback.kind {
            FeedbackKind::HardBounce => {
                let label = code.unwrap_or("provider");
                self.record_hard_at(&transaction, tenant, address, label, at).await?
            }
            FeedbackKind::Complaint => {
                self.record_complaint(&transaction, tenant, address, at).await?
            }
        };
        // Nhật ký thư: thư được báo đổi trạng thái, cùng transaction với sổ dội; sổ dội gắn với tài khoản nhận của thư
        // đó (nếu có).
        if let Some(messages) = &self.messages {
            let user = match (copy, hash) {
                // Khiếu nại về thư riêng tư: dòng ở nhật ký riêng; sổ dội không gắn tài khoản nào.
                (Some(id), _) if private => {
                    crate::private::reported(&transaction, id, status).await?;
                    None
                }
                (Some(id), _) => messages.reported_copy(&transaction, id, status, code).await?,
                (None, Some(hash)) => messages.reported(&transaction, hash, status, code).await?,
                (None, None) => None,
            };
            self.link_user(&transaction, address, user).await?;
        }
        transaction.commit().await?;
        Ok(FeedbackOutcome { suppressed })
    }

    /// Như [`record_feedback`](Self::record_feedback), cho người gọi qua REST / MCP: cần `mail.feedback.write`.
    pub(crate) async fn feedback_as(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        feedback: Feedback,
    ) -> Result<FeedbackOutcome, Error> {
        principal.require(&FEEDBACK_WRITE)?;
        self.record_feedback(tenant, feedback).await
    }
}

#[autoxide_kernel::async_trait]
impl MailFeedback for Bounces {
    async fn record(
        &self,
        tenant: &TenantContext,
        feedback: Feedback,
    ) -> Result<FeedbackOutcome, Error> {
        self.record_feedback(tenant, feedback).await
    }

    async fn record_for_message(
        &self,
        feedback: Feedback,
    ) -> Result<Option<FeedbackOutcome>, Error> {
        self.record_routed(feedback).await
    }
}
