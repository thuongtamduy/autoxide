//! Bản sao (cc / bcc) và đính kèm của email thông báo gửi tay (`POST /messages/email`, tool `send_notification_email`).
//!
//! Bất biến:
//! - Chỉ kênh `email`, người nhận là một người dùng hay một địa chỉ email; cc / bcc nhận bản sao CỦA email gửi người
//!   nhận đó — email bị bỏ (tuỳ chọn tắt, không địa chỉ, giới hạn giờ) thì không ai nhận, và dòng bị bỏ không giữ cột
//!   `mail_extras`.
//! - Nội dung (tiêu đề, chữ, HTML) dựng MỘT lần lúc nhận yêu cầu và lưu cùng `mail_extras` ([`EmailContent`]): gửi,
//!   job tự thử lại hay `retry_message` đều gửi đúng nội dung đã được duyệt, sửa mẫu sau đó không đổi được thư.
//! - Địa chỉ bcc của module `notifications` chỉ nằm trong cột `mail_extras` (đọc lúc gửi) và trong `Mail` trao cho
//!   module `mail`: không vào response, nhật ký gửi của `notifications`, event (`notifications.email_requested` chỉ
//!   mang SỐ người nhận) hay bản xuất dữ liệu cá nhân. Sau khi trao cho module `mail`, địa chỉ nằm trong payload job
//!   gửi của `mail`, và nhật ký thư của `mail` có một dòng `copy: "bcc"` với địa chỉ đã che và mã băm (luật của module
//!   `mail`); không thư nào mang header `Bcc`.
//! - Đính kèm là file của module `files`, chỉ giữ ID; lúc nhận yêu cầu kiểm bằng quyền của người gọi qua
//!   `autoxide_files::api::Files` (không xem được → như không tồn tại) và qua `autoxide_mail::api::MailCheck`
//!   (giới hạn số người nhận / số file / tổng dung lượng theo cấu hình của `mail`). Lúc gửi (kể cả `retry_message`)
//!   module `mail` đọc file bằng quyền HIỆN TẠI của người gọi GỐC, giới hạn bởi bản chụp lúc yêu cầu
//!   (`Mail::on_behalf_of`): quyền bị thu hồi giữa chừng thì tin `failed`, không gửi.
//! - Dọn theo hạn xoá cột cùng địa chỉ. Xoá tài khoản chỉ xoá cột ở tin mà người đó là người NHẬN; bản chụp quyền của
//!   một người GỬI bị xoá nằm lại tới hạn lưu (lúc gửi `mail` thấy người đó không còn nên tin `failed`).

use autoxide_files::api::Files;
use autoxide_kernel::access::{Principal, PrincipalSnapshot};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::mail::Mail;
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Phần thêm như người gọi gửi (REST / MCP), chưa kiểm.
#[derive(Debug, Default)]
pub(crate) struct MailExtrasRequest {
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub attachments: Vec<Uuid>,
}

/// Phần thêm của một email, lưu JSON ở cột `notifications_messages.mail_extras`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct MailExtras {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cc: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bcc: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Uuid>,
    /// Người gọi lúc yêu cầu; chỉ có khi có đính kèm (file đọc bằng quyền của người này).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_behalf_of: Option<PrincipalSnapshot>,
    /// Nội dung dựng lúc nhận yêu cầu (theo ngôn ngữ người nhận); gửi đúng bản này.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<EmailContent>,
}

/// Tiêu đề, chữ thuần (đã kèm link) và HTML (đã đặt trong khung thương hiệu) của một email.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct EmailContent {
    pub subject: String,
    pub text: String,
    pub html: String,
}

fn attachments_unavailable() -> Error {
    Error::unavailable(
        "notifications.attachments_unavailable",
        "Attachments need the `files` module, which is not running on this server.",
    )
}

impl MailExtras {
    /// Từ yêu cầu: chuẩn hoá địa chỉ (cắt khoảng trắng, chữ thường), bỏ trùng. Địa chỉ sai được thêm vào `problems`
    /// (bên gọi gom với lỗi khác, báo một lần).
    pub(crate) fn from_request(
        request: MailExtrasRequest,
        principal: &Principal,
        problems: &mut Vec<FieldError>,
    ) -> MailExtras {
        let MailExtrasRequest { cc, bcc, attachments } = request;
        let mut addresses = |field: &str, list: Vec<String>| {
            let mut out: Vec<String> = Vec::new();
            for (index, raw) in list.into_iter().enumerate() {
                match crate::recipients::accepted_email(&raw) {
                    None => problems.push(FieldError::new(
                        format!("{field}[{index}]"),
                        "invalid",
                        "must be an email address",
                    )),
                    Some(address) if !out.contains(&address) => out.push(address),
                    Some(_) => {}
                }
            }
            out
        };
        let cc = addresses("cc", cc);
        let bcc = addresses("bcc", bcc);
        let mut unique: Vec<Uuid> = Vec::new();
        for id in attachments {
            if !unique.contains(&id) {
                unique.push(id);
            }
        }
        // Quyền của chính người gửi, kể cả khi là agent có người duyệt: người duyệt với tới file bằng quyền khác (`files.manage`)
        // thì phần chung của hai người không đọc được nó. Người duyệt đã được xét ở `file_problems`, lúc nhận yêu cầu.
        let on_behalf_of = (!unique.is_empty())
            .then(|| principal.behind().first().copied().unwrap_or(principal).snapshot());
        MailExtras { cc, bcc, attachments: unique, on_behalf_of, content: None }
    }

    /// Lỗi của các file đính kèm không có hay người gọi không xem được (báo như nhau: `files` trả cùng một lỗi cho cả
    /// hai), để bên gọi gom với lỗi khác. `named`: danh sách như người gọi gửi, còn file trùng, để lỗi trỏ đúng ô (mọi ô nêu
    /// file đó) của họ.
    pub(crate) async fn file_problems(
        &self,
        named: &[Uuid],
        files: Option<&dyn Files>,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Vec<FieldError>, Error> {
        if self.attachments.is_empty() {
            return Ok(Vec::new());
        }
        let files = files.ok_or_else(attachments_unavailable)?;
        let mut missing = Vec::new();
        for id in &self.attachments {
            match files.find(tenant, principal, *id).await {
                Ok(_) => {}
                // Agent xem được, người duyệt thì không: nói đúng là họ thiếu.
                Err(error) if error.code() == "kernel.approval_too_narrow" => return Err(error),
                // `files` không phân biệt "không có" với "không được xem"; lỗi quyền khác cũng giấu như vậy.
                Err(error)
                    if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::Forbidden) =>
                {
                    missing.push(*id);
                }
                Err(error) => return Err(error),
            }
        }
        let at = named.iter().enumerate().filter(|(_, id)| missing.contains(id));
        let problem = |(index, _): (usize, &Uuid)| {
            FieldError::new(
                format!("attachments[{index}]"),
                "not_found",
                "there is no such file, or you may not view it",
            )
        };
        Ok(at.map(problem).collect())
    }

    /// JSON để lưu; `None` khi không có gì thêm.
    pub(crate) fn stored(&self) -> Result<Option<String>, Error> {
        if *self == MailExtras::default() {
            return Ok(None);
        }
        serde_json::to_string(self)
            .map(Some)
            .map_err(|error| Error::internal(format!("mail extras not serializable: {error}")))
    }

    /// Đọc từ cột; dòng hỏng (sửa tay) thì lỗi, không gửi email thiếu bản sao hay đính kèm.
    pub(crate) fn load(raw: Option<&str>) -> Result<MailExtras, Error> {
        match raw {
            None => Ok(MailExtras::default()),
            Some(raw) => serde_json::from_str(raw)
                .map_err(|error| Error::internal(format!("mail extras unreadable: {error}"))),
        }
    }

    /// Đặt bản sao, đính kèm và người gọi vào `mail` (nội dung đặt riêng).
    pub(crate) fn apply(self, mut mail: Mail) -> Mail {
        for address in self.cc {
            mail = mail.cc(address);
        }
        for address in self.bcc {
            mail = mail.bcc(address);
        }
        for id in self.attachments {
            mail = mail.attach(id);
        }
        // Trường công khai của `Mail` (hợp đồng kernel): gán thẳng bản chụp đã lưu lúc yêu cầu.
        mail.on_behalf_of = self.on_behalf_of;
        mail
    }

    /// Địa chỉ cc và ID file để hiện trong nhật ký gửi; bcc không bao giờ ra ngoài.
    pub(crate) fn visible(raw: Option<&str>) -> (Vec<String>, Vec<Uuid>) {
        match MailExtras::load(raw) {
            Ok(extras) => (extras.cc, extras.attachments),
            Err(_) => (Vec::new(), Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chuan_hoa_bo_trung_va_bao_moi_loi_mot_lan() {
        let caller = Principal::new(Uuid::from_u128(1), Vec::<String>::new());
        let mut problems = Vec::new();
        let request = MailExtrasRequest {
            cc: vec!["x".to_owned(), "ok@example.com".to_owned()],
            // `КОТ` chỉ giống chữ Latin khi viết hoa: từ chối như auth.
            bcc: vec!["bad".to_owned(), "\u{41A}\u{41E}\u{422}@example.com".to_owned()],
            attachments: Vec::new(),
        };
        MailExtras::from_request(request, &caller, &mut problems);
        let fields: Vec<&str> = problems.iter().map(|f| f.field.as_str()).collect();
        assert_eq!(fields, ["cc[0]", "bcc[0]", "bcc[1]"]);
        let mut problems = Vec::new();

        let file = Uuid::now_v7();
        let request = MailExtrasRequest {
            cc: vec![" A@Example.com ".to_owned(), "a@example.com".to_owned()],
            bcc: vec!["b@example.com".to_owned()],
            attachments: vec![file, file],
        };
        let extras = MailExtras::from_request(request, &caller, &mut problems);
        assert!(problems.is_empty());
        assert_eq!(extras.cc, ["a@example.com"]);
        assert_eq!(extras.attachments, [file]);
        assert!(extras.on_behalf_of.is_some());
        let raw = extras.stored().unwrap();
        assert_eq!(MailExtras::load(raw.as_deref()).unwrap(), extras);
        assert_eq!(
            MailExtras::visible(raw.as_deref()),
            (vec!["a@example.com".to_owned()], vec![file])
        );
        // Không đính kèm: không giữ bản chụp quyền.
        let request = MailExtrasRequest {
            bcc: vec!["b@example.com".to_owned()],
            ..MailExtrasRequest::default()
        };
        let plain = MailExtras::from_request(request, &caller, &mut problems);
        assert!(plain.on_behalf_of.is_none());
        assert_eq!(MailExtras::default().stored().unwrap(), None);
    }
}
