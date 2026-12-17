//! Bước kiểm của `mail` cho `autoxide doctor`: máy chủ SMTP có nhận kết nối (và đăng nhập)
//! không; chưa cấu hình SMTP thì cảnh báo rằng mail chỉ được ghi ra file, không gửi đi. Kết nối được mà cấu hình còn
//! sai thường gặp (người gửi còn tên miền `localhost`, SMTP không mã hoá tới máy khác) thì cảnh báo.

use std::sync::Arc;

use autoxide_kernel::unstable::doctor::{Finding, Probe};
use lettre::message::Mailbox;

use crate::transport::Transport;

pub(crate) struct SmtpProbe {
    pub transport: Arc<Transport>,
    /// `AUTOXIDE_MAIL_FROM`.
    pub from: Mailbox,
    /// `AUTOXIDE_MAIL_SMTP_URL` (đã kiểm lúc đọc cấu hình).
    pub url: Option<String>,
}

impl SmtpProbe {
    /// Cấu hình sai thường gặp khi đã có SMTP: (lời báo, gợi ý) của điều đầu tiên gặp.
    fn misconfiguration(&self) -> Option<(String, &'static str)> {
        let domain = self.from.email.domain().to_ascii_lowercase();
        // Tên miền không có trên Internet: máy chủ nhận từ chối hay xếp vào thư rác (không qua được SPF / DMARC).
        if !domain.contains('.')
            || [".localhost", ".local", ".internal"].iter().any(|end| domain.ends_with(end))
        {
            return Some((
                format!(
                    "AUTOXIDE_MAIL_FROM uses the domain `{domain}`, which receiving servers cannot check"
                ),
                "Set AUTOXIDE_MAIL_FROM to an address on your own domain that your SMTP server may send from \
                 (SPF, DKIM and DMARC: see docs/RUNBOOK.md).",
            ));
        }
        let url = url::Url::parse(self.url.as_deref()?).ok()?;
        let tls =
            url.query_pairs().find(|(key, _)| key == "tls").map(|(_, value)| value.into_owned());
        let encrypted = url.scheme() == "smtps" || tls.as_deref() == Some("required");
        // Máy chủ chuyển tiếp chạy ngay trên máy này (Postfix ở 127.0.0.1) thì không có mạng để nghe lén.
        // `smtp://` không phải lược đồ "đặc biệt" của URL: `url` trả host dạng chữ kể cả khi là IP, nên đọc lại.
        let local = url.host_str().is_some_and(|host| {
            let host = host.trim_start_matches('[').trim_end_matches(']');
            host.eq_ignore_ascii_case("localhost")
                || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
        });
        if !encrypted && !local {
            return Some((
                "AUTOXIDE_MAIL_SMTP_URL is not encrypted: mail (password reset links included) crosses the \
                 network in clear text"
                    .to_owned(),
                "Use `smtps://host:465` or `smtp://host:587?tls=required`.",
            ));
        }
        None
    }
}

#[autoxide_kernel::async_trait]
impl Probe for SmtpProbe {
    async fn probe(&self) -> Finding {
        match self.transport.as_ref() {
            Transport::File(dir) => Finding::warning(format!(
                "AUTOXIDE_MAIL_SMTP_URL is not set: mail is written to files in {} instead of \
                 being sent.",
                dir.display()
            ))
            .with_hint("Set AUTOXIDE_MAIL_SMTP_URL to your mail provider's SMTP address before going live."),
            Transport::Smtp(smtp) => match smtp.test_connection().await {
                Ok(true) => match self.misconfiguration() {
                    Some((message, hint)) => Finding::warning(message).with_hint(hint),
                    None => Finding::ok("The SMTP server accepted a connection."),
                },
                Ok(false) => Finding::failed("the SMTP server did not answer a NOOP command")
                    .with_hint("Check the host and port in AUTOXIDE_MAIL_SMTP_URL."),
                Err(error) => Finding::failed(format!("cannot reach the SMTP server: {error}"))
                    .with_hint(
                        "Check the host, port, user and password in AUTOXIDE_MAIL_SMTP_URL, and \
                         that this server may connect to it.",
                    ),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::unstable::doctor::Status;

    use super::*;

    fn probe(transport: Arc<Transport>, url: Option<&str>) -> SmtpProbe {
        probe_from(transport, url, "Shop <no-reply@shop.example>")
    }

    fn probe_from(transport: Arc<Transport>, url: Option<&str>, from: &str) -> SmtpProbe {
        SmtpProbe { transport, from: from.parse().unwrap(), url: url.map(str::to_owned) }
    }

    /// Máy chủ SMTP giả nhận kết nối và trả lời NOOP: đủ cho `test_connection`.
    async fn smtp_answering_noop() -> u16 {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let (reader, mut writer) = socket.into_split();
                let mut lines = BufReader::new(reader).lines();
                writer.write_all(b"220 fake ESMTP\r\n").await.unwrap();
                while let Ok(Some(line)) = lines.next_line().await {
                    let reply: &[u8] =
                        if line.starts_with("QUIT") { b"221 bye\r\n" } else { b"250 ok\r\n" };
                    if writer.write_all(reply).await.is_err() {
                        break;
                    }
                }
            }
        });
        port
    }

    /// Kết nối được nhưng người gửi còn `localhost` (mặc định): cảnh báo, không "ok".
    #[tokio::test]
    async fn nguoi_gui_localhost_thi_canh_bao() {
        let port = smtp_answering_noop().await;
        let url = format!("smtp://127.0.0.1:{port}");
        let transport = Arc::new(Transport::new(Some(&url), "unused".into()).unwrap());
        let finding =
            probe_from(transport.clone(), Some(&url), "Autoxide <noreply@localhost>").probe().await;
        assert_eq!(finding.status, Status::Warning, "{finding:?}");
        assert!(finding.message.contains("AUTOXIDE_MAIL_FROM"), "{}", finding.message);
        // Người gửi thật, relay trên chính máy này (không mã hoá vẫn ổn): ok.
        let finding = probe(transport, Some(&url)).probe().await;
        assert_eq!(finding.status, Status::Ok, "{finding:?}");
    }

    /// SMTP không mã hoá tới máy khác: cảnh báo; có mã hoá bắt buộc thì không.
    #[test]
    fn smtp_khong_ma_hoa_toi_may_khac_thi_canh_bao() {
        let transport = Arc::new(Transport::new(None, "unused".into()).unwrap());
        let plain = probe(transport.clone(), Some("smtp://relay.example.com:25"));
        assert!(plain.misconfiguration().unwrap().0.contains("not encrypted"));
        for url in ["smtps://u:p@relay.example.com", "smtp://relay.example.com:587?tls=required"] {
            assert!(probe(transport.clone(), Some(url)).misconfiguration().is_none(), "{url}");
        }
    }

    #[tokio::test]
    async fn chua_co_smtp_thi_canh_bao() {
        let transport = Arc::new(Transport::new(None, "mail-out".into()).unwrap());
        let finding = probe(transport, None).probe().await;
        assert_eq!(finding.status, Status::Warning);
        assert!(finding.message.contains("mail-out"), "{}", finding.message);
    }

    /// Cổng không ai nghe: báo hỏng kèm gợi ý, không treo.
    #[tokio::test]
    async fn smtp_khong_tra_loi_thi_hong() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let url = format!("smtp://127.0.0.1:{port}");
        let transport = Arc::new(Transport::new(Some(&url), "unused".into()).unwrap());
        let finding = probe(transport, Some(&url)).probe().await;
        assert_eq!(finding.status, Status::Failed, "{finding:?}");
        assert!(finding.hint.unwrap().contains("AUTOXIDE_MAIL_SMTP_URL"));
    }
}
