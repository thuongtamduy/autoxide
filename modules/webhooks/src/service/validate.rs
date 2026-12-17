//! Kiểm đầu vào của endpoint (địa chỉ, mô tả, danh sách event): gom mọi lỗi, báo một lần.

use std::collections::BTreeMap;

use autoxide_kernel::error::{Error, FieldError};

use super::{ALL_EVENTS, DESCRIPTION_MAX_LENGTH, MAX_EVENTS, URL_MAX_LENGTH, WebhookService};

/// Đầu vào đã kiểm của một endpoint; trường `None`: không đổi.
pub(crate) struct Checked {
    /// Địa chỉ đã chuẩn hoá.
    pub url: Option<String>,
    /// Danh sách event đã sắp, bỏ trùng.
    pub events: Option<Vec<String>>,
    /// Header tuỳ biến, tên viết thường.
    pub headers: Option<BTreeMap<String, String>>,
}

impl WebhookService {
    /// Kiểm đầu vào của một endpoint (trường `None` bỏ qua) và báo mọi lỗi một lần.
    pub(super) fn check(
        &self,
        url: Option<&str>,
        description: Option<&str>,
        events: Option<Vec<String>>,
        headers: Option<BTreeMap<String, String>>,
    ) -> Result<Checked, Error> {
        let mut problems = Vec::new();
        let url = url.and_then(|url| match self.check_url(url) {
            Ok(url) => Some(url),
            Err(problem) => {
                problems.push(problem);
                None
            }
        });
        if description.is_some_and(|text| text.trim().chars().count() > DESCRIPTION_MAX_LENGTH) {
            problems.push(
                FieldError::new(
                    "description",
                    "length",
                    "must be at most {description_max_length} characters long",
                )
                .with_param("description_max_length", DESCRIPTION_MAX_LENGTH),
            );
        }
        let events = events.map(|events| self.check_events(events, &mut problems));
        let headers = headers.map(|headers| crate::headers::check(headers, &mut problems));
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        Ok(Checked { url, events, headers })
    }

    /// Địa chỉ đã kiểm: URL tuyệt đối tới 2048 ký tự, `https` (hoặc `http` khi cấu hình
    /// cho phép), không chứa tên đăng nhập / mật khẩu. Sai thì câu nói rõ phải sửa gì.
    pub(super) fn check_url(&self, raw: &str) -> Result<String, FieldError> {
        let raw = raw.trim();
        if raw.chars().count() > URL_MAX_LENGTH {
            return Err(FieldError::new("url", "invalid", "must be at most {max} characters long")
                .with_param("max", URL_MAX_LENGTH));
        }
        let Ok(url) = reqwest::Url::parse(raw) else {
            return Err(FieldError::new("url", "invalid", "must be an absolute URL"));
        };
        // Đo lại trên địa chỉ đã chuẩn hoá — dạng được lưu: ký tự ngoài ASCII thành `%XX`, tên miền thành punycode,
        // nên có thể dài gấp mấy lần chuỗi gõ vào (Postgres từ chối giá trị dài hơn cột, SQLite thì lưu).
        if url.as_str().len() > URL_MAX_LENGTH {
            return Err(FieldError::new(
                "url",
                "invalid",
                "must be at most {max} characters long once encoded (each non-ASCII character takes \
                 several)",
            )
            .with_param("max", URL_MAX_LENGTH));
        }
        if url.host_str().is_none_or(str::is_empty) {
            return Err(FieldError::new("url", "invalid", "must name a host"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(FieldError::new(
                "url",
                "invalid",
                "must not contain a user name or password",
            ));
        }
        if !self.allow_private_networks && !crate::network::is_public_host(&url) {
            return Err(FieldError::new(
                "url",
                "invalid",
                // Cùng câu với `network::PRIVATE_ADDRESS` (lỗi lúc gửi).
                "points to a private or local network address; webhooks are sent only to public \
                 addresses unless the server sets `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS=true`",
            ));
        }
        match url.scheme() {
            "https" => Ok(url.to_string()),
            "http" if self.allow_http => Ok(url.to_string()),
            _ => Err(FieldError::new(
                "url",
                "invalid",
                "must start with `https://` (`http://` only when the server sets \
                 `AUTOXIDE_WEBHOOKS_ALLOW_HTTP=true`, for development)",
            )),
        }
    }

    /// Danh sách event đã sắp, bỏ trùng; lỗi (rỗng, quá dài, tên không có) ghi vào
    /// `problems`.
    fn check_events(&self, events: Vec<String>, problems: &mut Vec<FieldError>) -> Vec<String> {
        if events.is_empty() || events.len() > MAX_EVENTS {
            problems.push(
                FieldError::new(
                    "events",
                    "length",
                    "must list 1 to {max_events} event names, or `*` for every event",
                )
                .with_param("max_events", MAX_EVENTS),
            );
        }
        for (index, event) in events.iter().enumerate() {
            let event = event.trim();
            // Event chỉ tới người nhận (`EventInfo::to_recipient`) không bao giờ đi webhook: coi như không có. Mẫu
            // `<module>.*` phải khớp ít nhất một event gửi được (gõ sai tên module thì báo, không lặng lẽ nhận 0 event).
            let deliverable = self
                .catalog
                .iter()
                .any(|info| super::matches(event, info.name()) && !info.is_for_recipient());
            if event != ALL_EVENTS && !deliverable {
                problems.push(FieldError::new(
                    format!("events[{index}]"),
                    "unknown",
                    "is not an event of this system or `<module>.*` of a module with events; see \
                     `GET /api/v1/webhooks/events`",
                ));
            }
        }
        let mut events: Vec<String> =
            events.into_iter().map(|event| event.trim().to_owned()).collect();
        events.sort();
        events.dedup();
        events
    }
}
