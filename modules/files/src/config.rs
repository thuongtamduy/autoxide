//! Cấu hình của module `files`. Biến riêng mang tiền tố `AUTOXIDE_FILES_`; thông tin
//! đăng nhập S3 dùng tên chuẩn của AWS (`AWS_…`), như mọi công cụ S3 khác.

use std::path::PathBuf;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting, parse_in_range};

mod s3_credentials;
pub(crate) use s3_credentials::Ambient;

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
    "Largest file that can be uploaded, in bytes (1 to 68719476736). Larger uploads are refused \
     when they start.",
)
.with_default("5368709120");

pub(crate) const ALLOWED_TYPES: Setting = Setting::new(
    "AUTOXIDE_FILES_ALLOWED_TYPES",
    "Media types that may be uploaded, comma-separated; `image/*` allows every image type. \
     Unset: every type. Checked against the declared type when an upload starts and against the \
     real type (read from the content) when it completes.",
)
.with_example("image/*,application/pdf,text/plain");

pub(crate) const UPLOAD_PART_BYTES: Setting = Setting::new(
    "AUTOXIDE_FILES_UPLOAD_PART_BYTES",
    "Files up to this size are sent with one PUT; larger files are sent in parts of this size \
     (larger when a file would have more than 10000 parts). In bytes, 1 to 5368709120, and at least \
     5242880 (the smallest part S3 takes) when files are stored on S3. On disk each part is one \
     request to this server: it may take up to AUTOXIDE_FILES_UPLOAD_LINK_SECONDS (12 hours at most) as long as it keeps \
     arriving, at 1024 bytes per second or faster.",
)
.with_default("8388608");

pub(crate) const UPLOAD_HOURS: Setting = Setting::new(
    "AUTOXIDE_FILES_UPLOAD_HOURS",
    "How long an upload may take from start to completion, in hours (1 to 168). Uploads not \
     completed in time are removed with what was sent, by an hourly job.",
)
.with_default("24");

pub(crate) const UPLOAD_LINK_SECONDS: Setting = Setting::new(
    "AUTOXIDE_FILES_UPLOAD_LINK_SECONDS",
    "How long each address to send an upload to stays valid, in seconds (60 to 604800), never past \
     the end of the upload itself; on disk also the longest one request sending a part may take (12 hours at most). Fresh addresses: \
     `GET /api/v1/files/uploads/{id}/parts`.",
)
.with_default("3600");

pub(crate) const DOWNLOAD_LINK_SECONDS: Setting = Setting::new(
    "AUTOXIDE_FILES_DOWNLOAD_LINK_SECONDS",
    "How long an address from `GET /api/v1/files/{id}/download-url` stays valid, in seconds (60 to 86400). \
     Whoever has the address can download the file until then, without signing in.",
)
.with_default("300");

pub(crate) const SHARE_LINK_MAX_DAYS: Setting = Setting::new(
    "AUTOXIDE_FILES_SHARE_LINK_MAX_DAYS",
    "Longest a public share link of a file may last, in days (1 to 365); asking for a later end is refused. \
     Permanent links (no end, permission `files.share_permanent`) are not bound by it.",
)
.with_default("30");

pub(crate) const THUMBNAIL_SIZES: Setting = Setting::new(
    "AUTOXIDE_FILES_THUMBNAIL_SIZES",
    "Sizes of the thumbnails made for each uploaded image (JPEG, PNG, WebP, still GIF), as the longest side in \
     pixels, comma-separated (16 to 4096, at most 8 sizes). An image smaller than a size gets no thumbnail of \
     that size. `off`: no thumbnails.",
)
.with_default("256,1024");

pub(crate) const THUMBNAIL_MAX_PIXELS: Setting = Setting::new(
    "AUTOXIDE_FILES_THUMBNAIL_MAX_PIXELS",
    "Largest image (width times height, 1 to 268435456) thumbnails are made for; larger images get none. \
     Bounds the memory one thumbnail job takes (about 4 bytes per pixel).",
)
.with_default("50000000");

pub(crate) const SCAN_CLAMD_ADDRESS: Setting = Setting::new(
    "AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS",
    "Scan every uploaded file for viruses with ClamAV: the `host:port` where clamd listens on TCP \
     (`TCPSocket` in clamd.conf). A file cannot be downloaded until it is found clean; infected files are \
     quarantined. Unset, and no enabled module provides a scanner (`autoxide_files::api::Scanner`): files are not \
     scanned (`scan_status` is `unscanned`) and can be downloaded as soon as they are uploaded. Do not set it when a \
     module provides a scanner. Set clamd's StreamMaxLength at least as large as the biggest file you accept.",
)
.with_example("127.0.0.1:3310");

pub(crate) const SCAN_TIMEOUT_SECONDS: Setting = Setting::new(
    "AUTOXIDE_FILES_SCAN_TIMEOUT_SECONDS",
    "How long one virus scan of a file may take, in seconds (1 to 21600), sending the file included. A scan \
     that takes longer is retried later, up to 10 times, then the file is marked `scan_failed`.",
)
.with_default("300");

/// Quét virus: bộ nối clamd dựng sẵn (nếu cấu hình) và hạn một lần quét (cho mọi máy quét, kể cả máy quét do module
/// khác cắm vào).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScanConfig {
    /// `host:port` của clamd; `None`: không dùng clamd dựng sẵn.
    pub clamd: Option<String>,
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
    S3(Box<S3Config>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct S3Config {
    pub bucket: String,
    pub prefix: Option<String>,
    pub region: String,
    pub endpoint: Option<String>,
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    /// `AWS_SESSION_TOKEN`: đi cùng khoá tĩnh tạm thời.
    pub session_token: Option<String>,
    /// Nguồn credential khi không có khoá tĩnh.
    pub ambient: Ambient,
    /// Nước nhận dữ liệu (sổ bên xử lý): `AUTOXIDE_FILES_S3_COUNTRY`, hay `US` cho Amazon S3; `None`: chưa biết.
    pub country: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct FilesConfig {
    pub backend: Backend,
    pub limits: Limits,
    pub uploads: Uploads,
    /// Quét virus: clamd dựng sẵn (nếu cấu hình) và hạn một lần quét.
    pub scan: ScanConfig,
    /// Link tải xuống ký sẵn và link chia sẻ công khai.
    pub links: LinkLimits,
    /// Ảnh thu nhỏ.
    pub thumbnails: Thumbnails,
}

/// Hạn của link tải xuống ký sẵn (`downloads.rs`) và trần hạn của link chia sẻ (`share.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LinkLimits {
    pub download_ttl: std::time::Duration,
    pub share_max: autoxide_kernel::time::Duration,
}

impl Default for LinkLimits {
    fn default() -> Self {
        LinkLimits {
            download_ttl: std::time::Duration::from_secs(300),
            share_max: autoxide_kernel::time::Duration::from_hours(30 * 24),
        }
    }
}

/// Ảnh thu nhỏ (`variants.rs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Thumbnails {
    /// Cạnh dài của từng cỡ, tăng dần, không trùng; rỗng: tắt.
    pub sizes: Vec<u32>,
    /// Ảnh lớn hơn chừng này pixel không có ảnh thu nhỏ.
    pub max_pixels: u64,
}

impl Default for Thumbnails {
    fn default() -> Self {
        Thumbnails { sizes: vec![256, 1024], max_pixels: 50_000_000 }
    }
}

/// Cạnh nhỏ / lớn nhất của một cỡ ảnh thu nhỏ, và số cỡ tối đa.
const THUMBNAIL_MIN: u32 = 16;
const THUMBNAIL_MAX: u32 = 4096;
const THUMBNAIL_SIZES_MAX: usize = 8;

/// Đọc danh sách cỡ ảnh thu nhỏ: `off` (hay rỗng) là tắt.
fn parse_sizes(raw: &str) -> Result<Vec<u32>, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("off") {
        return Ok(Vec::new());
    }
    let mut sizes = raw
        .split(',')
        .map(|item| {
            item.trim()
                .parse::<u32>()
                .ok()
                .filter(|size| (THUMBNAIL_MIN..=THUMBNAIL_MAX).contains(size))
                .ok_or_else(|| {
                    format!(
                        "`{}` is not a size from {THUMBNAIL_MIN} to {THUMBNAIL_MAX}; give sizes like `256,1024`, \
                         or `off`",
                        item.trim()
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    sizes.sort_unstable();
    sizes.dedup();
    if sizes.len() > THUMBNAIL_SIZES_MAX {
        return Err(format!("at most {THUMBNAIL_SIZES_MAX} sizes"));
    }
    Ok(sizes)
}

/// Lượt tải lên (`uploads.rs`): chạy giống nhau trên mọi nơi lưu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Uploads {
    /// Cỡ phần, cũng là ngưỡng: file tới cỡ này gửi bằng một PUT.
    pub part_bytes: u64,
    /// Lượt phải hoàn tất trong chừng này kể từ lúc bắt đầu.
    pub ttl: autoxide_kernel::time::Duration,
    /// Hạn của mỗi đích tải (không quá hạn của lượt).
    pub link_ttl: std::time::Duration,
}

/// Cỡ lớn nhất của một file: S3 nhận tối đa 10 000 phần; 64 GiB vẫn để phần nhỏ (~6,4 MiB) nên còn gửi lại được.
pub(crate) const MAX_FILE_LIMIT: u64 = 64 * 1024 * 1024 * 1024;
/// Cỡ lớn nhất của một phần, cũng là cỡ lớn nhất của một PUT lên S3 (5 GiB).
pub(crate) const PART_MAX_LIMIT: u64 = 5 * 1024 * 1024 * 1024;
/// Phần nhỏ nhất S3 nhận (trừ phần cuối).
pub(crate) const S3_MIN_PART: u64 = 5 * 1024 * 1024;

impl Default for Uploads {
    fn default() -> Self {
        Uploads {
            part_bytes: 8 * 1024 * 1024,
            ttl: autoxide_kernel::time::Duration::from_hours(24),
            link_ttl: std::time::Duration::from_secs(3600),
        }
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

/// Danh sách loại nội dung cách nhau bằng dấu phẩy (`image/*,application/pdf`), chữ thường; mục sai dạng thì lỗi
/// nêu mục đó. Chung cho cấu hình máy chủ và cài đặt của khách (`tenant_limits`).
pub(crate) fn parse_types(raw: &str) -> Result<Vec<String>, String> {
    raw.split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| {
            let wildcard = item.strip_suffix("/*").map(|kind| format!("{kind}/x"));
            let checked = normalize_type(wildcard.as_deref().unwrap_or(item));
            match (checked, wildcard.is_some()) {
                (Some(_), true) => Ok(item.to_ascii_lowercase()),
                (Some(normalized), false) => Ok(normalized),
                (None, _) => {
                    Err(format!("`{item}` is not a media type like `application/pdf` or `image/*`"))
                }
            }
        })
        .collect()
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
        let session_token =
            reader.optional_with(&s3_credentials::AWS_SESSION_TOKEN, |raw| Ok(raw.to_owned()));
        let ambient = s3_credentials::read(reader);
        let max_bytes =
            reader.get_with(&MAX_BYTES, |raw| parse_in_range(raw, 1u64, MAX_FILE_LIMIT));
        let allowed_types = reader.optional_with(&ALLOWED_TYPES, parse_types);
        let country = reader.optional_with(&S3_COUNTRY, |raw| {
            autoxide_kernel::unstable::tenancy::parse_country(raw, "country").map_err(|_| {
                "must be a two-letter country code (ISO 3166-1 alpha-2), like `VN`".to_owned()
            })
        });
        let part_bytes =
            reader.get_with(&UPLOAD_PART_BYTES, |raw| parse_in_range(raw, 1u64, PART_MAX_LIMIT));
        let upload_hours = reader.get_with(&UPLOAD_HOURS, |raw| parse_in_range(raw, 1i64, 168));
        let link_seconds =
            reader.get_with(&UPLOAD_LINK_SECONDS, |raw| parse_in_range(raw, 60u64, 7 * 24 * 3600));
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
        let download_seconds =
            reader.get_with(&DOWNLOAD_LINK_SECONDS, |raw| parse_in_range(raw, 60u64, 24 * 3600));
        let share_days =
            reader.get_with(&SHARE_LINK_MAX_DAYS, |raw| parse_in_range(raw, 1i64, 365));
        let thumbnail_sizes = reader.get_with(&THUMBNAIL_SIZES, parse_sizes);
        let max_pixels =
            reader.get_with(&THUMBNAIL_MAX_PIXELS, |raw| parse_in_range(raw, 1u64, 16384 * 16384));
        let (dir, bucket, prefix, region, endpoint) = (dir?, bucket?, prefix?, region?, endpoint?);
        let part_bytes = part_bytes?;
        // S3 nhận phần (trừ phần cuối) từ 5 MiB: nhỏ hơn thì tải nhiều phần hỏng lúc hoàn tất, nên báo ngay lúc khởi động.
        if bucket.is_some() && part_bytes < S3_MIN_PART {
            return reader.reject(
                &UPLOAD_PART_BYTES,
                format!("must be at least {S3_MIN_PART} when files are stored on S3"),
            );
        }
        let uploads = Uploads {
            part_bytes,
            ttl: autoxide_kernel::time::Duration::from_hours(upload_hours?),
            link_ttl: std::time::Duration::from_secs(link_seconds?),
        };
        let limits = Limits { max_bytes: max_bytes?, allowed_types: allowed_types? };
        let (access_key_id, secret_access_key, country) =
            (access_key_id?, secret_access_key?, country?);
        let (session_token, ambient) = (session_token?, ambient?);
        if session_token.is_some() && access_key_id.is_none() {
            return reader.reject(
                &s3_credentials::AWS_SESSION_TOKEN,
                "goes only with AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY",
            );
        }
        let backend = match bucket {
            None => Backend::Local { dir },
            Some(bucket) => Backend::S3(Box::new(S3Config {
                // Amazon S3 (không đặt địa chỉ riêng): công ty ở Mỹ — cách hiểu chặt của NĐ 356/2025 Điều 17 khoản 1
                // điểm a ("dịch vụ điện toán đám mây của nhà cung cấp dịch vụ ở nước ngoài").
                country: country.or_else(|| endpoint.is_none().then(|| "US".to_owned())),
                bucket,
                prefix: prefix.filter(|prefix| !prefix.is_empty()),
                region,
                endpoint,
                access_key_id,
                secret_access_key,
                session_token,
                ambient,
            })),
        };
        let scan_timeout = std::time::Duration::from_secs(scan_seconds?);
        let scan = ScanConfig { clamd: scan_address?, timeout: scan_timeout };
        let links = LinkLimits {
            download_ttl: std::time::Duration::from_secs(download_seconds?),
            share_max: autoxide_kernel::time::Duration::from_hours(share_days? * 24),
        };
        let thumbnails = Thumbnails { sizes: thumbnail_sizes?, max_pixels: max_pixels? };
        Ok(FilesConfig { backend, limits, uploads, scan, links, thumbnails })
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
        assert_eq!(config.limits, Limits { max_bytes: 5_368_709_120, allowed_types: None });
        assert!(config.limits.allows("application/x-anything"));
        assert_eq!(config.uploads, Uploads::default());
        assert_eq!(config.scan.clamd, None);
        assert_eq!(config.scan.timeout, std::time::Duration::from_secs(300));
        assert!(read(&[("AUTOXIDE_FILES_UPLOAD_HOURS", "0")]).is_err());
        assert!(read(&[("AUTOXIDE_FILES_UPLOAD_PART_BYTES", "5368709121")]).is_err());
        assert!(read(&[("AUTOXIDE_FILES_UPLOAD_LINK_SECONDS", "59")]).is_err());
        let custom = read(&[
            ("AUTOXIDE_FILES_UPLOAD_PART_BYTES", "10"),
            ("AUTOXIDE_FILES_UPLOAD_HOURS", "2"),
            ("AUTOXIDE_FILES_UPLOAD_LINK_SECONDS", "600"),
        ])
        .unwrap();
        assert_eq!(
            custom.uploads,
            Uploads {
                part_bytes: 10,
                ttl: autoxide_kernel::time::Duration::from_hours(2),
                link_ttl: std::time::Duration::from_secs(600),
            }
        );
        // S3 không nhận phần dưới 5 MiB.
        let small = read(&[
            ("AUTOXIDE_FILES_S3_BUCKET", "b"),
            ("AUTOXIDE_FILES_UPLOAD_PART_BYTES", "1048576"),
        ])
        .unwrap_err();
        assert!(small.contains("AUTOXIDE_FILES_UPLOAD_PART_BYTES"), "{small}");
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
            ScanConfig {
                clamd: Some("clamav:3310".to_owned()),
                timeout: std::time::Duration::from_secs(30)
            }
        );
        for bad in ["clamav", "tcp://clamav:3310", ":3310", "clamav:x"] {
            assert!(read(&[("AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS", bad)]).is_err(), "{bad}");
        }
        assert!(read(&[("AUTOXIDE_FILES_SCAN_TIMEOUT_SECONDS", "0")]).is_err());
    }

    #[test]
    fn session_token_chi_di_cung_khoa_tinh() {
        let bucket = ("AUTOXIDE_FILES_S3_BUCKET", "files");
        let token = ("AWS_SESSION_TOKEN", "session");
        let error = read(&[bucket, token]).unwrap_err();
        assert!(error.contains("AWS_SESSION_TOKEN"), "{error}");
        let keys = [bucket, token, ("AWS_ACCESS_KEY_ID", "ASIA"), ("AWS_SECRET_ACCESS_KEY", "s")];
        let Backend::S3(s3) = read(&keys).unwrap().backend else { panic!("expected S3") };
        assert_eq!(s3.session_token.as_deref(), Some("session"));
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
