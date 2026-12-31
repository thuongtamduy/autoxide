//! `Mailer` của module: kiểm thư rồi đưa vào job queue (job `mail.send`, chạy ở [`crate::sender`]).
//!
//! Theo khách: mail xếp hàng trên database của khách gửi nó; job gửi qua máy chủ SMTP và địa chỉ người gửi của khách
//! đó khi khách đã đặt ([`crate::tenant_smtp`]), không thì qua cấu hình chung của máy chủ.

use std::sync::Arc;

use autoxide_kernel::access::PrincipalSnapshot;
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::job::{EnqueueOptions, Job, JobQueue};
use autoxide_kernel::mail::{Mail, MailPriority, MailRate, Mailer};
use autoxide_kernel::tenancy::TenantContext;
use lettre::message::Mailbox;
use serde::{Deserialize, Serialize};

use crate::attachments::{Attachments, LOCATION_NOT_REMOVABLE};
use crate::bounces::Bounces;
use crate::config::Limits;
use crate::messages::{MessageLog, Status};
use crate::rate::SendRate;
use crate::recheck::Rechecks;

/// Loại job gửi một mail.
pub(crate) const SEND: &str = "mail.send";

/// Số lần chạy tối đa của job `mail.send`. Chờ giữa hai lần do kernel quyết: 2, 4, 8… giây, từ lần 12 trở đi một giờ,
/// mỗi lần nhân hệ số ngẫu nhiên 0,5–1. 120 lần: thư thử lại khoảng 2,3 tới 4,5 ngày (68 phút đầu rồi 108 lần chờ tới
/// một giờ) trước khi vào dead-letter — RFC 5321 §4.5.4.1 gợi ý ít nhất 4–5 ngày; relay SMTP ngừng vài giờ không làm mất
/// thư (kể cả link đặt lại mật khẩu). Hạn mức của khách hoãn job không tính lần chạy.
pub(crate) const SEND_ATTEMPTS: i32 = 120;

/// Payload của job: chính nội dung mail, cho MỘT người nhận. Nằm trong `mail_jobs` tới khi job xong và
/// được dọn (7 ngày) — đừng gửi mật khẩu qua mail.
///
/// Thư có cc / bcc thành một job cho mỗi người nhận (cùng nội dung, cùng header `To` / `Cc`, khác người nhận trong
/// envelope SMTP `rcpt`): mỗi người nhận được gửi, thử lại, tính hạn mức, ghi nhật ký và ghi sổ dội riêng — một địa chỉ
/// cc hỏng không làm thư tới `to` thất bại, và lỗi dội gán đúng địa chỉ. Địa chỉ bcc chỉ có trong `rcpt` của job của
/// chính nó, không bao giờ trong header nào.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SendMail {
    pub(crate) to: String,
    /// Header `Cc` (mọi người nhận đều thấy).
    #[serde(default)]
    pub(crate) cc: Vec<String>,
    /// Người nhận của job này (envelope SMTP); `None`: `to` (job xếp hàng trước khi có cc / bcc).
    #[serde(default)]
    pub(crate) rcpt: Option<String>,
    /// `to`, `cc` hay `bcc`: `rcpt` là người nhận nào của thư.
    #[serde(default)]
    pub(crate) copy: Option<String>,
    /// ID file của module `files`.
    #[serde(default)]
    pub(crate) attachments: Vec<uuid::Uuid>,
    /// Người gửi: đính kèm đọc bằng quyền của họ (kiểm lại lúc gửi). Chỉ có khi có đính kèm.
    #[serde(default)]
    pub(crate) on_behalf_of: Option<PrincipalSnapshot>,
    /// Message-ID chung của mọi bản của thư; `None`: job cũ, `lettre` tự sinh.
    #[serde(default)]
    pub(crate) message_id: Option<uuid::Uuid>,
    pub(crate) subject: String,
    pub(crate) text: String,
    pub(crate) html: Option<String>,
    // `serde(default)`: job xếp hàng trước khi có các trường này vẫn đọc được.
    #[serde(default)]
    pub(crate) reply_to: Option<String>,
    #[serde(default)]
    pub(crate) headers: Vec<(String, String)>,
    #[serde(default)]
    pub(crate) dedupe_key: Option<String>,
    /// Thư tài khoản (`MailPriority::Account`): ngân sách gửi riêng.
    #[serde(default)]
    pub(crate) account: bool,
    /// Hỏi lại module gửi ngay trước khi gửi (`Mail::recheck`, `crate::recheck`).
    #[serde(default)]
    pub(crate) recheck: bool,
    /// Tài khoản sở hữu địa chỉ nhận (`Mail::to_user`; chỉ bản `to`): bị xoá trong lúc thư chờ thì thư không gửi nữa.
    #[serde(default)]
    pub(crate) to_user: Option<uuid::Uuid>,
    /// Người nhận riêng tư (`crate::private`): payload job chỉ có cờ này ([`SendMail::placeholder`]) — cả thư ở bảng
    /// `mail_private_recipients` theo ID job, bộ chạy đọc lúc gửi.
    #[serde(default)]
    pub(crate) private: bool,
}

impl Job for SendMail {
    const KIND: &'static str = SEND;
}

impl SendMail {
    /// Payload job của thư có người nhận riêng tư: không người nhận, tiêu đề, thân hay header — chỉ cờ `private`.
    pub(crate) fn placeholder() -> Self {
        SendMail {
            to: String::new(),
            cc: Vec::new(),
            rcpt: None,
            copy: None,
            attachments: Vec::new(),
            on_behalf_of: None,
            message_id: None,
            subject: String::new(),
            text: String::new(),
            html: None,
            reply_to: None,
            headers: Vec::new(),
            dedupe_key: None,
            account: false,
            recheck: false,
            to_user: None,
            private: true,
        }
    }

    /// Người nhận của job này.
    pub(crate) fn recipient(&self) -> &str {
        self.rcpt.as_deref().unwrap_or(&self.to)
    }

    pub(crate) fn copy(&self) -> Role {
        Role::parse(self.copy.as_deref())
    }
}

/// Người nhận là `to`, `cc` hay `bcc` của thư.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    To,
    Cc,
    Bcc,
}

impl Role {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Role::To => "to",
            Role::Cc => "cc",
            Role::Bcc => "bcc",
        }
    }

    fn parse(raw: Option<&str>) -> Role {
        match raw {
            Some("cc") => Role::Cc,
            Some("bcc") => Role::Bcc,
            _ => Role::To,
        }
    }
}

pub(crate) struct MailService {
    queue: JobQueue,
    /// Sổ dội: thư tới địa chỉ đang chặn không xếp hàng.
    bounces: Arc<Bounces>,
    /// Nhật ký từng thư.
    messages: Arc<MessageLog>,
    attachments: Arc<Attachments>,
    /// Hạn mức gửi, chung với bộ chạy job: `Mailer::rate`.
    rate: Arc<SendRate>,
    rechecks: Rechecks,
    limits: Limits,
}

impl MailService {
    pub(crate) fn new(
        queue: JobQueue,
        bounces: Arc<Bounces>,
        messages: Arc<MessageLog>,
        attachments: Arc<Attachments>,
        sending: (Arc<SendRate>, Rechecks),
        limits: Limits,
    ) -> Self {
        let (rate, rechecks) = sending;
        MailService { queue, bounces, messages, attachments, rate, rechecks, limits }
    }
}

/// Một địa chỉ đọc được và không mang ký tự xuống dòng (chống chèn header: `lettre` cũng từ chối, đây là lớp thứ hai).
fn mailbox_ok(raw: &str) -> bool {
    if raw.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        return false;
    }
    // Địa chỉ `lettre` đọc ra phải là địa chỉ thường theo luật email của kernel (không local part trong nháy, không ký
    // tự đặc biệt): sổ dội tách địa chỉ theo cùng luật đó, nên mọi chỗ hiểu MỘT địa chỉ như nhau.
    // Kiểm cả dạng gốc: header `To` mang đúng chữ bên gửi viết, mà viết thường có thể biến chữ bị cấm thành chữ hợp lệ
    // (dấu Kelvin `K` U+212A thành `k` ASCII).
    raw.parse::<Mailbox>()
        .is_ok_and(|mailbox| autoxide_kernel::unstable::email::accepts(mailbox.email.as_ref()))
}

#[cfg(test)]
mod mailbox_tests {
    use super::mailbox_ok;

    #[test]
    fn dia_chi_kiem_ca_dang_goc() {
        for good in ["Ada <Ada@Example.com>", "КОТ@ПРИМЕР.РФ", "Grace.Hopper@Example.com"]
        {
            assert!(mailbox_ok(good), "{good}");
        }
        // Dấu Kelvin `K` (U+212A) viết thường thành `k` ASCII: chỉ dạng gốc bị từ chối (NFKC đổi nó).
        assert!(autoxide_kernel::unstable::email::is_valid(
            "\u{212A}ot@example.com".to_lowercase().as_str()
        ));
        // `КОТ` chỉ giống chữ Latin khi viết hoa (dưới đuôi không thuộc hệ chữ Cyrillic): từ chối như auth.
        for bad in [
            "\u{212A}ot@example.com",
            "Kot <\u{212A}OT@example.com>",
            "a\r\nBcc: x@example.com",
            "\u{41A}\u{41E}\u{422}@example.com",
            "Kot <\u{41A}\u{41E}\u{422}@example.com>",
        ] {
            assert!(!mailbox_ok(bad), "{bad}");
        }
    }
}

/// Khoá chống trùng của job cho một người nhận của thư có khoá `key`: `to` giữ khoá cũ `mail:{key}`; người nhận khác
/// thêm `recipient`, mã HMAC theo khách của địa chỉ ([`MessageLog::dedupe_recipients`](crate::messages::MessageLog::dedupe_recipients);
/// không theo tên hiển thị, không đổi khi người đó chuyển giữa cc và bcc: gửi lại cùng thư không gửi lần hai; chuyển
/// giữa `to` và cc / bcc thì là khoá khác). Khoá dài thì băm cả khoá (chỉ để vừa 200 ký tự của job queue; khoá là của
/// bên gửi, không phải địa chỉ).
pub(crate) fn unique_key(key: &str, role: Role, recipient: &str) -> String {
    use sha2::Digest as _;
    let short = |text: &str| -> String {
        sha2::Sha256::digest(text.as_bytes())
            .iter()
            .take(12)
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    // `to` giữ đúng khoá cũ khi vừa (`mail:` + key ≤ 200): job cũ đang trong hàng vẫn chặn trùng được.
    let head =
        |limit: usize| if key.len() > limit { format!("#{}", short(key)) } else { key.to_owned() };
    match role {
        Role::To => format!("mail:{}", head(195)),
        _ => format!("mail:{}:{recipient}", head(150)),
    }
}

/// Khoá chống trùng của job (phần tử đầu, theo khoá gốc hiện tại) và các cách viết của cùng khoá theo khoá gốc cũ (cho
/// `EnqueueOptions::unique_aliases`): mọi tổ hợp của `keys` (khoá của bên gửi, đã băm nếu thư riêng tư) và
/// `recipients` (mã địa chỉ của bản cc / bcc), phần tử đầu của mỗi danh sách là theo khoá hiện tại.
fn unique_keys(keys: &[String], role: Role, recipients: &[String]) -> Vec<String> {
    let mut all = Vec::new();
    for key in keys {
        if role == Role::To {
            all.push(unique_key(key, role, ""));
        } else {
            for recipient in recipients {
                all.push(unique_key(key, role, recipient));
            }
        }
    }
    all.dedup();
    all
}

fn not_an_address(field: String) -> FieldError {
    FieldError::new(field, "email", "must be a mail address, like `ada@example.com`")
}

/// Thư đã kiểm: người nhận đã bỏ trùng (theo thứ tự `to`, `cc`, `bcc`) và ID file đã bỏ trùng.
struct Checked {
    recipients: Vec<(Role, String)>,
    attachments: Vec<uuid::Uuid>,
}

impl MailService {
    /// Mọi kiểm tra của [`Mailer::send`] trước khi xếp hàng: [`well_formed`](Self::well_formed), rồi quyền xem và tổng
    /// dung lượng file (đọc qua module `files`, ngoài transaction). Dùng chung cho `send` và
    /// [`api::MailCheck`](crate::api::MailCheck): một chỗ giữ luật.
    async fn checked(&self, tenant: &TenantContext, mail: &Mail) -> Result<Checked, Error> {
        let checked = self.well_formed(mail)?;
        // Đính kèm: kiểm quyền xem và dung lượng TRƯỚC khi mở transaction ghi (đọc qua module `files`).
        if let Some(snapshot) = &mail.on_behalf_of
            && !checked.attachments.is_empty()
        {
            self.attachments
                .check(tenant, snapshot, &checked.attachments, &mail.attachments)
                .await?;
        }
        Ok(checked)
    }

    /// Phần kiểm được từ chính lá thư, không hỏi database: địa chỉ, header, giới hạn số người nhận / số file, người gửi
    /// khi có đính kèm.
    fn well_formed(&self, mail: &Mail) -> Result<Checked, Error> {
        let mut problems = Vec::new();
        if !mailbox_ok(&mail.to) {
            problems.push(not_an_address("to".to_owned()));
        }
        for (field, list) in [("cc", &mail.cc), ("bcc", &mail.bcc)] {
            for (index, address) in list.iter().enumerate() {
                if !mailbox_ok(address) {
                    problems.push(not_an_address(format!("{field}[{index}]")));
                }
            }
        }
        if mail.reply_to.as_deref().is_some_and(|reply_to| !mailbox_ok(reply_to)) {
            problems.push(not_an_address("reply_to".to_owned()));
        }
        problems.extend(mail.header_problems());
        // Người nhận riêng tư: không bản sao — header `Cc` cho mọi người nhận thấy nhau, và địa chỉ sẽ nằm trong payload.
        if mail.private_recipient {
            for (field, list) in [("cc", &mail.cc), ("bcc", &mail.bcc)] {
                if !list.is_empty() {
                    problems.push(FieldError::new(
                        field,
                        "private_recipient",
                        "must be empty: the mail's recipient is private",
                    ));
                }
            }
        }
        // Mỗi địa chỉ một lần, ưu tiên `to` rồi `cc` rồi `bcc`: trùng thì bỏ bản sau (một địa chỉ vừa cc vừa bcc nhận một
        // thư, và vẫn hiện trong `Cc` như người gọi đã cho mọi người thấy).
        let mut seen = std::collections::HashSet::new();
        let mut recipients: Vec<(Role, String)> = Vec::new();
        for (copy, list) in [
            (Role::To, std::slice::from_ref(&mail.to)),
            (Role::Cc, mail.cc.as_slice()),
            (Role::Bcc, mail.bcc.as_slice()),
        ] {
            for raw in list {
                let key =
                    crate::bounces::address_of(raw).unwrap_or_else(|| raw.trim().to_lowercase());
                if seen.insert(key) {
                    recipients.push((copy, raw.trim().to_owned()));
                }
            }
        }
        if recipients.len() > self.limits.recipients {
            let field = if !mail.bcc.is_empty() {
                "bcc"
            } else if !mail.cc.is_empty() {
                "cc"
            } else {
                "to"
            };
            problems.push(
                FieldError::new(
                    field,
                    "too_many",
                    "`to`, `cc` and `bcc` together must name at most {max} addresses",
                )
                .with_param("max", self.limits.recipients),
            );
        }
        let mut attachments: Vec<uuid::Uuid> = Vec::new();
        for id in &mail.attachments {
            if !attachments.contains(id) {
                attachments.push(*id);
            }
        }
        if attachments.len() > self.limits.attachments {
            problems.push(
                FieldError::new("attachments", "too_many", "must name at most {max} files")
                    .with_param("max", self.limits.attachments),
            );
        }
        if !attachments.is_empty() && mail.on_behalf_of.is_none() {
            problems.push(FieldError::new(
                "attachments",
                "caller_required",
                "need the person sending the mail (`on_behalf_of`), whose rights the files are read with",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        Ok(Checked { recipients, attachments })
    }
}

#[autoxide_kernel::async_trait]
impl crate::api::MailCheck for MailService {
    async fn check(&self, tenant: &TenantContext, mail: &Mail) -> Result<(), Error> {
        self.rechecks.answerable(mail)?;
        self.checked(tenant, mail).await.map(|_| ())
    }
}

#[autoxide_kernel::async_trait]
impl Mailer for MailService {
    async fn send(&self, tenant: &TenantContext, mail: Mail) -> Result<(), Error> {
        self.rechecks.answerable(&mail)?;
        self.queue(tenant, mail, None).await
    }

    /// Chỉ ghi MỘT job `mail.accept` mang cả thư vào transaction của bên gọi; phần còn lại của `send` (hỏi sổ dội, đọc
    /// khoá của khách, đọc file đính kèm, ghi nhật ký) chạy sau khi commit, trong [`crate::accept`]. Không làm ngay ở đây
    /// được: mấy việc đó mở transaction riêng, mà SQLite chỉ có một bên ghi nên sẽ chờ chính transaction này.
    async fn send_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        mail: Mail,
    ) -> Result<(), Error> {
        // Chỉ kiểm ở đây, không kiểm lại trong job `mail.accept`: module bị tắt trong lúc job chờ thì thư vào hàng như
        // thường và được giữ ở lúc gửi.
        self.rechecks.answerable(&mail)?;
        self.well_formed(&mail)?;
        let job = crate::accept::AcceptMail::new(mail)?;
        // Không đính kèm thì chỉ còn lỗi tạm: thử lại lâu như `mail.send`, hết lượt là mất thư. Có đính kèm thì lỗi có thể
        // là vĩnh viễn (file đã xoá, mất quyền): giữ số lần mặc định để job vào dead-letter sớm cho người vận hành thấy.
        let mut options = EnqueueOptions::default();
        if job.attachments.is_empty() {
            options = options.max_attempts(SEND_ATTEMPTS);
        }
        self.queue.enqueue(transaction, tenant, &job, options).await?;
        Ok(())
    }

    async fn rate(&self, tenant: &TenantContext) -> Result<MailRate, Error> {
        self.rate.current(tenant).await
    }
}

impl MailService {
    /// Thân của [`Mailer::send`]. `rerun_key`: khoá chống trùng khi bên gửi không cho khoá — job `mail.accept` chạy lại
    /// (máy chủ dừng ngay sau khi thư đã vào hàng) không gửi hai lần. Khoá này chỉ nằm trong `unique_key` của job
    /// `mail.send`: nhật ký thư và event chỉ mang khoá do bên gửi cho.
    pub(crate) async fn queue(
        &self,
        tenant: &TenantContext,
        mail: Mail,
        rerun_key: Option<&str>,
    ) -> Result<(), Error> {
        let checked = match self.checked(tenant, &mail).await {
            // Thư của `send_in` đã nhận rồi, không còn ai để từ chối, và chạy lại job này cũng ra đúng lỗi đó: cho vào hàng để
            // nó thất bại một lần lúc gửi (`Attachments::load`), có dòng nhật ký mang mã. Vượt giới hạn cũng vậy: cỡ có thể mới
            // chỉ là cỡ file gốc (nơi lưu đang lỗi), lúc gửi mới biết cỡ thật. Lỗi của chính lá thư thì `well_formed` báo lại.
            Err(error)
                if rerun_key.is_some()
                    && matches!(error.code(), LOCATION_NOT_REMOVABLE | "validation_failed") =>
            {
                self.well_formed(&mail)
            }
            checked => checked,
        };
        let Checked { recipients, attachments } = checked?;
        // Header `Cc`: danh sách ĐÃ bỏ trùng (đúng các địa chỉ được đếm vào giới hạn), không phải danh sách gốc.
        let cc_header: Vec<String> = recipients
            .iter()
            .filter(|(role, _)| *role == Role::Cc)
            .map(|(_, address)| address.clone())
            .collect();
        let dedupe = mail.dedupe_key.as_deref();
        // Một Message-ID cho mọi bản của thư: trả lời từ người nhận nào cũng nối vào cùng một luồng.
        let message_id = uuid::Uuid::now_v7();
        let on_behalf_of = if attachments.is_empty() { None } else { mail.on_behalf_of.clone() };
        let mut jobs = Vec::new();
        for (copy, recipient) in recipients {
            // Địa chỉ đang chặn ở khách này: người nhận đó không nhận (để dấu vết trên sổ dội và nhật ký); người nhận khác
            // vẫn nhận. Trả `Ok` như thường để API (quên mật khẩu…) không để lộ địa chỉ nào bị chặn.
            if let Some(address) = crate::bounces::address_of(&recipient)
                && self
                    .bounces
                    .skip_if_suppressed(tenant, &address, dedupe, mail.private_recipient)
                    .await?
            {
                // Thư riêng tư bị bỏ: không dòng nhật ký nào — dòng `skipped` không người nhận nói "người nhận nằm trong
                // sổ chặn", mà sổ chặn đọc được (`mail.bounces.read`); khách ít địa chỉ bị chặn thì lộ thẳng địa chỉ.
                if mail.private_recipient {
                    continue;
                }
                // Lỗi chỉ ghi log: bên gọi không được nhận lỗi riêng cho địa chỉ bị chặn.
                if let Err(error) = self
                    .messages
                    .skipped(tenant, &recipient, dedupe, copy, mail.to_user, message_id)
                    .await
                {
                    tracing::warn!(error = %error, "mail log not updated for a skipped mail");
                }
                continue;
            }
            // Khoá chống trùng của bên gửi thành `unique_key` của job: chạy lại không gửi hai lần — cho từng người nhận.
            let mut options = EnqueueOptions::default().max_attempts(SEND_ATTEMPTS);
            // Thư riêng tư: job ẩn khỏi nhân sự của khách (danh sách dead-letter) — đếm được job là lộ có thư tới địa chỉ người ta vừa dò qua API công khai.
            if mail.private_recipient {
                options = options.hidden();
            }
            if let Some(key) = dedupe.or(rerun_key) {
                let address = crate::bounces::address_of(&recipient).unwrap_or_default();
                // Thư riêng tư: khoá của bên gửi (vd mã yêu cầu) chỉ còn dạng HMAC theo khoá của khách trong bảng job
                // (giữ 7 ngày sau khi xong) — cùng khoá vẫn ra cùng mã, chống trùng như thường.
                let keys = if mail.private_recipient {
                    self.messages.private_dedupes(tenant, key).await?
                } else {
                    vec![key.to_owned()]
                };
                let recipients = if copy == Role::To {
                    Vec::new()
                } else {
                    self.messages.dedupe_recipients(tenant, &address).await?
                };
                // Ghi bằng khoá theo khoá gốc hiện tại; khoá của cùng thư theo khoá gốc cũ (job xếp trước khi xoay khoá,
                // còn giữ khoá) vẫn chặn: xoay khoá giữa hai lần gửi cùng thư không gửi hai lần.
                let mut all = unique_keys(&keys, copy, &recipients).into_iter();
                let first =
                    all.next().ok_or_else(|| Error::internal("mail: no key for a dedupe key"))?;
                options = options.unique_key(first).unique_aliases(all);
            }
            // Dòng nhật ký tính trước khi mở transaction (mã băm người nhận đọc khoá của khách). Thư riêng tư: chỉ dòng ở
            // nhật ký riêng (`crate::private`), không dòng nào ở nhật ký chung.
            let entry = if mail.private_recipient {
                let address = crate::bounces::address_of(&recipient)
                    .unwrap_or_else(|| recipient.trim().to_lowercase());
                Log::Private(crate::private::Kept {
                    user_id: mail.to_user,
                    message_id,
                    recipient_hash: self
                        .messages
                        .private_hash(tenant, message_id, &address)
                        .await?,
                })
            } else {
                Log::Public(
                    self.messages
                        .entry(
                            tenant,
                            &recipient,
                            dedupe,
                            Status::Queued,
                            copy,
                            mail.to_user,
                            message_id,
                        )
                        .await?,
                )
            };
            let job = SendMail {
                to: mail.to.trim().to_owned(),
                cc: cc_header.clone(),
                rcpt: Some(recipient),
                copy: Some(copy.as_str().to_owned()),
                subject: mail.subject.clone(),
                text: mail.text.clone(),
                html: mail.html.clone(),
                reply_to: mail.reply_to.clone(),
                // `List-Unsubscribe*` dựng cho `to`: bản cc / bcc không mang, để hộp thư của họ (một chạm huỷ đăng ký)
                // không huỷ thay người `to`.
                headers: mail
                    .headers
                    .iter()
                    .filter(|(name, _)| {
                        copy == Role::To
                            || !name.to_ascii_lowercase().starts_with("list-unsubscribe")
                    })
                    .cloned()
                    .collect(),
                dedupe_key: mail.dedupe_key.clone(),
                attachments: attachments.clone(),
                on_behalf_of: on_behalf_of.clone(),
                message_id: Some(message_id),
                account: mail.priority == MailPriority::Account,
                recheck: mail.recheck,
                to_user: mail.to_user.filter(|_| copy == Role::To),
                private: mail.private_recipient,
            };
            // Người nhận riêng tư: cả thư (người nhận, tiêu đề, thân) không vào payload (bảng job giữ 7 ngày sau khi
            // xong), mà vào bảng riêng, xoá khi job xong; payload chỉ còn cờ `private`.
            let (job, private) = if mail.private_recipient {
                (SendMail::placeholder(), Some(job))
            } else {
                (job, None)
            };
            jobs.push((job, options, entry, private));
        }
        if jobs.is_empty() {
            return Ok(());
        }
        let transaction = tenant.db().begin_write().await?;
        let mut ids = Vec::new();
        for (job, options, entry, private) in jobs {
            let id = self.queue.enqueue(&transaction, tenant, &job, options).await?;
            // Nhật ký: dòng của thư mang ID của job, cùng transaction (không có thư mà thiếu dòng, hay ngược lại). Khoá
            // chống trùng đã có thư: không job mới, không dòng mới.
            if let Some(id) = id {
                match (entry, &private) {
                    (Log::Private(kept), Some(mail)) => {
                        crate::private::keep(&transaction, tenant, id, kept, mail).await?;
                    }
                    (Log::Public(entry), _) => {
                        self.messages.record(&transaction, tenant, id, entry).await?
                    }
                    (Log::Private(_), None) => {
                        return Err(Error::internal("a private mail without its content"));
                    }
                }
                ids.push(id);
            }
        }
        transaction.commit().await?;
        // Không ghi địa chỉ hay nội dung vào log: chỉ ID của job.
        tracing::info!(job_ids = ?ids, "mail queued");
        Ok(())
    }
}

/// Dòng nhật ký của một bản thư: nhật ký chung, hay nhật ký riêng của thư riêng tư.
enum Log {
    Public(crate::messages::Entry),
    Private(crate::private::Kept),
}

#[cfg(test)]
#[path = "service_unit_tests.rs"]
mod unit_tests;
