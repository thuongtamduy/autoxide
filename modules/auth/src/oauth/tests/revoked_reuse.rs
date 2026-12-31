//! Refresh token của grant ĐÃ thu hồi bị gửi lại: token mới nhất (client hợp lệ chưa biết người dùng đã thu hồi) không
//! cảnh báo; token ĐÃ XOAY VÒNG thì cảnh báo như ca dùng lại (`already_revoked`), một lần mỗi grant, kể cả khi gửi đồng
//! thời; khách khác không thấy dấu vết. Dấu vết chỉ là băm, job dọn xoá khi hết hạn. Cả SQLite và Postgres.

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::job::{JobContext, JobHandler as _};
use autoxide_kernel::time::{Duration, Timestamp};

use super::refresh_reuse_alert::{connected, refreshing, reuse_payloads, settle, take};
use super::*;
use crate::oauth::entity::RevokedTokenRow;

const SUBJECT: &str = "An app whose access was revoked tried to use your account again";

/// Một client đã làm mới một lần: trả `client_id`, refresh token đã xoay vòng (đã dùng) và refresh token mới nhất.
async fn rotated(app: &TestApp, session: &str) -> (String, String, String) {
    let (client_id, tokens) = connected(app, session).await;
    let used = tokens["refresh_token"].as_str().unwrap().to_owned();
    let (status, renewed) = form(app, "/oauth/token", &refreshing(&used, &client_id)).await;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    let newest = renewed["refresh_token"].as_str().unwrap().to_owned();
    (client_id, used, newest)
}

/// Người dùng tự thu hồi grant duy nhất của mình qua REST.
async fn revoke_own(app: &TestApp, session: &str) {
    let (status, _, grants) = call(app, "GET", "/me/oauth-grants", Some(session), None).await;
    assert_eq!(status, StatusCode::OK, "{grants}");
    let grant = grants["data"][0]["id"].as_str().unwrap().to_owned();
    let path = format!("/me/oauth-grants/{grant}");
    let (status, _, revoked) = call(app, "DELETE", &path, Some(session), None).await;
    assert_eq!(status, StatusCode::OK, "{revoked}");
}

/// Dấu vết đang giữ của khách `tenant`.
async fn traces(tenant: &TenantContext) -> Vec<RevokedTokenRow> {
    tenant.db().read_latest().find::<RevokedTokenRow>().all().await.unwrap()
}

/// Câu trả lời cho một refresh token chưa từng tồn tại (để so: token của grant đã thu hồi trả y như vậy).
async fn unknown_answer(app: &TestApp, token: &str, client_id: &str) -> Value {
    let unknown = format!("{token}x");
    let (status, answer) = form(app, "/oauth/token", &refreshing(&unknown, client_id)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    answer
}

#[tokio::test]
async fn token_moi_nhat_sau_khi_tu_thu_hoi_khong_canh_bao() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        let (client_id, used, newest) = rotated(&app, &session).await;
        revoke_own(&app, &session).await;
        // Giữ dấu vết của hai refresh token (một đã dùng, một chưa): chỉ băm, hạn bằng hạn của token.
        let kept = traces(&services.tenant).await;
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert_eq!(kept.iter().filter(|trace| trace.used).count(), 1);
        let digests = [crate::oauth::token_digest(&used), crate::oauth::token_digest(&newest)];
        for trace in &kept {
            assert!(digests.contains(&trace.token_hash), "chỉ giữ băm, không giữ token thô");
            assert_eq!(trace.used, trace.token_hash == digests[0]);
            assert!(trace.expires_at > Timestamp::now());
        }
        settle(&app).await;
        services.mails.clear();

        // Client hợp lệ chưa biết đã bị thu hồi, gửi token mới nhất (nhiều lần): lỗi như token lạ, không cảnh báo.
        for _ in 0..2 {
            let (status, refused) =
                form(&app, "/oauth/token", &refreshing(&newest, &client_id)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
            assert_eq!(refused, unknown_answer(&app, &newest, &client_id).await);
        }
        settle(&app).await;
        assert!(reuse_payloads(&services.tenant).await.is_empty());
        assert!(take(&services).is_empty());
        assert_eq!(traces(&services.tenant).await.len(), 2, "token chưa dùng không xoá dấu vết");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn token_da_xoay_vong_gui_lai_sau_khi_thu_hoi_canh_bao_mot_lan() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        let (client_id, used, newest) = rotated(&app, &session).await;
        revoke_own(&app, &session).await;
        settle(&app).await;
        services.mails.clear();

        // Kẻ cầm token cũ gửi lại: lỗi y như token lạ, nhưng là dùng lại.
        let (status, refused) = form(&app, "/oauth/token", &refreshing(&used, &client_id)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(refused, unknown_answer(&app, &used, &client_id).await);
        let events = reuse_payloads(&services.tenant).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["after"]["already_revoked"], true);
        assert_eq!(events[0]["after"]["client_id"], client_id);
        // Đã cảnh báo: dấu vết của grant bị xoá (một cảnh báo mỗi grant).
        assert!(traces(&services.tenant).await.is_empty());

        settle(&app).await;
        let mails = take(&services);
        assert_eq!(mails.len(), 1, "{:#?}", mails.iter().map(|m| &m.subject).collect::<Vec<_>>());
        let mail = &mails[0];
        assert_eq!(mail.subject, SUBJECT);
        assert!(mail.text.contains("\"Test client\""), "{}", mail.text);
        assert!(mail.text.contains("identifies itself with: -."), "{}", mail.text);
        assert!(mail.text.contains("If it was NOT you"), "{}", mail.text);
        for secret in [&used, &newest] {
            assert!(!mail.text.contains(secret.as_str()), "không lộ token");
        }

        // Gửi lại lần nữa (cả token mới nhất): không event, không thư mới.
        for token in [&used, &newest] {
            let (status, _) = form(&app, "/oauth/token", &refreshing(token, &client_id)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
        settle(&app).await;
        assert_eq!(reuse_payloads(&services.tenant).await.len(), 1);
        assert!(take(&services).is_empty());
    })
    .await
    .unwrap();
}

/// Nhiều lượt gửi lại CÙNG token đã xoay vòng đồng thời sau khi thu hồi: đúng một event, một thư.
#[tokio::test]
async fn gui_lai_dong_thoi_sau_khi_thu_hoi_mot_event() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        let (client_id, used, _) = rotated(&app, &session).await;
        revoke_own(&app, &session).await;
        settle(&app).await;
        services.mails.clear();
        let pairs = refreshing(&used, &client_id);
        let (a, b, c, d) = tokio::join!(
            form(&app, "/oauth/token", &pairs),
            form(&app, "/oauth/token", &pairs),
            form(&app, "/oauth/token", &pairs),
            form(&app, "/oauth/token", &pairs),
        );
        let answers = [a, b, c, d];
        for (status, body) in &answers {
            assert_eq!(*status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(body["error"], "invalid_grant", "{body}");
        }
        assert_eq!(reuse_payloads(&services.tenant).await.len(), 1);
        settle(&app).await;
        let mails: Vec<_> = take(&services).into_iter().filter(|m| m.subject == SUBJECT).collect();
        assert_eq!(mails.len(), 1);
    })
    .await
    .unwrap();
}

/// Dấu vết là của từng khách: bản chép CÙNG băm, cùng grant ở khách khác không làm token của khách mặc định khớp (và
/// lần cảnh báo ở khách mặc định không xoá dấu vết của khách khác); token đổi ID khách thì không khớp gì.
#[tokio::test]
async fn dau_vet_khong_lo_sang_khach_khac() {
    TestDatabase::run(async |test| {
        let (app, session, services) =
            oauth_services(test, |builder| builder.tenant("other")).await;
        let other = app.tenant("other").await.unwrap();
        let (client_id, used, _) = rotated(&app, &session).await;
        revoke_own(&app, &session).await;
        let kept = traces(&services.tenant).await;
        assert_eq!(kept.len(), 2);
        // Chép y nguyên dấu vết sang khách khác.
        let write = other.db().begin_write().await.unwrap();
        let copies = kept.iter().map(|trace| RevokedTokenRow {
            tenant_id: TenantKey::new(other.id()),
            id: uuid::Uuid::now_v7(),
            ..trace.clone()
        });
        write.insert_many(copies).exec().await.unwrap();
        write.commit().await.unwrap();

        // Token đổi ID khách: không khớp dấu vết nào ở khách nào.
        let prefix = crate::oauth::tokens::REFRESH_PREFIX;
        let forged =
            format!("{prefix}{}{}", other.id().as_uuid().simple(), &used[prefix.len() + 32..]);
        assert_ne!(forged, used);
        let (status, _) = form(&app, "/oauth/token", &refreshing(&forged, &client_id)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(reuse_payloads(&other).await.is_empty());
        assert!(reuse_payloads(&services.tenant).await.is_empty());

        // Token thật: cảnh báo ở khách mặc định, chỉ xoá dấu vết của khách đó.
        let (status, _) = form(&app, "/oauth/token", &refreshing(&used, &client_id)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(reuse_payloads(&services.tenant).await.len(), 1);
        assert!(reuse_payloads(&other).await.is_empty());
        assert!(traces(&services.tenant).await.is_empty());
        assert_eq!(traces(&other).await.len(), 2);

        // Khách mặc định không còn dấu vết; bản ở khách khác không làm token khớp.
        let (status, _) = form(&app, "/oauth/token", &refreshing(&used, &client_id)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(reuse_payloads(&services.tenant).await.len(), 1);
        assert_eq!(traces(&other).await.len(), 2);
    })
    .await
    .unwrap();
}

/// Grant bị thu hồi vì chính refresh token bị dùng lại: thư đã đi kèm lần đó, không giữ dấu vết (không cảnh báo lần
/// hai). Job dọn xoá dấu vết hết hạn, giữ dấu vết còn hạn.
#[tokio::test]
async fn khong_giu_dau_vet_khi_thu_hoi_vi_dung_lai_va_job_don_xoa_dau_vet_het_han() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        let (client_id, used, _) = rotated(&app, &session).await;
        let (status, _) = form(&app, "/oauth/token", &refreshing(&used, &client_id)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(traces(&services.tenant).await.is_empty());

        rotated(&app, &session).await;
        rotated(&app, &session).await;
        let (status, _, revoked) = call(&app, "DELETE", "/me/sessions", Some(&session), None).await;
        assert_eq!(status, StatusCode::OK, "{revoked}");
        let kept = traces(&services.tenant).await;
        assert_eq!(kept.len(), 4, "{kept:?}");
        // Hai dấu vết (của một grant) đã quá hạn.
        let stale = kept[0].grant_id;
        let write = services.tenant.db().begin_write().await.unwrap();
        write
            .update::<RevokedTokenRow>()
            .set(RevokedTokenRow::EXPIRES_AT, Timestamp::now() - Duration::from_secs(1))
            .filter(RevokedTokenRow::GRANT_ID.eq(stale))
            .exec()
            .await
            .unwrap();
        write.commit().await.unwrap();

        let context = JobContext::for_database(
            services.database.clone(),
            crate::cleanup::KIND,
            Value::Null,
            1,
        )
        .declared_by(&crate::testing::manifest());
        crate::cleanup::Cleanup { signups: None }.run(&context).await.unwrap();
        let left = traces(&services.tenant).await;
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(left.iter().all(|trace| trace.grant_id != stale));
    })
    .await
    .unwrap();
}

/// Người dùng thu hồi đúng lúc kẻ gian gửi lại token đã dùng, và lần thu hồi commit trước câu thu hồi của lượt gửi lại
/// (lượt gửi lại đã đọc dòng token trước đó): vẫn đúng một cảnh báo `already_revoked`. Dựng lại thứ tự đó bằng cách
/// trả dòng token đã đọc về bảng sau khi thu hồi.
#[tokio::test]
async fn thu_hoi_dung_luc_gui_lai_van_canh_bao() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        let (client_id, used, _) = rotated(&app, &session).await;
        let digest = crate::oauth::token_digest(&used);
        let stale = services
            .tenant
            .db()
            .read_latest()
            .find::<TokenRow>()
            .filter(TokenRow::TOKEN_HASH.eq(digest))
            .one()
            .await
            .unwrap()
            .unwrap();
        revoke_own(&app, &session).await;
        let write = services.tenant.db().begin_write().await.unwrap();
        write.insert(stale).exec().await.unwrap();
        write.commit().await.unwrap();

        let (status, _) = form(&app, "/oauth/token", &refreshing(&used, &client_id)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let events = reuse_payloads(&services.tenant).await;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["after"]["already_revoked"], true);
        assert!(traces(&services.tenant).await.is_empty());
    })
    .await
    .unwrap();
}

/// Người dùng thu hồi trong lúc client đang làm mới (đồng thời, nhiều lượt): dấu vết của refresh token gửi tới ghi "đã
/// dùng" đúng khi client nhận được cặp mới — client không nhận gì thì gửi lại token đó không bị cảnh báo; nhận được thì
/// token cũ là đã xoay vòng và token mới cũng có dấu vết.
#[tokio::test]
async fn thu_hoi_dong_thoi_voi_lam_moi_dau_vet_khop_ket_qua() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        for _ in 0..4 {
            let (client_id, tokens) = connected(&app, &session).await;
            let refresh = tokens["refresh_token"].as_str().unwrap().to_owned();
            let (status, _, grants) =
                call(&app, "GET", "/me/oauth-grants", Some(&session), None).await;
            assert_eq!(status, StatusCode::OK);
            let grant = grants["data"][0]["id"].as_str().unwrap().to_owned();
            let path = format!("/me/oauth-grants/{grant}");
            let pairs = refreshing(&refresh, &client_id);
            let ((status, renewed), (revoked, _, _)) = tokio::join!(
                form(&app, "/oauth/token", &pairs),
                call(&app, "DELETE", &path, Some(&session), None),
            );
            assert_eq!(revoked, StatusCode::OK);
            let grant: uuid::Uuid = grant.parse().unwrap();
            let kept: Vec<RevokedTokenRow> = traces(&services.tenant)
                .await
                .into_iter()
                .filter(|trace| trace.grant_id == grant)
                .collect();
            let old = crate::oauth::token_digest(&refresh);
            let old_trace = kept.iter().find(|trace| trace.token_hash == old).unwrap();
            if status == StatusCode::OK {
                assert!(old_trace.used, "client nhận cặp mới: token cũ đã xoay vòng");
                let newest = crate::oauth::token_digest(renewed["refresh_token"].as_str().unwrap());
                assert!(kept.iter().any(|trace| trace.token_hash == newest && !trace.used));
            } else {
                assert!(!old_trace.used, "client không nhận gì: token vẫn là mới nhất ({renewed})");
                assert_eq!(kept.len(), 1);
                // Client thử lại: không cảnh báo.
                let before = reuse_payloads(&services.tenant).await.len();
                assert_eq!(form(&app, "/oauth/token", &pairs).await.0, StatusCode::BAD_REQUEST);
                assert_eq!(reuse_payloads(&services.tenant).await.len(), before);
            }
        }
        assert!(reuse_payloads(&services.tenant).await.is_empty());
    })
    .await
    .unwrap();
}

/// Thu hồi commit trong lúc lần làm mới đang chờ grant: client không nhận gì, dấu vết ghi "chưa dùng", gửi lại không cảnh báo.
#[tokio::test]
async fn thu_hoi_xong_truoc_thi_token_gui_toi_chua_bi_danh_dau() {
    TestDatabase::run(async |test| {
        let (app, session, services) = oauth_services(test, |builder| builder).await;
        let tenant = &services.tenant;
        let (client_id, tokens) = connected(&app, &session).await;
        let pairs = refreshing(tokens["refresh_token"].as_str().unwrap(), &client_id);
        let read = tenant.db().read_latest();
        let grant = read.find::<GrantRow>().one().await.unwrap().unwrap().id;
        let outbox = autoxide_kernel::event::Outbox::standalone("auth", crate::events::all());
        let write = tenant.db().begin_write().await.unwrap();
        let revoked = crate::oauth::grants::revoke_in(
            &write,
            tenant,
            &outbox,
            Actor::system(),
            grant,
            "test",
        );
        assert!(revoked.await.unwrap());
        let commit = async { write.commit().await.unwrap() };
        let refresh = form(&app, "/oauth/token", &pairs);
        let (status, answer) = test.while_held(app.database(), refresh, commit).await.unwrap();
        assert_eq!((status, &answer["error"]), (StatusCode::BAD_REQUEST, &json!("invalid_grant")));
        let kept = traces(tenant).await;
        assert_eq!(kept.iter().map(|trace| trace.used).collect::<Vec<_>>(), [false]);
        assert_eq!(form(&app, "/oauth/token", &pairs).await.0, StatusCode::BAD_REQUEST);
        assert!(reuse_payloads(tenant).await.is_empty());
    })
    .await
    .unwrap();
}
