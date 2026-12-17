//! Link đi kèm thông báo: kiểm giá trị người gọi đưa vào (chống open redirect) và đổi link tương đối thành link đầy đủ
//! cho kênh ngoài (email, SMS, push); hộp thư trong ứng dụng giữ link tương đối.

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::tenancy::SiteLinks;

/// Độ dài tối đa của link, tính bằng byte.
const MAX_LINK_BYTES: usize = 2000;

/// Chính sách link: host cho phép trong link tuyệt đối, và địa chỉ site để đổi link tương đối.
#[derive(Clone, Default)]
pub(crate) struct Links {
    /// Địa chỉ site (`AUTOXIDE_HTTP_PUBLIC_URL`, không có `/` cuối); chưa đặt thì không đổi được link tương đối.
    public_url: Option<String>,
    /// Khách có thể đặt `kernel.public_url` riêng: link tương đối đổi theo địa chỉ đó (`SiteLinks::rewrite`).
    site: SiteLinks,
    /// `(scheme, host[:port])` của link tuyệt đối được nhận: host của site cùng các host khai ở
    /// `AUTOXIDE_NOTIFICATIONS_LINK_HOSTS` (https).
    allowed: Vec<(String, String)>,
}

impl Links {
    pub(crate) fn new(public_url: Option<String>, site: SiteLinks, extra_hosts: &[String]) -> Self {
        let mut allowed: Vec<(String, String)> =
            extra_hosts.iter().map(|host| ("https".to_owned(), host.clone())).collect();
        // Site chạy `http://` (máy phát triển) thì chỉ đúng địa chỉ đó được nhận qua `http`.
        if let Some(origin) = public_url.as_deref().and_then(origin_of) {
            allowed.push(origin);
        }
        Links { public_url, site, allowed }
    }

    /// Địa chỉ công khai của máy chủ (`AUTOXIDE_HTTP_PUBLIC_URL`, không `/` cuối): link tới API của chính máy chủ (huỷ
    /// nhận một chạm), không theo `kernel.public_url` của khách (đó là giao diện, có thể không phục vụ API).
    pub(crate) fn server_url(&self) -> Option<&str> {
        self.public_url.as_deref()
    }

    /// Link hợp lệ: đường dẫn sạch của chính site, hay link `https` tới host của site / host cho phép.
    pub(crate) fn valid(&self, link: &str) -> bool {
        if link.len() > MAX_LINK_BYTES || link.chars().any(char::is_control) {
            return false;
        }
        if link.starts_with('/') {
            return clean_path(link);
        }
        // Dấu `\` trình duyệt coi như `/`: `https:\\evil.com` thành `https://evil.com`; từ chối ở mọi vị trí.
        if link.contains('\\') || link.chars().any(char::is_whitespace) {
            return false;
        }
        // Dạng chuẩn: chỉ ASCII và đúng `<scheme>://<host[:port]>`; parser kiểu RFC 3986 (app di động, trình mail) có thể
        // hiểu `https:host`, host full-width hay `%61pp` khác trình duyệt.
        if !link.is_ascii() {
            return false;
        }
        let Some((scheme, authority)) = origin_of(link) else { return false };
        let raw_authority = link
            .split_once("://")
            .filter(|(raw_scheme, _)| raw_scheme.eq_ignore_ascii_case(&scheme))
            .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""));
        if raw_authority.map(str::to_ascii_lowercase).as_deref() != Some(authority.as_str()) {
            return false;
        }
        // Phần sau host theo cùng luật với link tương đối: `https://site//evil.com` hay `https://site/..//evil.com` cho
        // `pathname` là `//evil.com`, nơi điều hướng theo pathname sẽ sang host khác.
        let rest = link.split_once("://").map_or("", |(_, rest)| rest);
        let tail = rest.find(['/', '?', '#']).map_or("", |at| &rest[at..]);
        if tail.starts_with('/') && !clean_path(tail) || !path_ok(tail) {
            return false;
        }
        self.allowed
            .iter()
            .any(|(allowed_scheme, allowed)| *allowed_scheme == scheme && *allowed == authority)
    }

    /// Link dùng cho kênh ngoài: link tương đối ghép với địa chỉ site của khách (hay của máy chủ); link tuyệt đối giữ
    /// nguyên. Link tương đối mà chưa biết địa chỉ site thì bỏ (`None`), vì link cụt trong email không bấm được.
    pub(crate) async fn external(
        &self,
        tenant: &TenantContext,
        link: Option<&str>,
    ) -> Result<Option<String>, Error> {
        let Some(link) = link else { return Ok(None) };
        // Link đã lưu trước khi luật này có (bản cũ nhận mọi host): không gửi ra ngoài nếu không còn hợp lệ.
        if !self.valid(link) {
            tracing::warn!("stored notification link is no longer valid: link left out");
            return Ok(None);
        }
        if !link.starts_with('/') {
            return Ok(Some(link.to_owned()));
        }
        // `kernel.public_url` của khách là địa chỉ site (giao diện) của khách; chưa đặt thì dùng địa chỉ máy chủ. Máy chủ
        // chưa đặt địa chỉ mà khách có `kernel.public_url`: `rewrite` thay đầu địa chỉ giữ chỗ bằng địa chỉ của khách; còn
        // nguyên địa chỉ giữ chỗ nghĩa là khách cũng không có.
        const PLACEHOLDER: &str = "https://site.invalid";
        let base =
            self.site.rewrite(tenant, self.public_url.as_deref().unwrap_or(PLACEHOLDER)).await?;
        if base == PLACEHOLDER {
            tracing::warn!("relative notification link has no site address to join: link left out");
            return Ok(None);
        }
        Ok(Some(format!("{}{link}", base.trim_end_matches('/'))))
    }
}

/// Đường dẫn sạch của chính site: bắt đầu `/`, ký tự thứ hai không phải `/` hay `\`, không `\` ở đâu cả, không ký tự
/// điều khiển. Dạng mã hoá `%2f` / `%5c` ở đầu cũng bị từ chối: nơi nào giải mã trước khi chuyển hướng sẽ thấy `//`.
fn clean_path(link: &str) -> bool {
    let bytes = link.as_bytes();
    if bytes.first() != Some(&b'/')
        || link.contains('\\')
        || link.chars().any(|c| c.is_control() || c.is_whitespace() || invisible(c))
        || !link.is_ascii()
        || !path_ok(link)
    {
        return false;
    }
    // Ký tự thứ hai không phải `/` (`//host` là địa chỉ khác); dạng `%2f` / `%5c` do `path_ok` chặn.
    bytes.get(1) != Some(&b'/')
}

/// Ký tự vô hình hay đảo chiều hiển thị (nhóm Cf): link in nguyên văn trong email / SMS, RLO làm nó trông như trỏ chỗ khác.
fn invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// Phần đường dẫn (trước `?` / `#`) của link, đã qua kiểm ở trên, phải ổn định khi bên nhận chuẩn hoá nó: không đoạn
/// `.` / `..` (kể cả `%2e`), và không `%XX` giải ra `/`, `\\`, khoảng trắng hay điều khiển — nơi giải mã một lần rồi
/// chuẩn hoá sẽ biến `/a%2f..%2f%2fevil.com` hay `/x/.%09.//evil.com` thành `//evil.com`.
fn path_ok(path: &str) -> bool {
    let path = path.split(['?', '#']).next().unwrap_or("");
    let bytes = path.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let byte = path.get(at + 1..at + 3).and_then(|hex| u8::from_str_radix(hex, 16).ok());
            match byte {
                // Chỉ ASCII in được: `%25` (mã hoá hai lần), `%80`+ (chữ vô hình / bidi dạng UTF-8), `/`, `\\`, điều khiển bị loại.
                Some(byte)
                    if (0x21..0x7f).contains(&byte) && !matches!(byte, b'/' | b'\\' | b'%') => {}
                _ => return false,
            }
        }
        at += 1;
    }
    !path.split('/').any(|segment| {
        let segment = segment.to_ascii_lowercase().replace("%2e", ".");
        segment == "." || segment == ".."
    })
}

/// `(scheme, host[:port])` của link tuyệt đối `http(s)`, không user-info; `None` nếu không đúng dạng.
fn origin_of(raw: &str) -> Option<(String, String)> {
    let url = url::Url::parse(raw.trim()).ok()?;
    let scheme = url.scheme();
    if !(scheme == "https" || scheme == "http")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let authority = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    Some((scheme.to_owned(), authority))
}

/// Mục của `AUTOXIDE_NOTIFICATIONS_LINK_HOSTS`: `host` hay `host:port`, chữ thường, không scheme, đường dẫn.
pub(crate) fn parse_host(raw: &str) -> Result<String, String> {
    let host = raw.trim().to_ascii_lowercase();
    let valid = !host.is_empty()
        && host.is_ascii()
        && !host.contains(['/', '\\', '@', '?', '#', ' ', '*'])
        && origin_of(&format!("https://{host}")).is_some_and(|(_, authority)| authority == host);
    if valid {
        Ok(host)
    } else {
        Err(format!("`{raw}` is not a host name (use `host` or `host:port`, no scheme or path)"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links() -> Links {
        Links::new(
            Some("https://app.example.com".to_owned()),
            SiteLinks::default(),
            &["partner.example".to_owned()],
        )
    }

    #[test]
    fn nhan_link_dung() {
        let links = links();
        for ok in [
            "/orders/1",
            "/",
            "/a?b=c&next=%2Forders#d",
            "/orders/%41?q=%E1%BA%A1",
            "/a.b/c..d/.hidden",
            "https://app.example.com/x",
            "HTTPS://APP.EXAMPLE.COM/x",
            "https://partner.example/pay",
        ] {
            assert!(links.valid(ok), "{ok}");
        }
    }

    #[test]
    fn tu_choi_link_nguy_hiem() {
        let links = links();
        for bad in [
            "/\\evil.com",
            "//evil.com",
            "/%5Cevil.com",
            "/%5cevil.com",
            "/%2Fevil.com",
            "/%09/evil.com",
            "/a%2f..%2f%2fevil.com",
            "/%2e%2e%2f%2fevil.com",
            "/x/..%5c%5cevil.com",
            "/x/.%09.//evil.com",
            "/%zz",
            "/caf\u{e9}",
            "https://app.example.com/..//evil.com",
            "https://app.example.com//evil.com",
            "https://partner.example//evil.com",
            "/%255c%255cevil.com",
            "/%252f%252fevil.com",
            "/%252e//x",
            "/%E2%80%AE",
            "/orders/%E1%BA%A1",
            "/%ef%bb%bf/evil.com",
            "https://app.example.com/a%2f..%2f%2fevil.com",
            "/.//evil.com",
            "/x/..//evil.com",
            "/%2e//evil.com",
            "/x/%2E%2e//evil.com",
            "/\u{202e}abc",
            "/\u{200b}/evil.com",
            "/a\\b",
            "/a\nb",
            "/a\tb",
            "",
            "orders/1",
            "javascript:alert(1)",
            "JavaScript:alert(1)",
            "data:text/html,x",
            "ftp://app.example.com/x",
            "https://evil.com/x",
            "http://app.example.com/x",
            "http://partner.example/x",
            "https://app.example.com.evil.com/x",
            "https://app.example.com@evil.com/x",
            "https://evil.com\\@app.example.com/x",
            "https:\\\\evil.com",
            "https://user:pw@app.example.com/x",
            "https://app.example.com:8443/x",
            "https://app.example.com /x",
            "/ https://evil.com",
            "/\u{2028}https://evil.com",
            "https:app.example.com/x",
            "https:/app.example.com/x",
            "https://ａｐｐ.example.com/x",
            "https://%61pp.example.com/x",
            "https://@app.example.com/x",
            "https://app.example.com:0443/x",
        ] {
            assert!(!links.valid(bad), "{bad:?}");
        }
        assert!(!links.valid(&format!("/{}", "a".repeat(2000))));
    }

    #[test]
    fn site_http_chi_nhan_dung_dia_chi_site() {
        let links = Links::new(Some("http://localhost:3400".to_owned()), SiteLinks::default(), &[]);
        assert!(links.valid("http://localhost:3400/x"));
        assert!(!links.valid("http://localhost:3401/x"));
        assert!(!links.valid("https://localhost:3400/x"));
    }

    #[test]
    fn khong_co_site_thi_chi_nhan_duong_dan_va_host_khai() {
        let links = Links::new(None, SiteLinks::default(), &["partner.example".to_owned()]);
        assert!(links.valid("/x") && links.valid("https://partner.example/x"));
        assert!(!links.valid("https://app.example.com/x"));
    }

    #[test]
    fn doc_host_khai_trong_cau_hinh() {
        assert_eq!(parse_host(" Shop.Example ").unwrap(), "shop.example");
        assert_eq!(parse_host("shop.example:8443").unwrap(), "shop.example:8443");
        for bad in ["", "https://shop.example", "shop.example/x", "*.example", "a@b.example", "a b"]
        {
            assert!(parse_host(bad).is_err(), "{bad:?}");
        }
    }
}
