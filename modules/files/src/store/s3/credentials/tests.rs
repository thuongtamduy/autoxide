//! Credential tạm của S3 với nguồn giả trên cổng cục bộ: IMDSv2, STS `AssumeRoleWithWebIdentity`, tác tử container.

use super::*;

fn http() -> reqwest::Client {
    autoxide_kernel::unstable::tls::install_crypto_provider();
    reqwest::Client::new()
}

/// Credential JSON (IMDS, tác tử container) hết hạn sau 6 giờ.
fn credentials_json() -> String {
    let expiration = (Timestamp::now() + Span::from_hours(6)).to_rfc3339();
    format!(
        r#"{{"AccessKeyId":"AKIA","SecretAccessKey":"secret","Token":"tok","Expiration":"{expiration}"}}"#
    )
}

#[test]
fn khoa_tinh_kem_session_token() {
    let mut config = crate::config::S3Config {
        bucket: "b".to_owned(),
        prefix: None,
        region: "us-east-1".to_owned(),
        endpoint: None,
        access_key_id: Some("key".to_owned()),
        secret_access_key: Some("secret".to_owned()),
        session_token: Some("session".to_owned()),
        ambient: Ambient::Instance,
        country: None,
    };
    let CredentialSource::Static(credentials) = CredentialSource::of(&config).unwrap() else {
        panic!("static keys");
    };
    assert_eq!(credentials.token(), Some("session"));
    config.secret_access_key = None;
    assert!(CredentialSource::of(&config).is_err());
}

#[tokio::test]
async fn web_identity_doi_token_qua_sts_va_doc_lai_token() {
    let server = autoxide_testkit::FakeProviderServer::start().await.unwrap();
    let expiration = (Timestamp::now() + Span::from_hours(1)).to_rfc3339();
    let answer = format!(
        "<AssumeRoleWithWebIdentityResponse xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\">\
         <AssumeRoleWithWebIdentityResult><Credentials><AccessKeyId>ASIA</AccessKeyId>\
         <SecretAccessKey>s3cr&amp;t</SecretAccessKey><SessionToken>sess</SessionToken>\
         <Expiration>{expiration}</Expiration></Credentials></AssumeRoleWithWebIdentityResult>\
         </AssumeRoleWithWebIdentityResponse>"
    );
    server.reply_raw("POST", "/", 200, "text/xml", answer);
    let dir = std::env::temp_dir().join(format!("autoxide-irsa-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let token_file = dir.join("token");
    std::fs::write(&token_file, "oidc-token-1\n").unwrap();
    let source = Temporary::new(Origin::WebIdentity {
        token_file: token_file.clone(),
        role_arn: "arn:aws:iam::123456789012:role/files".to_owned(),
        session_name: "autoxide".to_owned(),
        sts: server.url().to_owned(),
    });
    let got = source.get(&http()).await.unwrap();
    assert_eq!((got.key(), got.secret(), got.token()), ("ASIA", "s3cr&t", Some("sess")));
    let requests = server.take_requests();
    assert_eq!(requests.len(), 1);
    let form: std::collections::HashMap<String, String> =
        url::form_urlencoded::parse(&requests[0].body).into_owned().collect();
    assert_eq!(form["Action"], "AssumeRoleWithWebIdentity");
    assert_eq!(form["RoleArn"], "arn:aws:iam::123456789012:role/files");
    assert_eq!(form["WebIdentityToken"], "oidc-token-1");
    // Còn xa hạn: không hỏi lại STS.
    assert!(Arc::ptr_eq(&got, &source.get(&http()).await.unwrap()));
    assert!(server.take_requests().is_empty());

    // STS từ chối: lỗi nêu mã của STS, không nêu token.
    // Đường riêng: máy giả trả lại câu cuối của một đường cho mọi request sau.
    server.reply_raw(
        "POST",
        "/denied/",
        403,
        "text/xml",
        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Not authorized</Message></Error></ErrorResponse>",
    );
    std::fs::write(&token_file, "oidc-token-2").unwrap();
    let fresh = Temporary::new(Origin::WebIdentity {
        token_file,
        role_arn: "arn:aws:iam::123456789012:role/files".to_owned(),
        session_name: "autoxide".to_owned(),
        sts: format!("{}/denied", server.url()),
    });
    let error = format!("{:?}", fresh.get(&http()).await.unwrap_err());
    assert!(error.contains("AccessDenied"), "{error}");
    assert!(!error.contains("oidc-token"), "{error}");
}

#[tokio::test]
async fn credential_container_gui_header_tu_file() {
    let server = autoxide_testkit::FakeProviderServer::start().await.unwrap();
    server.reply_raw("GET", "/v1/credentials", 200, "application/json", credentials_json());
    let dir = std::env::temp_dir().join(format!("autoxide-pod-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let token_file = dir.join("token");
    std::fs::write(&token_file, "pod-token\n").unwrap();
    let source = Temporary::new(Origin::Container {
        url: format!("{}/v1/credentials", server.url()),
        token: Some("ignored".to_owned()),
        token_file: Some(token_file),
    });
    let got = source.get(&http()).await.unwrap();
    assert_eq!((got.key(), got.token()), ("AKIA", Some("tok")));
    let requests = server.take_requests();
    assert_eq!(requests[0].header("authorization"), Some("pod-token"));

    // ECS: không có token, không gửi `Authorization`.
    server.reply_raw("GET", "/v2/credentials/abc", 200, "application/json", credentials_json());
    let ecs = Temporary::new(Origin::Container {
        url: format!("{}/v2/credentials/abc", server.url()),
        token: None,
        token_file: None,
    });
    ecs.get(&http()).await.unwrap();
    assert_eq!(server.take_requests()[0].header("authorization"), None);
}

#[tokio::test]
async fn credential_tam_tu_imds_va_giu_toi_gan_han() {
    let server = autoxide_testkit::FakeProviderServer::start().await.unwrap();
    let base = "/latest/meta-data/iam/security-credentials/";
    server.reply_raw("PUT", "/latest/api/token", 200, "text/plain", "session-token");
    server.reply_raw("GET", base, 200, "text/plain", "app-role\n");
    let expiration = (Timestamp::now() + Span::from_hours(6)).to_rfc3339();
    let credentials = format!(
        r#"{{"Code":"Success","AccessKeyId":"AKIA","SecretAccessKey":"secret","Token":"tok","Expiration":"{expiration}"}}"#
    );
    server.reply_raw("GET", &format!("{base}app-role"), 200, "application/json", credentials);
    let http = http();
    let instance = Temporary::new(Origin::Instance { endpoint: server.url().to_owned() });
    let first = instance.get(&http).await.unwrap();
    assert_eq!((first.key(), first.secret(), first.token()), ("AKIA", "secret", Some("tok")));
    // Còn xa hạn: không hỏi lại.
    let again = instance.get(&http).await.unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    // IMDSv2: xin token phiên trước, mọi lần đọc sau mang token đó; credential chỉ đọc một lần.
    let requests = server.take_requests();
    let seen: Vec<(&str, &str)> =
        requests.iter().map(|request| (request.method.as_str(), request.path.as_str())).collect();
    let role_path = format!("{base}app-role");
    assert_eq!(seen, [("PUT", "/latest/api/token"), ("GET", base), ("GET", role_path.as_str())]);
    assert!(
        requests[1..]
            .iter()
            .all(|request| request.header("x-aws-ec2-metadata-token") == Some("session-token"))
    );

    let nowhere = Temporary::new(Origin::Instance { endpoint: "http://127.0.0.1:9".to_owned() });
    let error = nowhere.get(&http).await.unwrap_err();
    assert!(format!("{error:?}").contains("AWS_ACCESS_KEY_ID is not set"), "{error:?}");
}
