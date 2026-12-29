//! Cấu hình của module `mail`. Mọi biến mang tiền tố `AUTOXIDE_MAIL_`.

use std::path::PathBuf;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};
use lettre::message::Mailbox;
use lettre::{AsyncSmtpTransport, Tokio1Executor};

pub(crate) const SMTP_URL: Setting = Setting::new(
    "AUTOXIDE_MAIL_SMTP_URL",
    "SMTP server that sends mail: `smtps://user:password@host:465` (TLS), or \
     `smtp://user:password@host:587?tls=required` (STARTTLS). With a password, the connection must be \
     encrypted: plain `smtp://` and `?tls=opportunistic` are refused at start-up (they can send the password \
     unencrypted); a server that needs no sign-in may use `smtp://host:port`. Percent-encode special characters \
     in the user and password. When unset, mail is written as `.eml` files to \
     AUTOXIDE_MAIL_FILE_DIR instead of being sent — fine for development, not for production.",
)
.stable()
.secret()
.with_example("smtps://user:password@smtp.example.com:465");

pub(crate) const SMTP_COUNTRY: Setting = Setting::new(
    "AUTOXIDE_MAIL_SMTP_COUNTRY",
    "Country (ISO 3166-1 alpha-2) of the company that runs AUTOXIDE_MAIL_SMTP_URL, or of its servers when they are \
     in another country, for the register of data processors and transfers abroad. Unset: not known; tenants \
     sending mail through it are asked to declare it.",
)
.with_example("VN");

pub(crate) const FROM: Setting = Setting::new(
    "AUTOXIDE_MAIL_FROM",
    "Sender of every mail, as `Name <address>` or `address`. Use an address your SMTP server \
     may send from.",
)
.stable()
.with_default("Autoxide <noreply@localhost>");

pub(crate) const RETURN_PATH: Setting = Setting::new(
    "AUTOXIDE_MAIL_RETURN_PATH",
    "Envelope sender (SMTP `MAIL FROM`, the `Return-Path` the receiving server writes) of mail sent through \
     AUTOXIDE_MAIL_SMTP_URL: the address that delivery reports (bounces, RFC 3464) go to. Point it at a mailbox your \
     bounce connector reads (`POST /api/v1/mail/bounces/feedback`, or `MailFeedback` in process); the reports carry \
     the mail's `Message-ID`, which ties them to the tenant and the mail. Unset: the address of AUTOXIDE_MAIL_FROM. \
     Its domain should pass SPF for your SMTP server. A tenant's own SMTP server (`mail.connection.smtp.url`) uses \
     that tenant's sender instead.",
)
.with_example("bounces@mail.example.com");

pub(crate) const FILE_DIR: Setting = Setting::new(
    "AUTOXIDE_MAIL_FILE_DIR",
    "Directory where mail is written when AUTOXIDE_MAIL_SMTP_URL is unset; created when \
     missing.",
)
.with_default("data/mail");

pub(crate) const ALLOW_PRIVATE_NETWORKS: Setting = Setting::new(
    "AUTOXIDE_MAIL_ALLOW_PRIVATE_NETWORKS",
    "Allow a tenant's own SMTP server (tenant setting `mail.connection.smtp.url`) in private or \
     local networks (`localhost`, `10.x`, `192.168.x`, …). Off by default: tenants could otherwise \
     make this server connect to internal services. Turn it on only when every tenant is trusted. \
     AUTOXIDE_MAIL_SMTP_URL (set by the operator) is never restricted.",
)
.with_default("false");

pub(crate) const HARD_BOUNCE_LIMIT: Setting = Setting::new(
    "AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT",
    "Hard bounces after which mail to an address is suppressed for that tenant, 1 to 20. Counted: \
     the receiving server refuses the recipient address itself with enhanced status 5.1.1, 5.1.2, \
     5.1.3, 5.1.6 or 5.1.10, at most once per 24 hours (a burst of failures counts once). Not \
     counted: sender-side errors (5.1.7, 5.1.8), a disabled mailbox (5.2.1), full mailbox (5.2.2), \
     message too big (5.2.3), replies without an \
     enhanced status. A tenant's administrator lists and releases suppressed addresses at \
     `/api/v1/mail/bounces`. Hard bounces of mail with a private recipient count the same way \
     on a hidden record that, at the limit, stops only such mail; releasing or deleting the \
     address's record clears it.",
)
.with_default("3");

pub(crate) const BOUNCE_RETENTION_DAYS: Setting = Setting::new(
    "AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS",
    "Days a bounce record (an email address and why mail to it failed) is kept after its last \
     bounce or skipped mail, 30 to 3650; a suppressed address is mailed again once its record is \
     gone.",
)
.with_default("365");

pub(crate) const MESSAGE_RETENTION_DAYS: Setting = Setting::new(
    "AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS",
    "Days a row of the mail log (masked recipient, template, status, provider code of one mail; never its \
     subject or body) is kept after the mail was queued, 1 to 3650.",
)
.with_default("90");

pub(crate) const TENANT_PER_MINUTE: Setting = Setting::new(
    "AUTOXIDE_MAIL_TENANT_PER_MINUTE",
    "Mails one tenant may send per minute, 0 to 1000000 (`0`: no limit per minute). More wait in the queue and go \
     out when the minute is over: they are not dropped and do not count as failed attempts. Platform staff may set a \
     tenant's level (limit `mail.rate_per_minute`); a tenant may lower its own (setting `mail.rate.per_minute`).",
)
.with_default("60");

pub(crate) const TENANT_PER_HOUR: Setting = Setting::new(
    "AUTOXIDE_MAIL_TENANT_PER_HOUR",
    "Mails one tenant may send per hour, 0 to 1000000 (`0`: no limit per hour). More wait in the queue and go out \
     when the hour is over: they are not dropped and do not count as failed attempts. Platform staff may set a \
     tenant's level (limit `mail.rate_per_hour`); a tenant may lower its own (setting `mail.rate.per_hour`).",
)
.with_default("1000");

pub(crate) const ACCOUNT_PER_MINUTE: Setting = Setting::new(
    "AUTOXIDE_MAIL_ACCOUNT_PER_MINUTE",
    "Account mails (email verification, password reset, sign-in link) one tenant may send per minute, 0 \
     to 1000000 (`0`: no limit per minute). They use this budget instead of AUTOXIDE_MAIL_TENANT_PER_MINUTE, so a \
     burst of other mail does not hold them back past the expiry of their link; more wait in the queue.",
)
.with_default("30");

pub(crate) const ACCOUNT_PER_HOUR: Setting = Setting::new(
    "AUTOXIDE_MAIL_ACCOUNT_PER_HOUR",
    "Account mails one tenant may send per hour, 0 to 1000000 (`0`: no limit per hour); their own budget, apart from \
     AUTOXIDE_MAIL_TENANT_PER_HOUR. More wait in the queue.",
)
.with_default("300");

pub(crate) const MAX_RECIPIENTS: Setting = Setting::new(
    "AUTOXIDE_MAIL_MAX_RECIPIENTS",
    "Most recipients of one mail, `to`, `cc` and `bcc` together, 1 to 1000. Each recipient is sent, counted against \
     the tenant's sending limits and logged on its own.",
)
.with_default("50");

pub(crate) const MAX_ATTACHMENTS: Setting = Setting::new(
    "AUTOXIDE_MAIL_MAX_ATTACHMENTS",
    "Most files attached to one mail, 0 to 100 (`0`: no attachments).",
)
.with_default("10");

pub(crate) const MAX_ATTACHMENT_BYTES: Setting = Setting::new(
    "AUTOXIDE_MAIL_MAX_ATTACHMENT_BYTES",
    "Most bytes of all the files attached to one mail together, 0 to 52428800 (50 MiB). Encoding adds about a third \
     on the wire; many mail servers refuse mail above 10 to 25 MB.",
)
.with_default("10485760");

#[derive(Debug, Clone)]
pub(crate) struct MailConfig {
    /// `None`: ghi mail ra file.
    pub smtp_url: Option<String>,
    /// `AUTOXIDE_MAIL_SMTP_COUNTRY`: nước của máy chủ SMTP chung (sổ bên xử lý).
    pub smtp_country: Option<String>,
    pub from: Mailbox,
    /// `AUTOXIDE_MAIL_RETURN_PATH`: người gửi trong envelope SMTP của thư qua máy chủ chung; `None`: địa chỉ của `from`.
    pub return_path: Option<lettre::Address>,
    pub file_dir: PathBuf,
    /// `AUTOXIDE_MAIL_ALLOW_PRIVATE_NETWORKS`.
    pub allow_private_networks: bool,
    /// `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT`.
    pub hard_bounce_limit: u32,
    /// `AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS`.
    pub bounce_retention_days: u32,
    /// `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS`.
    pub message_retention_days: u32,
    /// `AUTOXIDE_MAIL_TENANT_PER_MINUTE` (`0`: tắt).
    pub tenant_per_minute: u32,
    /// `AUTOXIDE_MAIL_TENANT_PER_HOUR` (`0`: tắt).
    pub tenant_per_hour: u32,
    /// `AUTOXIDE_MAIL_ACCOUNT_PER_MINUTE`, `AUTOXIDE_MAIL_ACCOUNT_PER_HOUR` (`0`: tắt): ngân sách riêng của thư tài khoản.
    pub account_per_minute: u32,
    pub account_per_hour: u32,
    /// `AUTOXIDE_MAIL_MAX_RECIPIENTS`, `AUTOXIDE_MAIL_MAX_ATTACHMENTS`, `AUTOXIDE_MAIL_MAX_ATTACHMENT_BYTES`.
    pub limits: Limits,
}

/// Giới hạn của một thư.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub recipients: usize,
    pub attachments: usize,
    pub attachment_bytes: u64,
}

impl MailConfig {
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Self, Invalid> {
        let smtp_url = reader.optional_with(&SMTP_URL, |raw| {
            // Kiểm ngay lúc khởi động: URL sai thì báo trước, đừng đợi tới mail đầu tiên.
            AsyncSmtpTransport::<Tokio1Executor>::from_url(raw).map_err(|_| {
                "must be an SMTP URL like `smtps://user:password@host:465` or \
                 `smtp://user:password@host:587?tls=required`"
                    .to_owned()
            })?;
            // Mật khẩu không bao giờ đi qua kết nối không mã hoá: báo lúc khởi động, không đợi thư đầu tiên. Không có
            // cửa thoát: máy chủ nội bộ không cần đăng nhập thì dùng URL không mật khẩu (`smtp://127.0.0.1:1025`).
            match url::Url::parse(raw) {
                Ok(url) if crate::transport::password_encrypted(&url) => Ok(raw.to_owned()),
                _ => Err(crate::transport::PLAINTEXT_PASSWORD.to_owned()),
            }
        });
        let from = reader.get_with(&FROM, |raw| {
            raw.parse::<Mailbox>()
                .map_err(|_| "must be a mail address, like `Name <noreply@example.com>`".to_owned())
        });
        let return_path = reader.optional_with(&RETURN_PATH, |raw| {
            let address = raw.trim().parse::<lettre::Address>().map_err(|_| {
                "must be a bare mail address, like `bounces@mail.example.com`".to_owned()
            })?;
            // Cùng luật địa chỉ như người nhận (không local part trong nháy, không ký tự lạ, dạng gốc lẫn dạng chữ thường).
            if autoxide_kernel::unstable::email::accepts(address.as_ref()) {
                Ok(address)
            } else {
                Err("must be a bare mail address, like `bounces@mail.example.com`".to_owned())
            }
        });
        let smtp_country = reader.optional_with(&SMTP_COUNTRY, |raw| {
            autoxide_kernel::unstable::tenancy::parse_country(raw, "country").map_err(|_| {
                "must be a two-letter country code (ISO 3166-1 alpha-2), like `VN`".to_owned()
            })
        });
        let file_dir = reader.get_with(&FILE_DIR, |raw| Ok(PathBuf::from(raw)));
        let allow_private_networks = reader.get::<bool>(&ALLOW_PRIVATE_NETWORKS);
        let hard_bounce_limit = reader.get_with(&HARD_BOUNCE_LIMIT, |raw| {
            autoxide_kernel::config::parse_in_range(raw, 1u32, 20)
        });
        let bounce_retention_days = reader.get_with(&BOUNCE_RETENTION_DAYS, |raw| {
            autoxide_kernel::config::parse_in_range(raw, 30u32, 3650)
        });
        let message_retention_days = reader.get_with(&MESSAGE_RETENTION_DAYS, |raw| {
            autoxide_kernel::config::parse_in_range(raw, 1u32, 3650)
        });
        let tenant_per_minute = reader.get_with(&TENANT_PER_MINUTE, |raw| {
            autoxide_kernel::config::parse_in_range(raw, 0u32, 1_000_000)
        });
        let tenant_per_hour = reader.get_with(&TENANT_PER_HOUR, |raw| {
            autoxide_kernel::config::parse_in_range(raw, 0u32, 1_000_000)
        });
        let account_per_minute = reader.get_with(&ACCOUNT_PER_MINUTE, |raw| {
            autoxide_kernel::config::parse_in_range(raw, 0u32, 1_000_000)
        });
        let account_per_hour = reader.get_with(&ACCOUNT_PER_HOUR, |raw| {
            autoxide_kernel::config::parse_in_range(raw, 0u32, 1_000_000)
        });
        let recipients = reader.get_with(&MAX_RECIPIENTS, |raw| {
            autoxide_kernel::config::parse_in_range(raw, 1usize, 1000)
        });
        let attachments = reader.get_with(&MAX_ATTACHMENTS, |raw| {
            autoxide_kernel::config::parse_in_range(raw, 0usize, 100)
        });
        let attachment_bytes = reader.get_with(&MAX_ATTACHMENT_BYTES, |raw| {
            autoxide_kernel::config::parse_in_range(raw, 0u64, 52_428_800)
        });
        Ok(MailConfig {
            smtp_url: smtp_url?,
            smtp_country: smtp_country?,
            from: from?,
            return_path: return_path?,
            file_dir: file_dir?,
            allow_private_networks: allow_private_networks?,
            hard_bounce_limit: hard_bounce_limit?,
            bounce_retention_days: bounce_retention_days?,
            message_retention_days: message_retention_days?,
            tenant_per_minute: tenant_per_minute?,
            tenant_per_hour: tenant_per_hour?,
            account_per_minute: account_per_minute?,
            account_per_hour: account_per_hour?,
            limits: Limits {
                recipients: recipients?,
                attachments: attachments?,
                attachment_bytes: attachment_bytes?,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::unstable::config::ConfigSource;

    fn read(pairs: &[(&str, &str)]) -> Result<MailConfig, String> {
        let source = ConfigSource::from_pairs(pairs.iter().copied());
        let mut reader = ConfigReader::new(&source);
        let config = MailConfig::read(&mut reader);
        reader.finish(config).map(|(config, _)| config).map_err(|errors| errors.to_string())
    }

    #[test]
    fn mac_dinh_ghi_ra_file() {
        let config = read(&[]).unwrap();

        assert_eq!(config.smtp_url, None);
        assert_eq!(config.from.to_string(), "Autoxide <noreply@localhost>");
        assert_eq!(config.file_dir, PathBuf::from("data/mail"));
        assert!(!config.allow_private_networks);
        assert_eq!(config.return_path, None);
        assert_eq!((config.tenant_per_minute, config.tenant_per_hour), (60, 1000));
        assert_eq!(config.message_retention_days, 90);
        assert_eq!(
            (config.limits.recipients, config.limits.attachments, config.limits.attachment_bytes),
            (50, 10, 10_485_760)
        );
    }

    #[test]
    fn gia_tri_sai_bi_bao_va_khong_lo_mat_khau() {
        let error = read(&[
            ("AUTOXIDE_MAIL_SMTP_URL", "ftp://user:s3cr3t@host"),
            ("AUTOXIDE_MAIL_FROM", "not an address"),
        ])
        .unwrap_err();

        assert!(error.contains("AUTOXIDE_MAIL_SMTP_URL: must be an SMTP URL"), "{error}");
        assert!(error.contains("AUTOXIDE_MAIL_FROM: must be a mail address"), "{error}");
        assert!(!error.contains("s3cr3t"), "{error}");
        assert!(read(&[("AUTOXIDE_MAIL_SMTP_URL", "smtps://u:p@smtp.example.com")]).is_ok());
        let error = read(&[("AUTOXIDE_MAIL_RETURN_PATH", "Bounces <b@example.com>")]).unwrap_err();
        assert!(
            error.contains("AUTOXIDE_MAIL_RETURN_PATH: must be a bare mail address"),
            "{error}"
        );
        // Chỉ giống chữ Latin khi viết hoa (`КОТ`): cùng luật với người nhận, từ chối.
        let error = read(&[("AUTOXIDE_MAIL_RETURN_PATH", "\u{41A}\u{41E}\u{422}@example.com")])
            .unwrap_err();
        assert!(
            error.contains("AUTOXIDE_MAIL_RETURN_PATH: must be a bare mail address"),
            "{error}"
        );
        let config = read(&[("AUTOXIDE_MAIL_RETURN_PATH", "bounces@mail.example.com")]).unwrap();
        assert_eq!(config.return_path.unwrap().to_string(), "bounces@mail.example.com");
    }

    #[test]
    fn mat_khau_smtp_khong_di_qua_ket_noi_khong_ma_hoa() {
        for url in [
            "smtp://user:s3cr3t@smtp.example.com",
            "smtp://user:s3cr3t@smtp.example.com:587",
            // STARTTLS "nếu có": kẻ đứng giữa xoá dòng STARTTLS của máy chủ là mật khẩu đi trần.
            "smtp://user:s3cr3t@smtp.example.com:587?tls=opportunistic",
        ] {
            let error = read(&[("AUTOXIDE_MAIL_SMTP_URL", url)]).unwrap_err();
            assert!(error.contains("AUTOXIDE_MAIL_SMTP_URL"), "{url}: {error}");
            assert!(error.contains("tls=required"), "{url}: {error}");
            assert!(!error.contains("s3cr3t"), "{url}: {error}");
        }
        for url in [
            "smtps://user:s3cr3t@smtp.example.com",
            "smtp://user:s3cr3t@smtp.example.com:587?tls=required",
            // Không đăng nhập (máy chủ nội bộ, Mailpit lúc dev): không có mật khẩu để lộ.
            "smtp://127.0.0.1:1025",
        ] {
            assert!(read(&[("AUTOXIDE_MAIL_SMTP_URL", url)]).is_ok(), "{url}");
        }
    }
}
