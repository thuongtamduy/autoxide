//! Cấu hình của module `webhooks` (tiền tố `AUTOXIDE_WEBHOOKS_`).

use std::time::Duration;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting, parse_in_range};

pub(crate) const ALLOW_HTTP: Setting = Setting::new(
    "AUTOXIDE_WEBHOOKS_ALLOW_HTTP",
    "Allow webhook addresses that start with `http://` (unencrypted). Only for development on \
     one machine; in production every address must use `https://`. Turned off later, endpoints saved with \
     `http://` are not sent to: the server turns them off (`insecure_url`).",
)
.with_default("false");

pub(crate) const ALLOW_PRIVATE_NETWORKS: Setting = Setting::new(
    "AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS",
    "Allow webhook addresses in private or local networks (`localhost`, `10.x`, `192.168.x`, \
     `169.254.x`, `fd00::/8`…). Off by default, so whoever creates a webhook cannot make the \
     server call services that are reachable only from inside your network. Turn on only \
     when the receivers run in your own network. While on, receivers' answers are not kept \
     in the delivery history.",
)
.with_default("false");

pub(crate) const TIMEOUT_SECONDS: Setting = Setting::new(
    "AUTOXIDE_WEBHOOKS_TIMEOUT_SECONDS",
    "How long to wait for a webhook receiver to answer, in seconds (1 to 60). A slower answer \
     counts as a failure and is retried.",
)
.with_default("10");

pub(crate) const KEEP_ATTEMPTS_DAYS: Setting = Setting::new(
    "AUTOXIDE_WEBHOOKS_KEEP_ATTEMPTS_DAYS",
    "How many days the history of each attempt to send a webhook (time, HTTP status, duration, short error) is \
     kept, 1 to 30. Deliveries themselves are kept 30 days, and their attempts go with them.",
)
.with_default("30");

pub(crate) const KEEP_BODIES_DAYS: Setting = Setting::new(
    "AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS",
    "How many days the body of a webhook delivery (the event payload, which may hold personal data) and the start \
     of the receiver's answer are kept once the delivery no longer needs them, 1 to 30: after it succeeded, failed \
     for good or was skipped while its endpoint was turned off. The delivery itself (status, HTTP status, times) is \
     kept 30 days. A delivery whose body was removed can no longer be sent again, and skipped deliveries can be \
     replayed only within this many days.",
)
.with_default("7");

/// Mặc định của [`KEEP_BODIES_DAYS`].
pub(crate) const DEFAULT_KEEP_BODIES_DAYS: i64 = 7;

pub(crate) const ENDPOINT_CONCURRENCY: Setting = Setting::new(
    "AUTOXIDE_WEBHOOKS_ENDPOINT_CONCURRENCY",
    "How many deliveries to one webhook endpoint may be in flight at once, over all worker processes (1 to 64). \
     Keep it below `AUTOXIDE_JOBS_CONCURRENCY`, so a slow receiver never holds every worker slot of the module; \
     deliveries over the limit wait in the queue without using an attempt.",
)
.with_default("2");

pub(crate) const MAX_ENDPOINTS: Setting = Setting::new(
    "AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS",
    "The most webhook endpoints one tenant keeps at once, at every unit, turned off or not (1 to 10000). Applies to \
     every tenant, with or without a plan; a plan's `webhooks.endpoints` limit can only be lower. Each event is checked \
     against every endpoint of its tenant, so this bounds the work one event costs.",
)
.with_default("1000");

/// Mặc định của [`MAX_ENDPOINTS`].
pub(crate) const DEFAULT_MAX_ENDPOINTS: i64 = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WebhooksConfig {
    pub allow_http: bool,
    pub allow_private_networks: bool,
    pub timeout: Duration,
    /// Số ngày giữ lịch sử từng lần thử.
    pub keep_attempts_days: i64,
    /// Số ngày giữ thân lần gửi sau khi nó không còn cần (`cleanup`).
    pub keep_bodies_days: i64,
    /// Số lần gửi tối đa cùng lúc tới một endpoint (`load`).
    pub endpoint_concurrency: i32,
    /// Số endpoint tối đa của một khách, mọi gói.
    pub max_endpoints: i64,
}

impl Default for WebhooksConfig {
    fn default() -> Self {
        WebhooksConfig {
            allow_http: false,
            allow_private_networks: false,
            timeout: Duration::from_secs(10),
            keep_attempts_days: crate::delivery::KEEP_DELIVERIES_DAYS,
            keep_bodies_days: DEFAULT_KEEP_BODIES_DAYS,
            endpoint_concurrency: 2,
            max_endpoints: DEFAULT_MAX_ENDPOINTS,
        }
    }
}

impl WebhooksConfig {
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Self, Invalid> {
        let allow_http = reader.get::<bool>(&ALLOW_HTTP);
        let allow_private_networks = reader.get::<bool>(&ALLOW_PRIVATE_NETWORKS);
        let timeout = reader.get_with(&TIMEOUT_SECONDS, |raw| parse_in_range(raw, 1u64, 60));
        let keep = reader.get_with(&KEEP_ATTEMPTS_DAYS, |raw| {
            parse_in_range(raw, 1i64, crate::delivery::KEEP_DELIVERIES_DAYS)
        });
        let keep_bodies = reader.get_with(&KEEP_BODIES_DAYS, |raw| {
            parse_in_range(raw, 1i64, crate::delivery::KEEP_DELIVERIES_DAYS)
        });
        let endpoint_concurrency =
            reader.get_with(&ENDPOINT_CONCURRENCY, |raw| parse_in_range(raw, 1i32, 64));
        // Trần 10000: danh sách ID endpoint của một khách còn nằm gọn trong một câu `IN (…)` (SQLite tối đa 32766
        // tham số, Postgres 65535).
        let max_endpoints =
            reader.get_with(&MAX_ENDPOINTS, |raw| parse_in_range(raw, 1i64, 10_000));
        Ok(WebhooksConfig {
            max_endpoints: max_endpoints?,
            endpoint_concurrency: endpoint_concurrency?,
            allow_http: allow_http?,
            allow_private_networks: allow_private_networks?,
            timeout: Duration::from_secs(timeout?),
            keep_attempts_days: keep?,
            keep_bodies_days: keep_bodies?,
        })
    }
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::unstable::config::ConfigSource;

    use super::*;

    fn read(pairs: &[(&str, &str)]) -> Result<WebhooksConfig, String> {
        let source = ConfigSource::from_pairs(pairs.iter().copied());
        let mut reader = ConfigReader::new(&source);
        let config = WebhooksConfig::read(&mut reader);
        reader.finish(config).map(|(config, _)| config).map_err(|errors| errors.to_string())
    }

    #[test]
    fn mac_dinh_chi_https_va_cho_10_giay() {
        let config = read(&[]).unwrap();
        assert!(!config.allow_http);
        assert!(!config.allow_private_networks);
        assert_eq!(config.timeout, Duration::from_secs(10));
        assert_eq!(config, WebhooksConfig::default());
        assert_eq!(
            read(&[("AUTOXIDE_WEBHOOKS_KEEP_ATTEMPTS_DAYS", "7")]).unwrap().keep_attempts_days,
            7
        );
        assert!(read(&[("AUTOXIDE_WEBHOOKS_KEEP_ATTEMPTS_DAYS", "31")]).is_err());
        assert_eq!(config.endpoint_concurrency, 2);
        assert_eq!(config.keep_bodies_days, 7);
        let short = read(&[("AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS", "1")]).unwrap();
        assert_eq!(short.keep_bodies_days, 1);
        assert!(read(&[("AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS", "0")]).is_err());
        assert!(read(&[("AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS", "31")]).is_err());
        assert_eq!(config.max_endpoints, 1000);
        assert_eq!(read(&[("AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS", "5")]).unwrap().max_endpoints, 5);
        assert!(read(&[("AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS", "0")]).is_err());
        assert!(read(&[("AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS", "10001")]).is_err());
        let one = read(&[("AUTOXIDE_WEBHOOKS_ENDPOINT_CONCURRENCY", "1")]).unwrap();
        assert_eq!(one.endpoint_concurrency, 1);
        assert!(read(&[("AUTOXIDE_WEBHOOKS_ENDPOINT_CONCURRENCY", "0")]).is_err());
        let error = read(&[("AUTOXIDE_WEBHOOKS_TIMEOUT_SECONDS", "0")]).unwrap_err();
        assert!(error.contains("AUTOXIDE_WEBHOOKS_TIMEOUT_SECONDS"), "{error}");
    }
}
