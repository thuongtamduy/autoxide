//! Bên xử lý dữ liệu (G22 mục 5): máy chủ SMTP nhận địa chỉ, tên và nội dung thư. Của riêng khách khi khách đã đặt
//! (`mail.connection.smtp.url`, nước ở `mail.connection.smtp.country`), không thì của máy chủ
//! (`AUTOXIDE_MAIL_SMTP_URL`, `AUTOXIDE_MAIL_SMTP_COUNTRY`). Thư ghi ra file (chưa đặt SMTP) không đi đâu cả.

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::{DataProcessors, Processor, ProcessorService, data_kind};
use autoxide_kernel::tenancy::{TenantContext, TenantSettings};

use crate::config::MailConfig;
use crate::service::{TENANT_SMTP_COUNTRY, TENANT_SMTP_URL};

pub(crate) struct MailProcessors {
    /// Máy chủ SMTP chung: (tên máy, nước).
    server: Option<(String, Option<String>)>,
    settings: Arc<dyn TenantSettings>,
}

impl MailProcessors {
    pub(crate) fn new(config: &MailConfig, settings: Arc<dyn TenantSettings>) -> Self {
        let server = server_of(config.smtp_url.as_deref(), config.smtp_country.clone());
        MailProcessors { server, settings }
    }
}

/// Bên nhận của máy chủ SMTP chung `smtp_url`. Tên máy một nhãn (`smtp://relay:25`) không qua được kiểm tên máy: vẫn
/// là một máy chủ SMTP nhận dữ liệu — ghi tên chung thay vì bỏ dòng khỏi sổ.
fn server_of(smtp_url: Option<&str>, country: Option<String>) -> Option<(String, Option<String>)> {
    smtp_url.map(|url| (smtp_host(url).unwrap_or_else(|| "SMTP server".to_owned()), country))
}

/// Tên máy của URL SMTP, bỏ tên đăng nhập / mật khẩu (không bao giờ vào sổ).
pub(crate) fn smtp_host(url: &str) -> Option<String> {
    // Trình phân tích URL tách `user:pass@` đúng cả khi mật khẩu có `/`, `?` hay `#`. Tên đăng nhập dán nhầm vào chỗ
    // tên máy (`smtps://AKIA…:abc/def@host`) trông như tên máy: chỉ nhận tên có dấu chấm, IP hay `localhost`, để sổ
    // bên xử lý không chép tên đăng nhập SMTP.
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?.trim().to_ascii_lowercase();
    if let Some(ipv6) = host.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        return Some(ipv6.to_owned());
    }
    (host.contains('.') || host == "localhost").then_some(host)
}

#[autoxide_kernel::async_trait]
impl DataProcessors for MailProcessors {
    async fn processors(&self, tenant: &TenantContext) -> Result<Vec<Processor>, Error> {
        let own = self.settings.get(tenant, &TENANT_SMTP_URL).await?;
        let (host, country) = match own {
            Some(url) => {
                let country = self
                    .settings
                    .get(tenant, &TENANT_SMTP_COUNTRY)
                    .await?
                    .map(|value| value.as_str().trim().to_ascii_uppercase());
                (smtp_host(url.as_str()).unwrap_or_else(|| "SMTP server".to_owned()), country)
            }
            None => match &self.server {
                Some((host, country)) => (host.clone(), country.clone()),
                None => return Ok(Vec::new()),
            },
        };
        Ok(vec![
            Processor::new("mail.smtp", host, ProcessorService::Mail)
                .data([data_kind::EMAIL, data_kind::NAME, data_kind::FREE_TEXT])
                .subjects(["customers", "staff", "subscribers"])
                .country(country.as_deref())
                .purpose("Sending the tenant's mail (account, order and marketing messages)"),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_may_smtp_khong_lo_mat_khau() {
        assert_eq!(
            smtp_host("smtps://user:p%40ss@Smtp.Example.com:465").as_deref(),
            Some("smtp.example.com")
        );
        assert_eq!(smtp_host("smtp://mail.local?tls=required").as_deref(), Some("mail.local"));
        assert_eq!(smtp_host("nope"), None);
        // Tên đăng nhập SMTP có `/` (bị cắt sai chỗ) không bao giờ thành tên bên nhận.
        assert_eq!(
            smtp_host("smtps://AKIAEXAMPLE:abc/def@email-smtp.us-east-1.amazonaws.com"),
            None
        );
        assert_eq!(smtp_host("smtp://host?tls=required"), None);
        // Máy chủ chung tên một nhãn vẫn vào sổ, dưới tên chung.
        assert_eq!(
            server_of(Some("smtp://mailhog:1025"), None),
            Some(("SMTP server".to_owned(), None))
        );
        assert_eq!(server_of(None, None), None);
    }
}
