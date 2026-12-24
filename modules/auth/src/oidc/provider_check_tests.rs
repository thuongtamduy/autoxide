//! Kiểm các trường của nhà cung cấp đăng nhập không cần database.

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::*;
use crate::oidc::provider::MICROSOFT_ISSUER;

fn entra(issuer: &str, allow_signup: bool) -> Provider {
    let now = Timestamp::now();
    Provider {
        tenant_id: TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(Uuid::now_v7())),
        id: Uuid::now_v7(),
        slug: "entra".to_owned(),
        kind: Kind::Microsoft.as_str().to_owned(),
        name: "Entra".to_owned(),
        issuer: Some(issuer.to_owned()),
        client_id: "client".to_owned(),
        client_secret: String::new(),
        scopes: DEFAULT_SCOPES.to_owned(),
        redirect_uris: "[]".to_owned(),
        allowed_email_domains: None,
        allow_signup,
        realm: "staff".to_owned(),
        default_org_id: None,
        default_role_id: None,
        enabled: true,
        created_at: now,
        updated_at: now,
        configured_by: None,
    }
}

/// Entra nhiều tổ chức cho tự tạo tài khoản thì phải nêu tên miền email.
#[test]
fn entra_nhieu_to_chuc_cho_dang_ky_phai_neu_ten_mien() {
    let client = OidcClient::new(false).unwrap();
    let uris = vec!["https://app.example.com/callback".to_owned()];
    let codes = |row: &Provider, domains: Option<&[String]>| {
        check(row, &client, &uris, domains)
            .into_iter()
            .filter(|problem| problem.field == "allowed_email_domains")
            .map(|problem| problem.code)
            .collect::<Vec<_>>()
    };
    let common = "https://login.microsoftonline.com/common/v2.0";
    assert_eq!(codes(&entra(MICROSOFT_ISSUER, true), None), ["required"]);
    assert_eq!(codes(&entra(common, true), Some(&[])), ["required"]);
    let listed = ["example.com".to_owned()];
    assert!(codes(&entra(MICROSOFT_ISSUER, true), Some(&listed)).is_empty());
    assert!(codes(&entra(MICROSOFT_ISSUER, false), None).is_empty(), "không cho đăng ký");
    let own = "https://login.microsoftonline.com/0d4c7a9e-0000-4000-8000-000000000000/v2.0";
    assert!(codes(&entra(own, true), None).is_empty(), "directory riêng");
}
