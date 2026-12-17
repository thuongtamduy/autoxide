// Credential của S3: khoá cố định (kèm session token nếu là khoá tạm), hay credential tạm lấy từ một trong ba nguồn
// của AWS (xem `config::Ambient`): web identity (đổi token OIDC qua STS `AssumeRoleWithWebIdentity` — EKS IRSA),
// tác tử credential của container (ECS task role, EKS Pod Identity), IAM role của máy EC2 (IMDSv2). Tự viết như phần
// S3 còn lại (vài request HTTP, đọc vài trường), không thêm SDK của AWS.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::error::Error;
use autoxide_kernel::time::{Duration as Span, Timestamp};
use rusty_s3::Credentials;
use rusty_s3::credentials::Ec2SecurityCredentialsMetadataResponse;

use super::{storage_error, xml};
use crate::config::{Ambient, S3Config};

/// Dịch vụ metadata của EC2 (IMDS).
const METADATA_ENDPOINT: &str = "http://169.254.169.254";

/// Làm mới credential tạm trước khi hết hạn chừng này.
const REFRESH_BEFORE: Duration = Duration::from_secs(5 * 60);

/// Thời hạn credential xin từ STS (một giờ, mức AWS cho mọi role).
const ROLE_SECONDS: &str = "3600";

/// Nguồn credential: khoá cố định, hay credential tạm giữ tới gần hạn.
pub(super) enum CredentialSource {
    Static(Arc<Credentials>),
    Temporary(Temporary),
}

impl CredentialSource {
    /// Nguồn credential theo cấu hình: khoá tĩnh nếu có, không thì nguồn tạm của máy chủ.
    pub(super) fn of(config: &S3Config) -> Result<Self, Error> {
        match (&config.access_key_id, &config.secret_access_key) {
            (Some(key), Some(secret)) => {
                let credentials = match &config.session_token {
                    Some(token) => Credentials::new_with_token(key, secret, token),
                    None => Credentials::new(key, secret),
                };
                Ok(CredentialSource::Static(Arc::new(credentials)))
            }
            (None, None) => {
                let origin = match &config.ambient {
                    Ambient::Instance => {
                        Origin::Instance { endpoint: METADATA_ENDPOINT.to_owned() }
                    }
                    Ambient::WebIdentity { token_file, role_arn, session_name, sts } => {
                        Origin::WebIdentity {
                            token_file: token_file.clone(),
                            role_arn: role_arn.clone(),
                            session_name: session_name.clone(),
                            sts: sts.clone().unwrap_or_else(|| {
                                format!("https://sts.{}.amazonaws.com", config.region)
                            }),
                        }
                    }
                    Ambient::Container { url, token, token_file } => Origin::Container {
                        url: url.clone(),
                        token: token.clone(),
                        token_file: token_file.clone(),
                    },
                };
                Ok(CredentialSource::Temporary(Temporary::new(origin)))
            }
            _ => Err(Error::internal(
                "cannot set up S3: set both AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY, or neither",
            )),
        }
    }

    pub(super) async fn get(&self, http: &reqwest::Client) -> Result<Arc<Credentials>, Error> {
        match self {
            CredentialSource::Static(credentials) => Ok(Arc::clone(credentials)),
            CredentialSource::Temporary(temporary) => temporary.get(http).await,
        }
    }
}

/// Nơi lấy credential tạm. Không `Debug`: `token` là secret.
#[derive(Clone)]
pub(super) enum Origin {
    /// IMDSv2 ở `endpoint`: lấy token phiên rồi mới đọc credential.
    Instance { endpoint: String },
    /// STS ở `sts`: đổi token OIDC trong `token_file` lấy credential của `role_arn`.
    WebIdentity { token_file: PathBuf, role_arn: String, session_name: String, sts: String },
    /// Tác tử credential của container ở `url`, header `Authorization` từ `token_file` (đọc lại mỗi lần) hay `token`.
    Container { url: String, token: Option<String>, token_file: Option<PathBuf> },
}

/// Credential tạm của một [`Origin`], giữ tới gần hạn.
pub(super) struct Temporary {
    origin: Origin,
    // `tokio::sync::Mutex`: giữ khoá qua `await` (lúc gọi nguồn) để chỉ một request đi lấy credential mới.
    cached: tokio::sync::Mutex<Option<(Arc<Credentials>, Timestamp)>>,
}

impl Temporary {
    pub(super) fn new(origin: Origin) -> Self {
        let origin = match origin {
            Origin::Instance { endpoint } => {
                Origin::Instance { endpoint: endpoint.trim_end_matches('/').to_owned() }
            }
            other => other,
        };
        Temporary { origin, cached: tokio::sync::Mutex::new(None) }
    }

    pub(super) async fn get(&self, http: &reqwest::Client) -> Result<Arc<Credentials>, Error> {
        let mut cached = self.cached.lock().await;
        let fresh_until = Timestamp::now()
            .checked_add(Span::from_std(REFRESH_BEFORE))
            .unwrap_or_else(Timestamp::now);
        if let Some((credentials, expiration)) = cached.as_ref()
            && *expiration > fresh_until
        {
            return Ok(Arc::clone(credentials));
        }
        let fetched = match &self.origin {
            Origin::Instance { endpoint } => instance(http, endpoint).await,
            Origin::WebIdentity { token_file, role_arn, session_name, sts } => {
                web_identity(http, token_file, role_arn, session_name, sts).await
            }
            Origin::Container { url, token, token_file } => {
                container(http, url, token.as_deref(), token_file.as_deref()).await
            }
        };
        let (credentials, expiration) = match fetched {
            Ok(fetched) => fetched,
            // Làm mới lỗi (nguồn chập chờn) mà credential cũ chưa hết hạn: dùng tiếp, lần sau thử lại.
            Err(error) => match cached.as_ref() {
                Some((credentials, expiration)) if *expiration > Timestamp::now() => {
                    tracing::warn!(error = %error, "cannot renew S3 credentials; the current ones are used until they expire");
                    return Ok(Arc::clone(credentials));
                }
                _ => return Err(error),
            },
        };
        let credentials = Arc::new(credentials);
        *cached = Some((Arc::clone(&credentials), expiration));
        Ok(credentials)
    }
}

/// Credential của IAM role gắn với máy EC2 (IMDSv2).
async fn instance(
    http: &reqwest::Client,
    endpoint: &str,
) -> Result<(Credentials, Timestamp), Error> {
    let failed = |error: &dyn std::fmt::Display| {
        storage_error(format!(
            "no S3 credentials: AWS_ACCESS_KEY_ID is not set and the EC2 instance metadata service gave none \
             ({error}); on Kubernetes or ECS set up web identity or container credentials"
        ))
    };
    let token = http
        .put(format!("{endpoint}/latest/api/token"))
        .header("x-aws-ec2-metadata-token-ttl-seconds", "21600")
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| failed(&error))?
        .text()
        .await
        .map_err(|error| failed(&error))?;
    let base = format!("{endpoint}/latest/meta-data/iam/security-credentials/");
    let read = |url: String| {
        http.get(url)
            .header("x-aws-ec2-metadata-token", token.as_str())
            .timeout(Duration::from_secs(2))
            .send()
    };
    let roles = read(base.clone())
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| failed(&error))?
        .text()
        .await
        .map_err(|error| failed(&error))?;
    let role = roles.lines().next().map(str::trim).filter(|role| !role.is_empty());
    let Some(role) = role else {
        return Err(failed(&"no IAM role is attached to this instance"));
    };
    let body = read(format!("{base}{role}"))
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| failed(&error))?
        .text()
        .await
        .map_err(|error| failed(&error))?;
    metadata_json(&body).map_err(|error| failed(&error))
}

/// Credential của `role_arn`, đổi từ token OIDC trong `token_file` qua STS `AssumeRoleWithWebIdentity` (request
/// không ký: token là bằng chứng). Token đọc lại mỗi lần vì Kubernetes xoay nó.
async fn web_identity(
    http: &reqwest::Client,
    token_file: &Path,
    role_arn: &str,
    session_name: &str,
    sts: &str,
) -> Result<(Credentials, Timestamp), Error> {
    let failed = |error: &dyn std::fmt::Display| {
        storage_error(format!(
            "no S3 credentials: exchanging the web identity token (AWS_WEB_IDENTITY_TOKEN_FILE) for role \
             AWS_ROLE_ARN failed ({error})"
        ))
    };
    let token = read_secret_file(token_file).await.map_err(|error| failed(&error))?;
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("Action", "AssumeRoleWithWebIdentity")
        .append_pair("Version", "2011-06-15")
        .append_pair("RoleArn", role_arn)
        .append_pair("RoleSessionName", session_name)
        .append_pair("DurationSeconds", ROLE_SECONDS)
        .append_pair("WebIdentityToken", &token)
        .finish();
    let response = http
        .post(format!("{sts}/"))
        .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(reqwest::header::ACCEPT, "application/xml")
        .timeout(Duration::from_secs(10))
        .body(form)
        .send()
        .await
        .map_err(|error| failed(&error))?;
    let status = response.status();
    let body = response.text().await.map_err(|error| failed(&error))?;
    if !status.is_success() {
        // Thân lỗi của STS (`Code: Message`) không chứa token; chỉ phần đó vào lỗi.
        return Err(failed(&format!("{status}: {}", xml::s3_error(&body))));
    }
    let field = |tag: &str| xml::text(&body, tag).map(|text| text.trim().to_owned());
    let (Some(key), Some(secret), Some(session), Some(expiration)) = (
        field("AccessKeyId"),
        field("SecretAccessKey"),
        field("SessionToken"),
        field("Expiration"),
    ) else {
        return Err(failed(&"the STS answer has no credentials"));
    };
    let expiration = Timestamp::parse_rfc3339(&expiration).map_err(|error| failed(&error))?;
    Ok((Credentials::new_with_token(key, secret, session), expiration))
}

/// Credential do tác tử của container trả (ECS, EKS Pod Identity), cùng dạng JSON với IMDS.
async fn container(
    http: &reqwest::Client,
    url: &str,
    token: Option<&str>,
    token_file: Option<&Path>,
) -> Result<(Credentials, Timestamp), Error> {
    let failed = |error: &dyn std::fmt::Display| {
        storage_error(format!(
            "no S3 credentials: the container credentials (AWS_CONTAINER_CREDENTIALS_RELATIVE_URI / \
             AWS_CONTAINER_CREDENTIALS_FULL_URI) gave none ({error})"
        ))
    };
    let authorization = match token_file {
        Some(path) => Some(read_secret_file(path).await.map_err(|error| failed(&error))?),
        None => token.map(str::to_owned),
    };
    let mut request = http.get(url).timeout(Duration::from_secs(5));
    if let Some(authorization) = authorization {
        request = request.header(reqwest::header::AUTHORIZATION, authorization);
    }
    let body = request
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| failed(&error))?
        .text()
        .await
        .map_err(|error| failed(&error))?;
    metadata_json(&body).map_err(|error| failed(&error))
}

/// Credential trong JSON `AccessKeyId` / `SecretAccessKey` / `Token` / `Expiration` (IMDS và tác tử container).
fn metadata_json(body: &str) -> Result<(Credentials, Timestamp), serde_json::Error> {
    let parsed = Ec2SecurityCredentialsMetadataResponse::deserialize(body)?;
    // `rusty-s3` trả mốc hết hạn theo kiểu của nó; đổi sang `Timestamp` của kernel.
    let expiration = Timestamp::from(parsed.expiration());
    Ok((parsed.into_credentials(), expiration))
}

/// Nội dung file token (bỏ khoảng trắng cuối). Lỗi không kèm nội dung.
async fn read_secret_file(path: &Path) -> Result<String, String> {
    let raw = tokio::fs::read_to_string(path)
        .await
        .map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
    let token = raw.trim();
    if token.is_empty() {
        return Err(format!("`{}` is empty", path.display()));
    }
    Ok(token.to_owned())
}

#[cfg(test)]
mod tests;
