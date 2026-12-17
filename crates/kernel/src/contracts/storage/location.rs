//! Where a placement keeps its own files: [`StorageLocation`] (a directory or an S3 bucket) and its validation.

use serde::{Deserialize, Serialize};

use crate::error::Error;

/// The own file storage of one placement: a directory on the server or an S3 bucket (or an
/// S3-compatible service). Stored encrypted in `kernel_placements.storage_sealed` (purpose
/// [`PLACEMENT_STORAGE`](crate::tenancy::PLACEMENT_STORAGE)); no API returns the secret key back.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum StorageLocation {
    /// A directory on the server's disk (created when the first file is written).
    Local { dir: String },
    /// An S3 bucket.
    S3(S3Location),
}

/// The S3 bucket of a placement — the same parameters as `AUTOXIDE_FILES_S3_*` / `AWS_*` of the
/// `files` module.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct S3Location {
    pub bucket: String,
    /// Directory inside the bucket; `None`: the bucket root.
    pub prefix: Option<String>,
    pub region: String,
    /// Address of the S3-compatible service; `None`: Amazon S3.
    pub endpoint: Option<String>,
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    /// Country of the service (ISO 3166-1 alpha-2), for the register of data processors; `None`: Amazon S3 counts
    /// as `US` (a US company), another service as not known.
    #[serde(default)]
    pub country: Option<String>,
}

impl S3Location {
    /// A bucket in a region, at the root, on Amazon S3, with no stored keys.
    pub fn new(bucket: impl Into<String>, region: impl Into<String>) -> Self {
        Self {
            bucket: bucket.into(),
            prefix: None,
            region: region.into(),
            endpoint: None,
            access_key_id: None,
            secret_access_key: None,
            country: None,
        }
    }

    /// Sets [`country`](Self::country).
    #[must_use]
    pub fn country(mut self, country: Option<String>) -> Self {
        self.country = country;
        self
    }

    /// Sets [`prefix`](Self::prefix).
    #[must_use]
    pub fn prefix(mut self, prefix: Option<String>) -> Self {
        self.prefix = prefix;
        self
    }

    /// Sets [`endpoint`](Self::endpoint).
    #[must_use]
    pub fn endpoint(mut self, endpoint: Option<String>) -> Self {
        self.endpoint = endpoint;
        self
    }

    /// Sets [`access_key_id`](Self::access_key_id).
    #[must_use]
    pub fn access_key_id(mut self, access_key_id: Option<String>) -> Self {
        self.access_key_id = access_key_id;
        self
    }

    /// Sets [`secret_access_key`](Self::secret_access_key).
    #[must_use]
    pub fn secret_access_key(mut self, secret_access_key: Option<String>) -> Self {
        self.secret_access_key = secret_access_key;
        self
    }
}

// `Debug` tự viết: không bao giờ in khoá bí mật (log, thông báo lỗi).
impl std::fmt::Debug for S3Location {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Location")
            .field("bucket", &self.bucket)
            .field("prefix", &self.prefix)
            .field("region", &self.region)
            .field("endpoint", &self.endpoint)
            .field("access_key_id", &self.access_key_id.as_ref().map(|_| "***"))
            .field("secret_access_key", &self.secret_access_key.as_ref().map(|_| "***"))
            .field("country", &self.country)
            .finish()
    }
}

impl std::fmt::Debug for StorageLocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StorageLocation::Local { dir } => f.debug_struct("Local").field("dir", dir).finish(),
            StorageLocation::S3(s3) => s3.fmt(f),
        }
    }
}

impl StorageLocation {
    /// Normalizes (trims whitespace, `/` at both ends of the prefix, trailing `/` of the address) and then
    /// validates; all invalid fields are reported at once (error `validation`, field names like the flags of
    /// `autoxide placement storage`).
    pub fn checked(self) -> Result<Self, Error> {
        use crate::error::FieldError;
        let mut problems = Vec::new();
        let location = match self {
            StorageLocation::Local { dir } => {
                let dir = dir.trim().to_owned();
                if dir.is_empty() {
                    problems.push(FieldError::new("dir", "required", "must not be empty"));
                }
                StorageLocation::Local { dir }
            }
            StorageLocation::S3(s3) => {
                let text = |value: Option<String>| {
                    value.map(|value| value.trim().to_owned()).filter(|value| !value.is_empty())
                };
                let bucket = s3.bucket.trim().to_owned();
                let bucket_ok = (3..=63).contains(&bucket.len())
                    && bucket.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.'
                    });
                if !bucket_ok {
                    problems.push(FieldError::new(
                        "s3_bucket",
                        "invalid",
                        "must be 3 to 63 lower-case letters, digits, `-` and `.`",
                    ));
                }
                let prefix = text(s3.prefix).map(|prefix| prefix.trim_matches('/').to_owned());
                if prefix.as_deref().is_some_and(|prefix| {
                    !prefix.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
                }) {
                    problems.push(FieldError::new(
                        "s3_prefix",
                        "invalid",
                        "may contain only letters, digits, `-`, `_`, `.` and `/`",
                    ));
                }
                let region = s3.region.trim().to_owned();
                if region.is_empty() {
                    problems.push(FieldError::new("s3_region", "required", "must not be empty"));
                }
                let endpoint = text(s3.endpoint).map(|url| url.trim_end_matches('/').to_owned());
                if endpoint
                    .as_deref()
                    .is_some_and(|url| !url.starts_with("https://") && !url.starts_with("http://"))
                {
                    problems.push(FieldError::new(
                        "s3_endpoint",
                        "invalid",
                        "must be an `https://` (or `http://`) URL",
                    ));
                }
                let access_key_id = text(s3.access_key_id);
                let secret_access_key = s3.secret_access_key.filter(|value| !value.is_empty());
                if access_key_id.is_some() != secret_access_key.is_some() {
                    problems.push(FieldError::new(
                        "s3_secret_access_key",
                        "required",
                        "give both the access key and its secret, or neither",
                    ));
                }
                let country = text(s3.country).map(|code| code.to_ascii_uppercase());
                if country.as_deref().is_some_and(|code| {
                    code.len() != 2 || !code.bytes().all(|b| b.is_ascii_uppercase())
                }) {
                    problems.push(FieldError::new(
                        "s3_country",
                        "invalid",
                        "must be a two-letter ISO 3166-1 country code, e.g. `VN`",
                    ));
                }
                StorageLocation::S3(S3Location {
                    bucket,
                    prefix: prefix.filter(|prefix| !prefix.is_empty()),
                    region,
                    endpoint,
                    access_key_id,
                    secret_access_key,
                    country,
                })
            }
        };
        if problems.is_empty() { Ok(location) } else { Err(Error::validation(problems)) }
    }

    /// Whether two storages point to the same place (same directory; same address, bucket and directory in
    /// the bucket — different access keys are still the same place).
    pub fn same_place(&self, other: &StorageLocation) -> bool {
        match (self, other) {
            (StorageLocation::Local { dir: a }, StorageLocation::Local { dir: b }) => {
                a.trim_end_matches('/') == b.trim_end_matches('/')
            }
            (StorageLocation::S3(a), StorageLocation::S3(b)) => {
                (&a.endpoint, &a.bucket, &a.prefix) == (&b.endpoint, &b.bucket, &b.prefix)
            }
            _ => false,
        }
    }
}
