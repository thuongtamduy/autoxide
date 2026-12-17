//! Credential S3 khi không đặt khoá tĩnh, theo đúng thứ tự và tên biến của AWS SDK: web identity (EKS IRSA, mọi
//! nơi phát token OIDC), credential của container (ECS task role, EKS Pod Identity), rồi IAM role của máy EC2 (IMDS).
//! Trên EKS pod thường không tới được IMDS (giới hạn hop 1), nên thiếu hai nguồn đầu thì không dùng IAM role được.

use std::path::PathBuf;

use autoxide_kernel::config::{ConfigReader, Invalid, Setting};

pub(crate) const AWS_SESSION_TOKEN: Setting = Setting::new(
    "AWS_SESSION_TOKEN",
    "Session token that goes with temporary AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY (from `aws sts` or SSO). \
     Temporary keys expire: prefer an IAM role (web identity, container or instance credentials) for a server.",
)
.secret()
.with_example("IQoJb3JpZ2luX2VjEXAMPLE");

pub(crate) const AWS_WEB_IDENTITY_TOKEN_FILE: Setting = Setting::new(
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "File holding an OIDC token to exchange for the S3 credentials of AWS_ROLE_ARN (EKS IAM roles for service \
     accounts set it). Read again at each renewal, as the token is rotated.",
)
.with_example("/var/run/secrets/eks.amazonaws.com/serviceaccount/token");

pub(crate) const AWS_ROLE_ARN: Setting =
    Setting::new("AWS_ROLE_ARN", "IAM role to take with the token of AWS_WEB_IDENTITY_TOKEN_FILE.")
        .with_example("arn:aws:iam::123456789012:role/autoxide-files");

pub(crate) const AWS_ROLE_SESSION_NAME: Setting = Setting::new(
    "AWS_ROLE_SESSION_NAME",
    "Session name recorded in AWS CloudTrail when taking AWS_ROLE_ARN.",
)
.with_default("autoxide");

pub(crate) const AWS_ENDPOINT_URL_STS: Setting = Setting::new(
    "AWS_ENDPOINT_URL_STS",
    "Address of AWS STS, where the web identity token is exchanged. Unset: the regional endpoint of AWS_REGION.",
)
.with_example("https://sts.us-east-1.amazonaws.com");

pub(crate) const AWS_CONTAINER_CREDENTIALS_RELATIVE_URI: Setting = Setting::new(
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
    "Path of the ECS task role credentials, read from `http://169.254.170.2` (ECS sets it).",
)
.with_example("/v2/credentials/EXAMPLE");

pub(crate) const AWS_CONTAINER_CREDENTIALS_FULL_URI: Setting = Setting::new(
    "AWS_CONTAINER_CREDENTIALS_FULL_URI",
    "Full address of the container credentials (EKS Pod Identity sets it): `https://`, or `http://` to a loopback \
     address or the ECS / EKS agent (`169.254.170.2`, `169.254.170.23`, `[fd00:ec2::23]`).",
)
.with_example("http://169.254.170.23/v1/credentials");

pub(crate) const AWS_CONTAINER_AUTHORIZATION_TOKEN: Setting = Setting::new(
    "AWS_CONTAINER_AUTHORIZATION_TOKEN",
    "Value of the `Authorization` header sent for the container credentials.",
)
.secret()
.with_example("EXAMPLE-container-token");

pub(crate) const AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE: Setting = Setting::new(
    "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
    "File holding the `Authorization` header for the container credentials (EKS Pod Identity sets it); read again \
     at each renewal. Wins over AWS_CONTAINER_AUTHORIZATION_TOKEN.",
)
.with_example("/var/run/secrets/pods.eks.amazonaws.com/serviceaccount/eks-pod-identity-token");

/// Máy chủ của credential container ECS (`AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` nối vào đây).
const ECS_ENDPOINT: &str = "http://169.254.170.2";

/// Nguồn credential tạm khi không có khoá tĩnh; dùng cho nơi lưu chung và nơi lưu riêng của placement. `Debug` tự
/// viết: không in `token`.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) enum Ambient {
    /// Đổi token OIDC trong file lấy credential của role (`AssumeRoleWithWebIdentity`).
    WebIdentity { token_file: PathBuf, role_arn: String, session_name: String, sts: Option<String> },
    /// Đọc credential từ tác tử của container (JSON như IMDS).
    Container { url: String, token: Option<String>, token_file: Option<PathBuf> },
    /// IAM role của máy EC2 (IMDSv2).
    #[default]
    Instance,
}

impl std::fmt::Debug for Ambient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ambient::WebIdentity { token_file, role_arn, session_name, sts } => f
                .debug_struct("WebIdentity")
                .field("token_file", token_file)
                .field("role_arn", role_arn)
                .field("session_name", session_name)
                .field("sts", sts)
                .finish(),
            Ambient::Container { url, token, token_file } => f
                .debug_struct("Container")
                .field("url", url)
                .field("token", &token.as_ref().map(|_| "<secret>"))
                .field("token_file", token_file)
                .finish(),
            Ambient::Instance => f.write_str("Instance"),
        }
    }
}

/// Đọc nguồn credential tạm; cấu hình dở dang (có token mà thiếu role, địa chỉ container không an toàn) báo lỗi lúc
/// khởi động.
pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Ambient, Invalid> {
    let token_file =
        reader.optional_with(&AWS_WEB_IDENTITY_TOKEN_FILE, |raw| Ok(PathBuf::from(raw)));
    let role_arn = reader.optional_with(&AWS_ROLE_ARN, |raw| Ok(raw.trim().to_owned()));
    let session_name = reader.get_with(&AWS_ROLE_SESSION_NAME, |raw| Ok(raw.trim().to_owned()));
    let sts = reader.optional_with(&AWS_ENDPOINT_URL_STS, |raw| {
        let url = raw.trim().trim_end_matches('/');
        // Token OIDC đi trong thân request: `http://` chỉ tới máy này (STS giả lập khi phát triển).
        if url.starts_with("https://") || (url.starts_with("http://") && safe_container_url(url)) {
            Ok(url.to_owned())
        } else {
            Err("must be an `https://` URL (`http://` only to a loopback address)".to_owned())
        }
    });
    let relative = reader.optional_with(&AWS_CONTAINER_CREDENTIALS_RELATIVE_URI, |raw| {
        raw.starts_with('/')
            .then(|| format!("{ECS_ENDPOINT}{raw}"))
            .ok_or_else(|| "must start with `/`".to_owned())
    });
    let full = reader.optional_with(&AWS_CONTAINER_CREDENTIALS_FULL_URI, |raw| {
        safe_container_url(raw.trim()).then(|| raw.trim().to_owned()).ok_or_else(|| {
            "must be `https://`, or `http://` to a loopback address or the ECS / EKS agent (169.254.170.2, \
             169.254.170.23, [fd00:ec2::23])"
                .to_owned()
        })
    });
    let token = reader.optional_with(&AWS_CONTAINER_AUTHORIZATION_TOKEN, |raw| Ok(raw.to_owned()));
    let auth_file =
        reader.optional_with(&AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE, |raw| Ok(PathBuf::from(raw)));
    let (token_file, role_arn, session_name, sts) = (token_file?, role_arn?, session_name?, sts?);
    let (relative, full, token, auth_file) = (relative?, full?, token?, auth_file?);
    match (token_file, role_arn) {
        (Some(token_file), Some(role_arn)) => {
            return Ok(Ambient::WebIdentity { token_file, role_arn, session_name, sts });
        }
        (Some(_), None) => {
            return reader.reject(&AWS_ROLE_ARN, "must be set with AWS_WEB_IDENTITY_TOKEN_FILE");
        }
        (None, _) => {}
    }
    // Như AWS SDK: đường dẫn tương đối (ECS) thắng địa chỉ đầy đủ.
    match relative.or(full) {
        Some(url) => Ok(Ambient::Container { url, token, token_file: auth_file }),
        None => Ok(Ambient::Instance),
    }
}

/// Địa chỉ đầy đủ của credential container: `https://`, hay `http://` tới máy này hoặc tác tử ECS / EKS — như AWS
/// SDK, để biến môi trường bị đặt sai không đưa token xác thực tới máy khác qua kết nối không mã hoá.
fn safe_container_url(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw) else { return false };
    match url.scheme() {
        "https" => true,
        "http" => match url.host() {
            Some(url::Host::Ipv4(ip)) => {
                ip.is_loopback()
                    || ip == std::net::Ipv4Addr::new(169, 254, 170, 2)
                    || ip == std::net::Ipv4Addr::new(169, 254, 170, 23)
            }
            Some(url::Host::Ipv6(ip)) => {
                ip.is_loopback()
                    || ip == std::net::Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x23)
            }
            Some(url::Host::Domain(name)) => name == "localhost",
            None => false,
        },
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use autoxide_kernel::unstable::config::ConfigSource;

    use super::*;

    fn ambient(pairs: &[(&str, &str)]) -> Result<Ambient, String> {
        let source = ConfigSource::from_pairs(pairs.iter().copied());
        let mut reader = ConfigReader::new(&source);
        let read = read(&mut reader);
        reader.finish(read).map(|(ambient, _)| ambient).map_err(|errors| errors.to_string())
    }

    #[test]
    fn chon_nguon_credential_theo_thu_tu_aws() {
        assert_eq!(ambient(&[]).unwrap(), Ambient::Instance);
        let irsa = [
            ("AWS_WEB_IDENTITY_TOKEN_FILE", "/var/run/token"),
            ("AWS_ROLE_ARN", "arn:aws:iam::1:role/r"),
            ("AWS_CONTAINER_CREDENTIALS_FULL_URI", "http://169.254.170.23/v1/credentials"),
        ];
        assert_eq!(
            ambient(&irsa).unwrap(),
            Ambient::WebIdentity {
                token_file: PathBuf::from("/var/run/token"),
                role_arn: "arn:aws:iam::1:role/r".to_owned(),
                session_name: "autoxide".to_owned(),
                sts: None,
            }
        );
        let error = ambient(&[("AWS_WEB_IDENTITY_TOKEN_FILE", "/var/run/token")]).unwrap_err();
        assert!(error.contains("AWS_ROLE_ARN"), "{error}");
        let ecs = [
            ("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/v2/credentials/x"),
            ("AWS_CONTAINER_CREDENTIALS_FULL_URI", "http://169.254.170.23/v1/credentials"),
        ];
        let Ambient::Container { url, .. } = ambient(&ecs).unwrap() else { panic!("container") };
        assert_eq!(url, "http://169.254.170.2/v2/credentials/x");
        let error = ambient(&[("AWS_CONTAINER_CREDENTIALS_FULL_URI", "http://example.com/c")]);
        assert!(error.unwrap_err().contains("AWS_CONTAINER_CREDENTIALS_FULL_URI"));
    }

    #[test]
    fn dia_chi_container_chi_https_hay_may_noi_bo() {
        for good in [
            "https://example.com/creds",
            "http://127.0.0.1:8080/creds",
            "http://localhost/creds",
            "http://169.254.170.2/v2/credentials",
            "http://169.254.170.23/v1/credentials",
            "http://[fd00:ec2::23]/v1/credentials",
            "http://[::1]/creds",
        ] {
            assert!(safe_container_url(good), "{good}");
        }
        for bad in ["http://example.com/creds", "http://10.0.0.1/creds", "ftp://127.0.0.1/", "nope"]
        {
            assert!(!safe_container_url(bad), "{bad}");
        }
    }
}
