//! Checking the API address of a provider (a setting such as `AUTOXIDE_MOMO_API_URL`): requests to it carry signed
//! payment, invoice or message data, so it must be `https://`. Plain `http://` is accepted only for a loopback host
//! (`localhost`, `127.0.0.0/8`, `::1`), where a local mock provider runs in tests and development.

/// Checks `raw` as a provider's API base address and returns its normalized form without a trailing `/`. `example`
/// is a valid address shown in the error (e.g. `https://payment.momo.vn`). Refused: any scheme but `https`
/// (`http` only on a loopback host), a user name or password, a query or a fragment.
pub fn api_base_url(raw: &str, example: &str) -> Result<String, String> {
    // Lỗi không bao giờ chép lại `raw`: địa chỉ có thể chứa mật khẩu (`https://user:pw@host`).
    let Ok(url) = url::Url::parse(raw.trim()) else {
        return Err(format!("must be an absolute address such as `{example}`"));
    };
    let secure = match url.scheme() {
        "https" => true,
        "http" => is_loopback(&url),
        _ => false,
    };
    if !secure || !url.has_host() {
        return Err(format!(
            "must be an `https://` address such as `{example}` (`http://` only for localhost, 127.0.0.1 or ::1, to \
             reach a local mock provider)"
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(format!(
            "must not contain a user name or password; put credentials in the provider account settings \
             (example: `{example}`)"
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(format!("must not have a `?query` or `#fragment` (example: `{example}`)"));
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

// `url::Host` tách sẵn tên miền / IPv4 / IPv6, nên `http://localhost.evil.com` hay `http://127.0.0.1.evil.com` không
// lọt (chúng là tên miền). IPv6 ánh xạ IPv4 (`::ffff:127.0.0.1`) và `0.0.0.0` không tính là loopback: từ chối cho chắc.
fn is_loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = "https://api.example.vn";

    #[test]
    fn https_duoc_nhan_va_chuan_hoa() {
        assert_eq!(
            api_base_url(" https://api.example.vn/v2/ ", EXAMPLE).unwrap(),
            "https://api.example.vn/v2"
        );
        assert_eq!(
            api_base_url("HTTPS://API.Example.VN", EXAMPLE).unwrap(),
            "https://api.example.vn"
        );
        assert_eq!(
            api_base_url("HTTP://LOCALHOST:8080/", EXAMPLE).unwrap(),
            "http://localhost:8080"
        );
    }

    #[test]
    fn http_chi_cho_loopback() {
        for ok in [
            "http://localhost:8080",
            "http://127.0.0.1:3000/api",
            "http://127.8.9.10",
            "http://[::1]:9000",
        ] {
            assert!(api_base_url(ok, EXAMPLE).is_ok(), "{ok}");
        }
        for refused in [
            "http://api.example.vn",
            "http://10.0.0.5",
            "http://0.0.0.0",
            "http://[::ffff:127.0.0.1]",
            "http://localhost.evil.com",
            "http://127.0.0.1.evil.com",
            "http://user@127.0.0.1@evil.com",
            "ftp://api.example.vn",
            "api.example.vn",
            "",
        ] {
            let error = api_base_url(refused, EXAMPLE).unwrap_err();
            assert!(error.contains(EXAMPLE), "{refused}: {error}");
        }
    }

    #[test]
    fn khong_nhan_thong_tin_dang_nhap_query_fragment() {
        for refused in [
            "https://user:secret-pw@api.example.vn",
            "https://user@api.example.vn",
            "https://:secret-pw@api.example.vn",
            "https://api.example.vn/v2?key=1",
            "https://api.example.vn/v2#x",
            "http://user:secret-pw@localhost:8080",
        ] {
            let error = api_base_url(refused, EXAMPLE).unwrap_err();
            assert!(
                !error.contains("secret-pw"),
                "{refused}: the error must not repeat the password: {error}"
            );
            assert!(error.contains(EXAMPLE), "{refused}: {error}");
        }
    }
}
