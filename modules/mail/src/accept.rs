//! Job `mail.accept`: thư xếp cùng transaction với thay đổi của module gửi (`Mailer::send_in`).
//!
//! `send_in` ghi một dòng job vào transaction của bên gọi: rollback thì không có thư, commit thì có. Bộ chạy ở đây rồi
//! làm đúng việc của `Mailer::send` (kiểm, hỏi sổ dội, ghi nhật ký, xếp một job `mail.send` cho mỗi người nhận).
//!
//! Lớp cách ly sandbox của kernel đã quyết lúc `send_in` (thư tới người không được phép vào hộp thư giả, không thành job),
//! nên bộ chạy gọi thẳng service của module, không qua lớp đó lần nữa.

use std::sync::Arc;

use autoxide_kernel::access::PrincipalSnapshot;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{Job, JobContext, JobHandler};
use autoxide_kernel::mail::{Mail, MailPriority};
use autoxide_kernel::module::Later;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::service::MailService;

/// Loại job nhận một thư xếp trong transaction.
pub(crate) const ACCEPT: &str = "mail.accept";

/// Payload: cả lá thư, như bên gửi đưa. Nằm trong `mail_jobs` như payload của `mail.send`.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct AcceptMail {
    to: String,
    cc: Vec<String>,
    bcc: Vec<String>,
    subject: String,
    text: String,
    html: Option<String>,
    reply_to: Option<String>,
    headers: Vec<(String, String)>,
    dedupe_key: Option<String>,
    pub(crate) attachments: Vec<Uuid>,
    on_behalf_of: Option<PrincipalSnapshot>,
    account: bool,
    to_user: Option<Uuid>,
    // `serde(default)`: job xếp hàng trước khi có trường này vẫn đọc được.
    #[serde(default)]
    recheck: bool,
}

impl Job for AcceptMail {
    const KIND: &'static str = ACCEPT;
}

impl AcceptMail {
    /// Thư riêng tư bị từ chối: payload nằm trong bảng job tới khi job xong (vào dead-letter thì còn lâu hơn), mà địa chỉ
    /// của nó không được nằm ở đó (lớp bọc của kernel đã từ chối trước; đây là lớp thứ hai).
    pub(crate) fn new(mail: Mail) -> Result<Self, Error> {
        if mail.private_recipient {
            return Err(Error::internal(
                "a mail with a private recipient cannot wait in a transaction: send it with `Mailer::send`",
            ));
        }
        Ok(AcceptMail {
            to: mail.to,
            cc: mail.cc,
            bcc: mail.bcc,
            subject: mail.subject,
            text: mail.text,
            html: mail.html,
            reply_to: mail.reply_to,
            headers: mail.headers,
            dedupe_key: mail.dedupe_key,
            // Người gửi chỉ cần để đọc đính kèm: không có file thì không giữ.
            on_behalf_of: if mail.attachments.is_empty() { None } else { mail.on_behalf_of },
            attachments: mail.attachments,
            account: mail.priority == MailPriority::Account,
            to_user: mail.to_user,
            recheck: mail.recheck,
        })
    }

    fn into_mail(self) -> Mail {
        // `Mail` là `#[non_exhaustive]`: ngoài kernel không viết được `Mail { … }`, nên dựng rồi gán từng trường.
        let mut mail = Mail::new(self.to, self.subject, self.text);
        mail.cc = self.cc;
        mail.bcc = self.bcc;
        mail.html = self.html;
        mail.reply_to = self.reply_to;
        mail.headers = self.headers;
        mail.dedupe_key = self.dedupe_key;
        mail.attachments = self.attachments;
        mail.on_behalf_of = self.on_behalf_of;
        mail.to_user = self.to_user;
        mail.recheck = self.recheck;
        if self.account { mail.account() } else { mail }
    }
}

/// Bộ chạy job `mail.accept`.
pub(crate) struct Accept {
    pub(crate) service: Arc<MailService>,
    /// Module tài khoản (`auth` đăng ký sau `mail`); không có module nào thì không hỏi được, thư đi như thường.
    pub(crate) users: Later<dyn autoxide_auth::api::Users>,
}

#[autoxide_kernel::async_trait]
impl JobHandler for Accept {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let mail: AcceptMail =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let tenant = job
            .tenant
            .as_ref()
            .ok_or_else(|| Error::internal("a mail job must belong to a tenant"))?;
        // Tài khoản nhận bị xoá trong lúc job chờ: việc xoá dữ liệu của họ (`erasure.rs`) đã chạy xong, ghi dòng nhật ký
        // bây giờ là tạo lại dữ liệu của người đã xoá. Bỏ thư (`Users::find` đọc bản vừa commit).
        if let Some(user) = mail.to_user
            && let Some(users) = self.users.get()?
            && users.find(tenant, user).await?.is_none()
        {
            tracing::info!(job_id = %job.id, "mail dropped: the account it goes to no longer exists");
            return Ok(());
        }
        // Bên gửi không cho khoá chống trùng thì dùng ID của job này: chạy lại không gửi hai lần.
        self.service.queue(tenant, mail.into_mail(), Some(&format!("accept:{}", job.id))).await
    }
}
