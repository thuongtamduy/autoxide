//! Đổi `code` của nhà cung cấp đăng nhập lấy danh tính đã kiểm: OpenID Connect (ID token ký, kiểm bằng JWKS) và
//! GitHub (OAuth, đọc người dùng và email qua API).

use super::*;

const GITHUB_API: &str = "https://api.github.com";

impl OidcService {
    /// Đổi `code` lấy danh tính đã kiểm.
    pub(super) async fn identify(
        &self,
        tenant: &TenantContext,
        provider: &Provider,
        code: &str,
        data: &StateData,
    ) -> Result<External, Error> {
        let secret = self.providers.secret(tenant, provider).await?;
        let external = match provider.kind() {
            Kind::Github => self.github(provider, &secret, code, data).await?,
            _ => self.openid(provider, &secret, code, data).await?,
        };
        bounded(external)
    }

    async fn openid(
        &self,
        provider: &Provider,
        secret: &str,
        code: &str,
        data: &StateData,
    ) -> Result<External, Error> {
        let issuer = provider
            .issuer
            .as_deref()
            .ok_or_else(|| Error::internal("an OIDC provider has no issuer"))?;
        let discovery = self.client.discovery(issuer).await?;
        let template =
            provider.kind() == Kind::Microsoft && discovery.issuer.contains("{tenantid}");
        if discovery.issuer.trim_end_matches('/') != issuer && !template {
            // OIDC Discovery §4.3: tài liệu phải nói đúng issuer đã hỏi.
            tracing::warn!(
                issuer,
                found = discovery.issuer.as_str(),
                "OIDC discovery names another issuer"
            );
            return Err(client::unavailable());
        }
        let basic = !secret.is_empty()
            && !discovery
                .token_endpoint_auth_methods_supported
                .iter()
                .any(|m| m == "client_secret_post");
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", data.redirect_uri.as_str()),
            ("code_verifier", data.verifier.as_str()),
        ];
        if !basic {
            form.push(("client_id", provider.client_id.as_str()));
            if !secret.is_empty() {
                form.push(("client_secret", secret));
            }
        }
        let credentials = basic.then_some((provider.client_id.as_str(), secret));
        let answer = self.client.exchange(&discovery.token_endpoint, &form, credentials).await?;
        let raw = answer
            .get("id_token")
            .and_then(Value::as_str)
            .ok_or_else(|| token_invalid("missing_id_token"))?;
        let token = jwt::parse(raw).map_err(reject)?;
        let key = self
            .client
            .key_for(issuer, &discovery.jwks_uri, &token)
            .await?
            .ok_or_else(|| reject(jwt::Rejection::UnknownKey))?;
        token.verify(&key).map_err(reject)?;
        let expected_issuer = if template { discovery.issuer.as_str() } else { issuer };
        let expected = jwt::Expected {
            issuer: expected_issuer,
            alternative_issuer: (provider.kind() == Kind::Google).then_some("accounts.google.com"),
            client_id: &provider.client_id,
            nonce: &data.nonce,
            now: Timestamp::now().as_unix_seconds(),
        };
        let claims = jwt::check_claims(&token.claims, &expected).map_err(reject)?;
        // Entra: claim `email` đổi được và không được xác minh — chỉ tin khi `xms_edov = true`.
        let email_verified = match provider.kind() {
            Kind::Microsoft => claims.email_domain_verified,
            _ => claims.email_verified,
        };
        Ok(External {
            subject: claims.subject,
            email: claims.email.map(|email| autoxide_kernel::unstable::email::normalize(&email)),
            email_verified,
            name: claims.name,
        })
    }

    /// GitHub (OAuth 2.0 thuần, không `id_token`): `GET /user` lấy `id` số, `GET /user/emails` lấy
    /// email `primary && verified`.
    async fn github(
        &self,
        provider: &Provider,
        secret: &str,
        code: &str,
        data: &StateData,
    ) -> Result<External, Error> {
        let base = provider.issuer.as_deref();
        let token_url = format!("{}/login/oauth/access_token", github_web(base));
        let form = [
            ("client_id", provider.client_id.as_str()),
            ("client_secret", secret),
            ("code", code),
            ("redirect_uri", data.redirect_uri.as_str()),
            ("code_verifier", data.verifier.as_str()),
        ];
        let answer = self.client.exchange(&token_url, &form, None).await?;
        let Some(access_token) = answer.get("access_token").and_then(Value::as_str) else {
            // GitHub trả 200 kèm `error` khi `code` sai.
            return Err(token_invalid("provider_refused"));
        };
        let api = github_api(base);
        let user = self.client.get_with_token(&format!("{api}/user"), access_token).await?;
        let id =
            user.get("id").and_then(Value::as_u64).ok_or_else(|| token_invalid("malformed"))?;
        let emails =
            self.client.get_with_token(&format!("{api}/user/emails"), access_token).await?;
        let list = emails.as_array().cloned().unwrap_or_default();
        let field =
            |entry: &Value, name: &str| entry.get(name).and_then(Value::as_bool) == Some(true);
        let primary = list.iter().find(|entry| field(entry, "primary"));
        let email = primary.and_then(|entry| entry.get("email")).and_then(Value::as_str);
        let name = user
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| user.get("login").and_then(Value::as_str))
            .map(str::to_owned);
        Ok(External {
            subject: id.to_string(),
            email: email.map(autoxide_kernel::unstable::email::normalize),
            email_verified: primary.is_some_and(|entry| field(entry, "verified")),
            name,
        })
    }
}

// GitHub Enterprise Server: API ở `<máy chủ>/api/v3`.
fn github_api(base: Option<&str>) -> String {
    base.map_or_else(
        || GITHUB_API.to_owned(),
        |base| format!("{}/api/v3", base.trim_end_matches('/')),
    )
}

/// Dài nhất của `sub` được lưu, tính theo byte: OpenID Connect Core 1.0 §2 cho tối đa 255 ký tự ASCII.
const SUBJECT_MAX_LENGTH: usize = 255;
/// Dài nhất của email được lưu, tính theo byte (RFC 5321 §4.5.3.1: đường dẫn 256 octet, trừ hai dấu ngoặc).
const EMAIL_MAX_LENGTH: usize = 254;
/// Dài nhất của tên lấy từ nhà cung cấp; tên hiển thị còn cắt ngắn hơn lúc tạo tài khoản.
const NAME_MAX_LENGTH: usize = 200;

/// Danh tính đã kiểm, giới hạn độ dài trước khi lưu: `sub` hay email quá dài là danh tính không hợp lệ
/// (`auth.oidc_token_invalid`, `reason` `subject_too_long` / `email_too_long`); tên quá dài thì cắt.
fn bounded(mut external: External) -> Result<External, Error> {
    if external.subject.len() > SUBJECT_MAX_LENGTH {
        return Err(token_invalid("subject_too_long"));
    }
    if external.email.as_ref().is_some_and(|email| email.len() > EMAIL_MAX_LENGTH) {
        return Err(token_invalid("email_too_long"));
    }
    external.name = external.name.map(|name| name.chars().take(NAME_MAX_LENGTH).collect());
    Ok(external)
}

fn reject(rejection: jwt::Rejection) -> Error {
    token_invalid(rejection.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn external(subject: &str, email: &str, name: &str) -> External {
        External {
            subject: subject.to_owned(),
            email: Some(email.to_owned()),
            email_verified: true,
            name: Some(name.to_owned()),
        }
    }

    #[test]
    fn danh_tinh_qua_dai_bi_tu_choi_ten_bi_cat() {
        let ok = bounded(external(&"s".repeat(255), "ada@example.com", &"n".repeat(500))).unwrap();
        assert_eq!(ok.name.unwrap().chars().count(), NAME_MAX_LENGTH);
        let long_subject = bounded(external(&"s".repeat(5000), "ada@example.com", "Ada"));
        assert_eq!(long_subject.err().and_then(|error| error.reason()), Some("subject_too_long"));
        let email = format!("{}@example.com", "á".repeat(125));
        let long_email = bounded(external("1", &email, "Ada"));
        assert_eq!(long_email.err().and_then(|error| error.reason()), Some("email_too_long"));
    }
}
