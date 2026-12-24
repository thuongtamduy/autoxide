//! Kiểm và chuẩn hoá các trường của nhà cung cấp đăng nhập không cần database (tách khỏi `provider.rs`).

use autoxide_kernel::error::FieldError;

use super::client::{OidcClient, UrlProblem};
use super::provider::{GOOGLE_ISSUER, Kind, Provider};

/// Scope mặc định của nhà cung cấp OpenID Connect.
const DEFAULT_SCOPES: &str = "openid email profile";
const GITHUB_SCOPES: &str = "read:user user:email";
const MAX_REDIRECT_URIS: usize = 20;
const MAX_DOMAINS: usize = 50;

/// Issuer của Entra cho mọi tổ chức (`…/organizations/v2.0`, `…/common/v2.0`), không gắn một
/// directory.
fn is_multi_tenant_entra(issuer: &str) -> bool {
    let path = issuer.trim_end_matches('/');
    ["/organizations/v2.0", "/common/v2.0", "/organizations", "/common"]
        .iter()
        .any(|tail| path.ends_with(tail))
}

/// Lỗi của các trường không cần database.
pub(super) fn check(
    row: &Provider,
    client: &OidcClient,
    redirect_uris: &[String],
    domains: Option<&[String]>,
) -> Vec<FieldError> {
    let mut problems = Vec::new();
    if row.name.is_empty() || row.name.chars().count() > 100 {
        problems.push(FieldError::new("name", "length", "must be 1 to 100 characters"));
    }
    if row.client_id.is_empty() || row.client_id.len() > 255 {
        problems.push(FieldError::new("client_id", "length", "must be 1 to 255 characters"));
    }
    match (&row.issuer, row.kind()) {
        (None, Kind::Oidc) => problems.push(FieldError::new(
            "issuer",
            "required",
            "is required for `oidc`: the issuer address, e.g. `https://id.example.com`",
        )),
        (Some(issuer), Kind::Google) if issuer != GOOGLE_ISSUER => problems.push(FieldError::new(
            "issuer",
            "invalid",
            "must be left out for Google (it is always `https://accounts.google.com`)",
        )),
        (Some(issuer), _) => {
            if issuer.len() > 255 {
                problems.push(FieldError::new(
                    "issuer",
                    "length",
                    "must be at most 255 characters",
                ));
            } else if let Err(problem) = client.check_url(issuer) {
                problems.push(issuer_problem(problem));
            } else if issuer.contains(['?', '#', '{', '}']) {
                problems.push(FieldError::new(
                    "issuer",
                    "invalid",
                    "must not have a query, a fragment or braces",
                ));
            }
        }
        (None, _) => {}
    }
    if row.scopes.is_empty() || row.scopes.len() > 255 {
        problems.push(FieldError::new("scopes", "length", "must be 1 to 255 characters"));
    } else if row.kind() != Kind::Github && !row.scopes.split(' ').any(|scope| scope == "openid") {
        problems.push(FieldError::new("scopes", "invalid", "must include `openid`"));
    }
    if redirect_uris.is_empty() || redirect_uris.len() > MAX_REDIRECT_URIS {
        problems.push(
            FieldError::new("redirect_uris", "length", "must list 1 to {max} addresses")
                .with_param("max", MAX_REDIRECT_URIS),
        );
    }
    for (index, uri) in redirect_uris.iter().enumerate() {
        let valid = reqwest::Url::parse(uri).is_ok_and(|url| {
            let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
            (url.scheme() == "https" || (url.scheme() == "http" && local))
                && url.fragment().is_none()
                && uri.len() <= 500
        });
        if !valid {
            problems.push(FieldError::new(
                format!("redirect_uris[{index}]"),
                "invalid",
                "must be an `https://` address of the interface without `#` (plain `http://` only \
                 for localhost), at most 500 characters",
            ));
        }
    }
    // Entra nhiều tổ chức (`organizations`, `common`): bất kỳ công ty nào dùng Microsoft cũng đăng
    // nhập được — cho tự tạo tài khoản thì phải nêu tên miền email được phép.
    if row.kind() == Kind::Microsoft
        && row.allow_signup
        && row.issuer.as_deref().is_some_and(is_multi_tenant_entra)
        && domains.is_none_or(<[String]>::is_empty)
    {
        problems.push(FieldError::new(
            "allowed_email_domains",
            "required",
            "is required when `allow_signup` is on with a multi-organization Microsoft issuer \
             (`organizations` or `common`); list your company's email domains, or use your \
             directory's own issuer",
        ));
    }
    if let Some(list) = domains {
        let bad = list.len() > MAX_DOMAINS
            || list.iter().any(|domain| {
                let domain = domain.trim();
                domain.is_empty()
                    || domain.contains('@')
                    || domain.contains(' ')
                    || !domain.contains('.')
            });
        if bad {
            problems.push(
                FieldError::new(
                    "allowed_email_domains",
                    "invalid",
                    "must list at most {max} domain names like `example.com`",
                )
                .with_param("max", MAX_DOMAINS),
            );
        }
    }
    problems
}

fn issuer_problem(problem: UrlProblem) -> FieldError {
    match problem {
        UrlProblem::NotUrl => FieldError::new(
            "issuer",
            "invalid",
            "must be an absolute URL like `https://id.example.com`",
        ),
        UrlProblem::Credentials => {
            FieldError::new("issuer", "invalid", "must not contain a user name or password")
        }
        UrlProblem::Scheme => FieldError::new("issuer", "invalid", "must start with `https://`"),
        UrlProblem::Private => FieldError::new(
            "issuer",
            "invalid",
            "points to a private or local network address; sign-in providers must be on public \
             addresses unless the server sets `AUTOXIDE_AUTH_OIDC_ALLOW_PRIVATE_NETWORKS=true`",
        ),
    }
}

pub(super) fn check_slug(slug: &str) -> Option<FieldError> {
    let valid = !slug.is_empty()
        && slug.len() <= 64
        && slug.starts_with(|c: char| c.is_ascii_lowercase())
        && slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    (!valid).then(|| {
        FieldError::new(
            "slug",
            "invalid",
            "must be 1 to 64 lowercase letters, digits and `-`, starting with a letter",
        )
    })
}

pub(super) fn default_scopes(kind: Kind) -> &'static str {
    if kind == Kind::Github { GITHUB_SCOPES } else { DEFAULT_SCOPES }
}

pub(super) fn normalize_scopes(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn domains(list: &[String]) -> Vec<String> {
    list.iter().map(|domain| domain.trim().to_ascii_lowercase()).collect()
}

#[cfg(test)]
#[path = "provider_check_tests.rs"]
mod check_tests;
