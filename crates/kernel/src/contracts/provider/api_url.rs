//! Checking the API address of a provider (a setting such as `AUTOXIDE_MOMO_API_URL`): requests to it carry signed
//! payment, invoice or message data, so it must be `https://`. Plain `http://` is accepted only for a loopback host
//! (`localhost`, `127.0.0.0/8`, `::1`), where a local mock provider runs in tests and development.

/// Checks `raw` as a provider's API base address and returns it without a trailing `/`. `example` is a valid
/// address shown in the error (e.g. `https://payment.momo.vn`).
pub fn api_base_url(raw: &str, example: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let Ok(url) = url::Url::parse(trimmed) else {
        return Err(format!("must be an absolute address such as `{example}`"));
    };
    let secure = match url.scheme() {
        "https" => true,
        "http" => is_loopback(&url),
        _ => false,
    };
    if !secure || !url.has_host() {
        return Err(format!(
            "must be an `https://` address such as `{example}` (`http://` only for localhost, to reach a local \
             mock provider)"
        ));
    }
    Ok(trimmed.to_owned())
}

// `url::Host` tách sẵn tên miền / IPv4 / IPv6, nên `http://localhost.evil.com` hay `http://127.0.0.1.evil.com` không
// lọt (chúng là tên miền, không phải `localhost` hay địa chỉ IP).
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
    fn https_duoc_nhan_bo_dau_gach_cuoi() {
        assert_eq!(
            api_base_url(" https://api.example.vn/v2/ ", EXAMPLE).unwrap(),
            "https://api.example.vn/v2"
        );
    }

    #[test]
    fn http_chi_cho_loopback() {
        for ok in [
            "http://localhost:8080",
            "http://127.0.0.1:3000/api",
            "http://[::1]:9000",
            "http://LOCALHOST",
        ] {
            assert!(api_base_url(ok, EXAMPLE).is_ok(), "{ok}");
        }
        for refused in [
            "http://api.example.vn",
            "http://10.0.0.5",
            "http://localhost.evil.com",
            "http://127.0.0.1.evil.com",
            "ftp://api.example.vn",
            "api.example.vn",
            "",
        ] {
            let error = api_base_url(refused, EXAMPLE).unwrap_err();
            assert!(error.contains(EXAMPLE), "{refused}: {error}");
        }
    }
}
