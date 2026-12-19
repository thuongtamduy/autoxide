// Tests của cấu hình HTTP.

use std::net::IpAddr;

use super::*;
use crate::config::ConfigSource;

fn read(pairs: &[(&str, &str)]) -> Result<HttpConfig, String> {
    let source = ConfigSource::from_pairs(pairs.iter().copied());
    let mut reader = ConfigReader::new(&source);
    let config = HttpConfig::read(&mut reader);
    reader.finish(config).map(|(config, _)| config).map_err(|errors| errors.to_string())
}

#[test]
fn mac_dinh_chi_nghe_tren_may_nay() {
    let config = read(&[]).unwrap();
    assert_eq!(config.address.to_string(), "127.0.0.1:8080");
    assert_eq!(config.request_timeout, Duration::from_secs(30));
    assert_eq!(config.body_limit, 1024 * 1024);
    assert_eq!(config.cors_origins, CorsOrigins::None);
    assert_eq!(config.shutdown_grace, Duration::from_secs(30));
    assert_eq!(config.max_connections, 4096);
    assert_eq!(config.max_connections_per_ip, 256);
    assert_eq!(config.first_byte_timeout, Duration::from_secs(10));
    assert_eq!(config.drain, Duration::ZERO);
    assert!(!config.api_docs);
    assert!(!config.metrics);
    assert_eq!(config.rate_limit, RateLimit { per_minute: 600, burst: 60 });
    assert_eq!(config.api_key_rate_limit, RateLimit { per_minute: 120, burst: 30 });
    // đếm trong bộ nhớ vẫn là mặc định (`memory_van_la_mac_dinh`).
    assert_eq!(config.rate_limit_store, RateLimitStore::Memory);
    let shared = read(&[("AUTOXIDE_HTTP_RATE_LIMIT_STORE", "database")]).unwrap();
    assert_eq!(shared.rate_limit_store, RateLimitStore::Database);
    let wrong = read(&[("AUTOXIDE_HTTP_RATE_LIMIT_STORE", "redis")]).unwrap_err();
    assert!(wrong.contains("must be `memory` or `database`"), "{wrong}");
    assert_eq!(config.client_ip_header, None);
    let header = read(&[("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For")]).unwrap();
    assert_eq!(header.client_ip_header.as_deref(), Some("x-forwarded-for"));
    let message = read(&[("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "not a header")]).unwrap_err();
    assert!(message.contains("must be an HTTP header name"), "{message}");
    assert!(read(&[("AUTOXIDE_HTTP_METRICS", "true")]).unwrap().metrics);
    assert_eq!(config.metrics_address, None);
    assert!(read(&[("AUTOXIDE_HTTP_API_DOCS", "true")]).unwrap().api_docs);
    let message = read(&[("AUTOXIDE_HTTP_API_DOCS", "yes")]).unwrap_err();
    assert!(message.contains("must be `true` or `false`"), "{message}");
}

#[test]
fn port_rieng_cho_so_do() {
    let config = read(&[
        ("AUTOXIDE_HTTP_METRICS", "true"),
        ("AUTOXIDE_HTTP_METRICS_ADDRESS", "0.0.0.0:9090"),
    ])
    .unwrap();
    assert_eq!(config.metrics_address.unwrap().to_string(), "0.0.0.0:9090");
    // Không bật số đo thì port riêng là cấu hình sai, không lặng lẽ bỏ qua.
    let message = read(&[("AUTOXIDE_HTTP_METRICS_ADDRESS", "127.0.0.1:9090")]).unwrap_err();
    assert!(message.contains("needs AUTOXIDE_HTTP_METRICS=true"), "{message}");
    let message = read(&[
        ("AUTOXIDE_HTTP_METRICS", "true"),
        ("AUTOXIDE_HTTP_METRICS_ADDRESS", "0.0.0.0:8080"),
    ])
    .unwrap_err();
    assert!(message.contains("must use another port"), "{message}");
    let message =
        read(&[("AUTOXIDE_HTTP_METRICS", "true"), ("AUTOXIDE_HTTP_METRICS_ADDRESS", "9090")])
            .unwrap_err();
    assert!(message.contains("must be an IP address and a port"), "{message}");
}

#[test]
fn gia_tri_da_dat_duoc_nhan() {
    let config = read(&[
        ("AUTOXIDE_HTTP_ADDRESS", "0.0.0.0:9000"),
        ("AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS", "5"),
        ("AUTOXIDE_HTTP_BODY_LIMIT_BYTES", "2048"),
        ("AUTOXIDE_HTTP_CORS_ORIGINS", "https://app.example.com, http://localhost:5173"),
        ("AUTOXIDE_HTTP_SHUTDOWN_SECONDS", "0"),
        ("AUTOXIDE_HTTP_DRAIN_SECONDS", "15"),
    ])
    .unwrap();
    assert_eq!(config.address.to_string(), "0.0.0.0:9000");
    assert_eq!(config.request_timeout, Duration::from_secs(5));
    assert_eq!(config.body_limit, 2048);
    assert_eq!(
        config.cors_origins,
        CorsOrigins::List(vec![
            "https://app.example.com".to_owned(),
            "http://localhost:5173".to_owned()
        ])
    );
    assert_eq!(config.shutdown_grace, Duration::ZERO);
    assert_eq!(config.drain, Duration::from_secs(15));
    assert_eq!(
        read(&[("AUTOXIDE_HTTP_CORS_ORIGINS", "*")]).unwrap().cors_origins,
        CorsOrigins::Any
    );
}

#[test]
fn gia_tri_sai_duoc_bao_ro() {
    let message = read(&[
        ("AUTOXIDE_HTTP_ADDRESS", "localhost"),
        ("AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS", "0"),
        ("AUTOXIDE_HTTP_BODY_LIMIT_BYTES", "10"),
        ("AUTOXIDE_HTTP_CORS_ORIGINS", "https://ok.example.com,example.com/path"),
        ("AUTOXIDE_HTTP_SHUTDOWN_SECONDS", "never"),
        ("AUTOXIDE_HTTP_DRAIN_SECONDS", "601"),
    ])
    .unwrap_err();
    assert!(message.contains("invalid configuration (6 problems):"), "{message}");
    assert!(message.contains("AUTOXIDE_HTTP_DRAIN_SECONDS:"), "{message}");
    assert!(message.contains("AUTOXIDE_HTTP_ADDRESS: must be an IP address and a port"));
    assert!(message.contains("`example.com/path` does not"), "{message}");
}

#[test]
fn origin_co_duong_dan_hoac_thieu_scheme_bi_tu_choi() {
    for raw in [
        "example.com",
        "https://",
        "https://a.example.com/",
        "https://a.example.com/x",
        "*,https://a",
    ] {
        assert!(CorsOrigins::parse(raw).is_err(), "{raw}");
    }
}

#[test]
fn dai_proxy_tin_cay() {
    let config = read(&[
        ("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For"),
        ("AUTOXIDE_HTTP_TRUSTED_PROXIES", " 10.0.0.0/8, 192.0.2.7 ,2001:db8::/32,"),
    ])
    .unwrap();
    let [private, single, v6] = config.trusted_proxies.as_slice() else {
        panic!("{:?}", config.trusted_proxies)
    };
    let ip = |text: &str| text.parse::<IpAddr>().unwrap();
    assert!(private.contains(ip("10.255.1.2")));
    assert!(private.contains(ip("::ffff:10.0.0.1")));
    assert!(!private.contains(ip("11.0.0.1")));
    assert!(single.contains(ip("192.0.2.7")));
    assert!(!single.contains(ip("192.0.2.8")));
    assert!(v6.contains(ip("2001:db8:ffff::1")));
    assert!(!v6.contains(ip("2001:db9::1")));
    assert!(!v6.contains(ip("10.0.0.1")));
    assert!(IpRange::parse("0.0.0.0/0").unwrap().contains(ip("203.0.113.1")));
    assert!(IpRange::parse("::/0").unwrap().contains(ip("2001:db8::1")));
    // IPv4 viết dạng IPv6 kèm tiền tố IPv6.
    let mapped = IpRange::parse("::ffff:10.0.0.0/104").unwrap();
    assert!(mapped.contains(ip("10.1.2.3")) && !mapped.contains(ip("11.0.0.1")));
    assert_eq!(mapped.to_string(), "10.0.0.0/8");
    assert!(IpRange::parse("::ffff:0:0/96").unwrap().contains(ip("203.0.113.1")));
    assert_eq!(IpRange::parse("::ffff:10.0.0.1").unwrap().to_string(), "10.0.0.1/32");
    // Mặc định: không có dải, đếm proxy như cũ.
    assert!(read(&[]).unwrap().trusted_proxies.is_empty());

    for (raw, problem) in [
        ("10.0.0.0/33", "the prefix length must be 0 to 32"),
        ("2001:db8::/129", "the prefix length must be 0 to 128"),
        ("proxy.example.com", "is not an IP address"),
        (" , ", "must list at least one"),
    ] {
        let message = read(&[
            ("AUTOXIDE_HTTP_CLIENT_IP_HEADER", "X-Forwarded-For"),
            ("AUTOXIDE_HTTP_TRUSTED_PROXIES", raw),
        ])
        .unwrap_err();
        assert!(message.contains(problem), "{raw}: {message}");
    }
    // Dải proxy mà không có header: báo sai.
    let message = read(&[("AUTOXIDE_HTTP_TRUSTED_PROXIES", "10.0.0.0/8")]).unwrap_err();
    assert!(message.contains("needs AUTOXIDE_HTTP_CLIENT_IP_HEADER"), "{message}");
}
