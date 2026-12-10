//! Cấu hình của module `files`. Biến riêng mang tiền tố `AUTOXIDE_FILES_`; thông tin
//! đăng nhập S3 dùng tên chuẩn của AWS (`AWS_…`), như mọi công cụ S3 khác.

use std::path::PathBuf;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting, parse_in_range};

pub(crate) const DIR: Setting = Setting::new(
    "AUTOXIDE_FILES_DIR",
    "Directory where uploaded files are stored when AUTOXIDE_FILES_S3_BUCKET is unset; created \
     when missing. Back it up together with the database.",
)
.stable()
.with_default("data/files");

pub(crate) const S3_BUCKET: Setting = Setting::new(
    "AUTOXIDE_FILES_S3_BUCKET",
    "Store files in this S3 bucket (or a bucket of an S3-compatible service, with \
     AWS_ENDPOINT_URL) instead of AUTOXIDE_FILES_DIR. The bucket must exist.",
)
.stable()
.with_example("my-app-files");

pub(crate) const S3_PREFIX: Setting = Setting::new(
    "AUTOXIDE_FILES_S3_PREFIX",
    "Folder inside the bucket under which files are stored, so one bucket can serve several \
     deployments. Empty: the root of the bucket.",
)
.with_example("production");

pub(crate) const S3_COUNTRY: Setting = Setting::new(
    "AUTOXIDE_FILES_S3_COUNTRY",
    "Country (ISO 3166-1 alpha-2) of the company that runs the S3 bucket, or of its servers when they are in \
     another country, for the register of data processors and transfers abroad. Unset: `US` for Amazon S3 \
     (the provider is a US company), not known for an S3-compatible service set with AWS_ENDPOINT_URL.",
)
.with_example("VN");

pub(crate) const AWS_REGION: Setting = Setting::new(
    "AWS_REGION",
    "Region of the S3 bucket. S3-compatible services usually accept any value.",
)
.stable()
.with_default("us-east-1");

pub(crate) const AWS_ENDPOINT_URL: Setting = Setting::new(
    "AWS_ENDPOINT_URL",
    "Address of an S3-compatible service (Cloudflare R2, Backblaze B2, Garage, SeaweedFS…). \
     Unset: Amazon S3.",
)
.stable()
.with_example("https://<account>.r2.cloudflarestorage.com");

pub(crate) const AWS_ACCESS_KEY_ID: Setting = Setting::new(
    "AWS_ACCESS_KEY_ID",
    "Access key for the S3 bucket. Unset on AWS: the server's IAM role is used.",
)
.stable()
.with_example("AKIAIOSFODNN7EXAMPLE");

pub(crate) const AWS_SECRET_ACCESS_KEY: Setting =
    Setting::new("AWS_SECRET_ACCESS_KEY", "Secret of AWS_ACCESS_KEY_ID.")
        .stable()
        .secret()
        .with_example("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY");

pub(crate) const MAX_BYTES: Setting = Setting::new(
    "AUTOXIDE_FILES_MAX_BYTES",
    "Largest file that can be uploaded, in bytes (1 to 5368709120). Larger uploads are \
     answered with 413. Big files also need enough time: raise \
     AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS for slow clients.",
)
.with_default("26214400");

pub(crate) const ALLOWED_TYPES: Setting = Setting::new(
    "AUTOXIDE_FILES_ALLOWED_TYPES",
    "Media types that may be uploaded, comma-separated; `image/*` allows every image type. \
     Unset: every type. Other types are answered with 415.",
)
.with_example("image/*,application/pdf,text/plain");

pub(crate) const DIRECT_MAX_BYTES: Setting = Setting::new(
    "AUTOXIDE_FILES_DIRECT_MAX_BYTES",
    "Largest file that can be uploaded straight to S3 with `POST /api/v1/files/uploads`, in bytes \
     (1 to 5368709120, the most one S3 PUT takes). Only used when files are stored on S3.",
)
.with_default("5368709120");

pub(crate) const DIRECT_UPLOAD_SECONDS: Setting = Setting::new(
    "AUTOXIDE_FILES_DIRECT_UPLOAD_SECONDS",
    "How long a link to upload straight to S3 stays valid, in seconds (60 to 3600). Uploads not \
     completed within an hour after that are removed.",
)
.with_default("900");

pub(crate) const SESSION_MAX_BYTES: Setting = Setting::new(
    "AUTOXIDE_FILES_SESSION_MAX_BYTES",
    "Largest file that can be uploaded in parts with an upload session \
     (`POST /api/v1/files/upload-sessions`), in bytes (1 to 68719476736). Works whether files are \
     stored on disk or on S3.",
)
.with_default("5368709120");

pub(crate) const SESSION_PART_MAX_BYTES: Setting = Setting::new(
    "AUTOXIDE_FILES_SESSION_PART_MAX_BYTES",
    "Largest part of an upload session, in bytes (1 to 268435456). Each part is one request to the \
     server, so it must also arrive within AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS.",
)
.with_default("67108864");

pub(crate) const SESSION_HOURS: Setting = Setting::new(
    "AUTOXIDE_FILES_SESSION_HOURS",
    "How long an upload session waits for its next part, in hours (1 to 168); every part received \
     starts the wait again. Sessions not completed in time are removed with their parts by an \
     hourly job.",
)
.with_default("24");

pub(crate) const SCAN_CLAMD_ADDRESS: Setting = Setting::new(
    "AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS",
    "Scan every uploaded file for viruses with ClamAV: the `host:port` where clamd listens on TCP \
     (`TCPSocket` in clamd.conf). A file cannot be downloaded until it is found clean; infected files are \
     quarantined. Unset: files are not scanned (`scan_status` is `unscanned`) and can be downloaded as soon as \
     they are uploaded. Set clamd's StreamMaxLength at least as large as the biggest file you accept.",
)
.with_example("127.0.0.1:3310");

pub(crate) const SCAN_TIMEOUT_SECONDS: Setting = Setting::new(
    "AUTOXIDE_FILES_SCAN_TIMEOUT_SECONDS",
    "How long one virus scan of a file may take, in seconds (1 to 21600), sending the file included. A scan \
     that takes longer is retried later, up to 10 times, then the file is marked `scan_failed`.",
)
.with_default("300");

/// Quét virus bằng clamd.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScanConfig {
    /// `host:port` của clamd.
    pub address: String,
    /// Thời gian tối đa của một lần quét.
    pub timeout: std::time::Duration,
}

/// Nơi lưu file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Backend {
    /// Thư mục trên ổ đĩa của máy chủ.
    Local {
        dir: PathBuf,
    },
    S3(S3Config),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct S3Config {
    pub bucket: String,
    pub prefix: Option<String>,
    pub region: String,
    pub endpoint: Option<String>,
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    /// Nước nhận dữ liệu (sổ bên xử lý): `AUTOXIDE_FILES_S3_COUNTRY`, hay `US` cho Amazon S3; `None`: chưa biết.
    pub country: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct FilesConfig {
    pub backend: Backend,
    pub limits: Limits,
    pub direct: Direct,
    pub sessions: Sessions,
    /// `None`: không quét virus.
    pub scan: Option<ScanConfig>,
}

/// Upload chia phần nối lại được (`sessions.rs`): chạy trên mọi nơi lưu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sessions {
    /// Cỡ lớn nhất của cả file.
    pub max_bytes: u64,
    /// Cỡ lớn nhất của một phần (một request).
    pub part_max_bytes: u64,
    /// Phiên chờ phần kế tiếp chừng này; mỗi phần nhận được tính lại từ đầu.
    pub ttl: autoxide_kernel::time::Duration,
}

/// Cỡ lớn nhất của cả file qua upload session: S3 ghi từng khúc 8 MiB, tối đa 10 000 khúc (~78 GiB); 64 GiB chừa
/// khoảng cách an toàn.
pub(crate) const SESSION_MAX_LIMIT: u64 = 64 * 1024 * 1024 * 1024;
/// Cỡ lớn nhất của một phần: một request giữ phần đó trên đường truyền, không giữ trong bộ nhớ.
pub(crate) const PART_MAX_LIMIT: u64 = 256 * 1024 * 1024;

impl Default for Sessions {
    fn default() -> Self {
        Sessions {
            max_bytes: 5 * 1024 * 1024 * 1024,
            part_max_bytes: 64 * 1024 * 1024,
            ttl: autoxide_kernel::time::Duration::from_hours(24),
        }
    }
}

/// Tải thẳng lên S3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Direct {
    pub max_bytes: u64,
    pub ttl: std::time::Duration,
}

impl Default for Direct {
    fn default() -> Self {
        Direct { max_bytes: 5 * 1024 * 1024 * 1024, ttl: std::time::Duration::from_secs(900) }
    }
}

/// Giới hạn của file tải lên.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Limits {
    pub max_bytes: u64,
    /// `None`: mọi loại. Mỗi mục là `loại/kiểu` hoặc `loại/*`, chữ thường.
    pub allowed_types: Option<Vec<String>>,
}

impl Limits {
    /// `content_type` (đã chuẩn hoá) có được phép không.
    pub(crate) fn allows(&self, content_type: &str) -> bool {
        let Some(allowed) = &self.allowed_types else {
            return true;
        };
        allowed.iter().any(|pattern| match pattern.strip_suffix("/*") {
            Some(kind) => content_type.split('/').next() == Some(kind),
            None => pattern == content_type,
        })
    }
}

/// Loại nội dung dạng `loại/kiểu` (RFC 6838: chữ, số và `!#$&-^_.+`), chữ thường, bỏ
/// tham số (`; charset=…`). `None` nếu sai dạng.
pub(crate) fn normalize_type(raw: &str) -> Option<String> {
    let essence = raw.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let (kind, subtype) = essence.split_once('/')?;
    let token = |part: &str| {
        (1..=127).contains(&part.len())
            && part.chars().all(|c| c.is_ascii_alphanumeric() || "!#$&-^_.+".contains(c))
    };
    (token(kind) && token(subtype)).then_some(essence)
}

impl FilesConfig {
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Self, Invalid> {
        let dir = reader.get_with(&DIR, |raw| Ok(PathBuf::from(raw)));
        let bucket = reader.optional_with(&S3_BUCKET, |raw| Ok(raw.trim().to_owned()));
        let prefix = reader.optional_with(&S3_PREFIX, |raw| {
            let prefix = raw.trim().trim_matches('/');
            if prefix.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c)) {
                Ok(prefix.to_owned())
            } else {
                Err("may contain only letters, digits, `-`, `_`, `.` and `/`".to_owned())
            }
        });
        let region = reader.get_with(&AWS_REGION, |raw| Ok(raw.trim().to_owned()));
        let endpoint = reader.optional_with(&AWS_ENDPOINT_URL, |raw| {
            let url = raw.trim().trim_end_matches('/');
            if url.starts_with("https://") || url.starts_with("http://") {
                Ok(url.to_owned())
            } else {
                Err("must be an `https://` (or `http://`) URL".to_owned())
            }
        });
        let access_key_id = reader.optional_with(&AWS_ACCESS_KEY_ID, |raw| Ok(raw.to_owned()));
        let secret_access_key =
            reader.optional_with(&AWS_SECRET_ACCESS_KEY, |raw| Ok(raw.to_owned()));
        let max_bytes =
            reader.get_with(&MAX_BYTES, |raw| parse_in_range(raw, 1u64, 5 * 1024 * 1024 * 1024));
        let allowed_types = reader.optional_with(&ALLOWED_TYPES, |raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(|item| {
                    let wildcard = item.strip_suffix("/*").map(|kind| format!("{kind}/x"));
                    let checked = normalize_type(wildcard.as_deref().unwrap_or(item));
                    match (checked, wildcard.is_some()) {
                        (Some(_), true) => Ok(item.to_ascii_lowercase()),
                        (Some(normalized), false) => Ok(normalized),
                        (None, _) => Err(format!(
                            "`{item}` is not a media type like `application/pdf` or `image/*`"
                        )),
                    }
                })
                .collect::<Result<Vec<_>, _>>()
        });
        let country = reader.optional_with(&S3_COUNTRY, |raw| {
            autoxide_kernel::unstable::tenancy::parse_country(raw, "country").map_err(|_| {
                "must be a two-letter country code (ISO 3166-1 alpha-2), like `VN`".to_owned()
            })
        });
        let direct_max = reader.get_with(&DIRECT_MAX_BYTES, |raw| {
            parse_in_range(raw, 1u64, autoxide_kernel::unstable::upload::MAX_SINGLE_PUT_BYTES)
        });
        let direct_seconds =
            reader.get_with(&DIRECT_UPLOAD_SECONDS, |raw| parse_in_range(raw, 60u64, 3600));
        let session_max =
            reader.get_with(&SESSION_MAX_BYTES, |raw| parse_in_range(raw, 1u64, SESSION_MAX_LIMIT));
        let part_max = reader
            .get_with(&SESSION_PART_MAX_BYTES, |raw| parse_in_range(raw, 1u64, PART_MAX_LIMIT));
        let session_hours = reader.get_with(&SESSION_HOURS, |raw| parse_in_range(raw, 1i64, 168));
        let scan_address = reader.optional_with(&SCAN_CLAMD_ADDRESS, |raw| {
            let address = raw.trim();
            // `host:port`, cổng là số: lỗi gõ (thiếu cổng, dán cả `tcp://`) lộ ra lúc khởi động.
            match address.rsplit_once(':') {
                Some((host, port))
                    if !host.is_empty() && !host.contains('/') && port.parse::<u16>().is_ok() =>
                {
                    Ok(address.to_owned())
                }
                _ => Err("must be `host:port`, like `127.0.0.1:3310`".to_owned()),
            }
        });
        let scan_seconds =
            reader.get_with(&SCAN_TIMEOUT_SECONDS, |raw| parse_in_range(raw, 1u64, 6 * 3600));
        let sessions = Sessions {
            max_bytes: session_max?,
            part_max_bytes: part_max?,
            ttl: autoxide_kernel::time::Duration::from_hours(session_hours?),
        };
        let (dir, bucket, prefix, region, endpoint) = (dir?, bucket?, prefix?, region?, endpoint?);
        let direct =
            Direct { max_bytes: direct_max?, ttl: std::time::Duration::from_secs(direct_seconds?) };
        let limits = Limits { max_bytes: max_bytes?, allowed_types: allowed_types? };
        let (access_key_id, secret_access_key, country) =
            (access_key_id?, secret_access_key?, country?);
        let backend = match bucket {
            None => Backend::Local { dir },
            Some(bucket) => Backend::S3(S3Config {
                // Amazon S3 (không đặt địa chỉ riêng): công ty ở Mỹ — cách hiểu chặt của NĐ 356/2025 Điều 17 khoản 1
                // điểm a ("dịch vụ điện toán đám mây của nhà cung cấp dịch vụ ở nước ngoài").
                country: country.or_else(|| endpoint.is_none().then(|| "US".to_owned())),
                bucket,
                prefix: prefix.filter(|prefix| !prefix.is_empty()),
                region,
                endpoint,
                access_key_id,
                secret_access_key,
            }),
        };
        let scan_timeout = std::time::Duration::from_secs(scan_seconds?);
        let scan = scan_address?.map(|address| ScanConfig { address, timeout: scan_timeout });
        Ok(FilesConfig { backend, limits, direct, sessions, scan })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::unstable::config::ConfigSource;

    fn read(pairs: &[(&str, &str)]) -> Result<FilesConfig, String> {
        let source = ConfigSource::from_pairs(pairs.iter().copied());
        let mut reader = ConfigReader::new(&source);
        let config = FilesConfig::read(&mut reader);
        reader.finish(config).map(|(config, _)| config).map_err(|errors| errors.to_string())
    }

    #[test]
    fn mac_dinh_luu_tren_o_dia() {
        let config = read(&[]).unwrap();

        assert_eq!(config.backend, Backend::Local { dir: PathBuf::from("data/files") });
        assert_eq!(config.limits, Limits { max_bytes: 26_214_400, allowed_types: None });
        assert!(config.limits.allows("application/x-anything"));
        assert_eq!(config.sessions, Sessions::default());
        assert_eq!(config.scan, None);
        assert!(read(&[("AUTOXIDE_FILES_SESSION_HOURS", "0")]).is_err());
        assert!(read(&[("AUTOXIDE_FILES_SESSION_PART_MAX_BYTES", "268435457")]).is_err());
        let custom = read(&[
            ("AUTOXIDE_FILES_SESSION_MAX_BYTES", "100"),
            ("AUTOXIDE_FILES_SESSION_PART_MAX_BYTES", "10"),
            ("AUTOXIDE_FILES_SESSION_HOURS", "2"),
        ])
        .unwrap();
        assert_eq!(
            custom.sessions,
            Sessions {
                max_bytes: 100,
                part_max_bytes: 10,
                ttl: autoxide_kernel::time::Duration::from_hours(2)
            }
        );
    }

    #[test]
    fn cau_hinh_quet_virus() {
        let config = read(&[
            ("AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS", " clamav:3310 "),
            ("AUTOXIDE_FILES_SCAN_TIMEOUT_SECONDS", "30"),
        ])
        .unwrap();
        assert_eq!(
            config.scan,
            Some(ScanConfig {
                address: "clamav:3310".to_owned(),
                timeout: std::time::Duration::from_secs(30)
            })
        );
        for bad in ["clamav", "tcp://clamav:3310", ":3310", "clamav:x"] {
            assert!(read(&[("AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS", bad)]).is_err(), "{bad}");
        }
        assert!(read(&[("AUTOXIDE_FILES_SCAN_TIMEOUT_SECONDS", "0")]).is_err());
    }

    #[test]
    fn nuoc_cua_noi_luu_s3() {
        let country = |pairs: &[(&str, &str)]| match read(pairs).unwrap().backend {
            Backend::S3(s3) => s3.country,
            Backend::Local { .. } => panic!("expected S3"),
        };
        let bucket = ("AUTOXIDE_FILES_S3_BUCKET", "b");
        assert_eq!(country(&[bucket]).as_deref(), Some("US"));
        let r2 = ("AWS_ENDPOINT_URL", "https://x.r2.cloudflarestorage.com");
        assert_eq!(country(&[bucket, r2]), None);
        assert_eq!(
            country(&[bucket, r2, ("AUTOXIDE_FILES_S3_COUNTRY", "vn")]).as_deref(),
            Some("VN")
        );
        assert!(read(&[bucket, ("AUTOXIDE_FILES_S3_COUNTRY", "Viet")]).is_err());
    }

    #[test]
    fn gioi_han_loai_file() {
        let config =
            read(&[("AUTOXIDE_FILES_ALLOWED_TYPES", "Image/*, application/PDF ,")]).unwrap();

        let limits = config.limits;
        assert_eq!(limits.allowed_types, Some(vec!["image/*".into(), "application/pdf".into()]));
        assert!(limits.allows("image/png"));
        assert!(limits.allows("application/pdf"));
        assert!(!limits.allows("application/zip"));
        assert!(!limits.allows("imagex/png"));
        assert!(read(&[("AUTOXIDE_FILES_ALLOWED_TYPES", "pdf")]).is_err());
        assert!(read(&[("AUTOXIDE_FILES_MAX_BYTES", "0")]).is_err());
    }

    #[test]
    fn chuan_hoa_loai_noi_dung() {
        assert_eq!(normalize_type("Text/Plain; charset=UTF-8").as_deref(), Some("text/plain"));
        assert_eq!(
            normalize_type("application/vnd.api+json").as_deref(),
            Some("application/vnd.api+json")
        );
        assert_eq!(normalize_type("text"), None);
        assert_eq!(normalize_type("text/"), None);
        assert_eq!(normalize_type("te xt/plain"), None);
    }

    #[test]
    fn co_bucket_thi_dung_s3() {
        let config = read(&[
            ("AUTOXIDE_FILES_S3_BUCKET", "files"),
            ("AUTOXIDE_FILES_S3_PREFIX", "/prod/"),
            ("AWS_ENDPOINT_URL", "http://127.0.0.1:9000/"),
            ("AWS_ACCESS_KEY_ID", "key"),
            ("AWS_SECRET_ACCESS_KEY", "secret"),
        ])
        .unwrap();

        let Backend::S3(s3) = config.backend else { panic!("expected S3") };
        assert_eq!(s3.bucket, "files");
        assert_eq!(s3.prefix.as_deref(), Some("prod"));
        assert_eq!(s3.region, "us-east-1");
        assert_eq!(s3.endpoint.as_deref(), Some("http://127.0.0.1:9000"));
    }

    #[test]
    fn gia_tri_sai_bi_tu_choi() {
        let error =
            read(&[("AWS_ENDPOINT_URL", "minio:9000"), ("AUTOXIDE_FILES_S3_PREFIX", "a b")])
                .unwrap_err();

        assert!(error.contains("AWS_ENDPOINT_URL"), "{error}");
        assert!(error.contains("AUTOXIDE_FILES_S3_PREFIX"), "{error}");
    }
}
