//! Câu trả lời cho tài khoản ngoài nhánh: như nhau với mọi ID, nêu đúng permission, không lộ tên trong yêu cầu duyệt.

use super::*;

/// Key chỉ có permission của chính endpoint: lời từ chối vẫn là ngoài phạm vi và nêu đúng permission đó, không bảo xin thêm
/// `auth.users.read`.
#[tokio::test]
async fn doc_ngoai_nhanh_neu_dung_permission() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let (person, robot) = (shop.id("in-b"), shop.id("robot-b"));
        for (permission, path) in [
            ("auth.passkeys.read", format!("/users/{person}/passkeys")),
            ("auth.passkeys.manage", format!("/users/{person}/passkeys")),
            ("auth.identity_verifications.read", format!("/users/{person}/identity-verification")),
            ("auth.service_accounts.read", format!("/service-accounts/{robot}")),
            ("auth.service_accounts.read", format!("/service-accounts/{robot}/api-keys")),
            ("auth.users.read", format!("/users/{person}")),
        ] {
            let bound = shop.key(Some(shop.a), &[permission]).await;
            let (status, (), refused) = shop.send(&bound, "GET", &path, None).await;
            assert_eq!((status, refused["code"].as_str()), (OUTSIDE.0, Some(OUTSIDE.1)), "{path}");
            let detail = refused["detail"].as_str().unwrap();
            assert!(detail.contains(&format!("`{permission}`")), "{path}: {detail}");
        }
    })
    .await
    .unwrap();
}

/// Ghi lên tài khoản ngoài nhánh: một lời từ chối cho mọi trường hợp — người, tài khoản dịch vụ, người dùng cuối, ID không có
/// thật, phiên bản sai — nên key không dò được ID nào là ai.
#[tokio::test]
async fn ghi_len_tai_khoan_ngoai_nhanh_tra_loi_nhu_nhau() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let permissions = [
            "auth.users.manage",
            "auth.users.read",
            "auth.roles.manage",
            "auth.passkeys.manage",
            "auth.service_accounts.manage",
            "auth.identity_verifications.manage",
        ];
        let bound = shop.key(Some(shop.a), &permissions).await;
        // Một `ETag` đọc được nhưng của bản ghi khác.
        let path = format!("/users/{}", shop.id("in-a"));
        let (_, headers, _) = call(&shop.app, "GET", &path, Some(&shop.session), None).await;
        let stale = headers["etag"].to_owned();
        let mut targets: Vec<Uuid> = shop.ids(|account| !account.inside).into_iter().collect();
        targets.extend([shop.buyer, Uuid::now_v7()]);
        for id in targets {
            let none = json!({"role_ids": []});
            for (method, path, body) in [
                ("PATCH", format!("/users/{id}"), json!({"name": "X"})),
                ("DELETE", format!("/users/{id}"), Value::Null),
                ("DELETE", format!("/users/{id}/sessions"), Value::Null),
                ("DELETE", format!("/users/{id}/passkeys"), Value::Null),
                ("DELETE", format!("/users/{id}/phone"), Value::Null),
                ("PUT", format!("/users/{id}/phone"), json!({"phone": "+84901234567"})),
                ("DELETE", format!("/users/{id}/identity-verification"), Value::Null),
                ("PUT", format!("/users/{id}/roles"), none),
                ("PUT", format!("/users/{id}/memberships"), json!({"memberships": []})),
                ("PATCH", format!("/service-accounts/{id}"), json!({"name": "X"})),
                ("DELETE", format!("/service-accounts/{id}"), Value::Null),
            ] {
                let body = Some(body).filter(|body| !body.is_null());
                // Phiên bản sai không được trả lời khác (412) cho ID có thật.
                let headers = [("authorization", bound.as_str()), ("if-match", stale.as_str())];
                let (status, _, answer) =
                    call_with(&shop.app, method, &path, &headers, body.clone()).await;
                assert_eq!(answer["code"], STRONGER.1, "{status} {method} {path}: {answer}");
                shop.refuses(&bound, method, &path, body, STRONGER).await;
            }
            for (name, input) in [
                ("auth.update_user", json!({"id": id, "name": "X"})),
                ("auth.set_user_roles", json!({"user_id": id, "role_ids": []})),
                ("auth.set_memberships", json!({"user_id": id, "memberships": []})),
                ("auth.update_service_account", json!({"id": id, "name": "X"})),
                ("auth.remove_user_identity_verification", json!({"id": id})),
            ] {
                let answer = shop.tool(&bound, name, input).await;
                assert_eq!(answer.unwrap_err(), STRONGER.1, "{name}");
            }
        }
    })
    .await
    .unwrap();
}

/// Nhãn tên trong yêu cầu duyệt: agent gắn đơn vị tự nêu `user_id` nào cũng được, nên chỉ thấy tên người trong nhánh.
#[tokio::test]
async fn nhan_trong_yeu_cau_duyet_chi_neu_nguoi_trong_nhanh() {
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let agent = async |unit: Option<OrgId>| {
            let body = json!({
                "name": "agent", "kind": "agent", "current_password": PASSWORD,
                "org_id": unit.map(|unit| unit.as_uuid()),
                "permissions": [
                    "auth.service_accounts.manage", "auth.service_accounts.read", "auth.users.read",
                    "auth.end_users.read", "auth.read_personal",
                ],
            });
            let made = shop.allows(&shop.session, "POST", "/api-keys", Some(body)).await;
            format!("Bearer {}", made["data"]["key"].as_str().unwrap())
        };
        let (bound, wide) = (agent(Some(shop.a)).await, agent(None).await);
        let mut asked: Vec<Uuid> = shop.accounts.iter().map(|account| account.id).collect();
        asked.push(shop.buyer);
        let everyone: BTreeSet<Uuid> = asked.iter().copied().collect();
        asked.push(Uuid::now_v7());
        for (who, seen) in [(&bound, shop.ids(|account| account.inside)), (&wide, everyone)] {
            let body = json!({"name": "x", "user_ids": asked});
            let (status, (), made) = shop.send(who, "POST", "/service-accounts", Some(body)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{made}");
            let path = format!("/api/v1/kernel/approvals/{}", made["data"]["id"].as_str().unwrap());
            let shown =
                shop.app.get(&path).header("authorization", who).send().await.unwrap().json();
            let details = shown["data"]["details"]["fields"].as_array().unwrap();
            let field = details.iter().find(|field| field["labels"].is_object());
            let labels = field.unwrap_or_else(|| panic!("{shown}"))["labels"].as_object().unwrap();
            let named: BTreeSet<Uuid> = labels.keys().map(|id| id.parse().unwrap()).collect();
            assert_eq!(named, seen, "{shown}");
        }
    })
    .await
    .unwrap();
}

/// Tên tài khoản cho module khác hiện (`auth.user` trong sổ đối tượng, vd người làm trong nhật ký): key gắn đơn vị chỉ nhận
/// tên người trong nhánh của nó; ngoài nhánh vắng như ID không có thật. Phiên và key không gắn đơn vị: mọi tên.
#[tokio::test]
async fn ten_cho_module_khac_chi_nguoi_trong_nhanh() {
    use crate::resource::UserResolver;
    use autoxide_kernel::access::Principal;
    use autoxide_kernel::i18n::Language;
    use autoxide_kernel::resource::ResourceResolver as _;
    TestDatabase::run(async |test| {
        let shop = Shop::open(test).await;
        let tenant = &shop.services.tenant;
        let session = Principal::with_all_permissions(Uuid::now_v7()).in_tenant(tenant.id());
        let key = session.clone().via_api_key(Uuid::now_v7());
        let everyone = shop.ids(|_| true);
        let inside = shop.ids(|account| account.inside);
        let mut asked: Vec<String> = everyone.iter().map(ToString::to_string).collect();
        asked.extend([Uuid::now_v7().to_string(), "not-an-id".to_owned()]);
        for (caller, seen) in
            [(&session, &everyone), (&key, &everyone), (&key.clone().with_fence(shop.a), &inside)]
        {
            let found = UserResolver.resolve(tenant, caller, &asked, Language::En).await.unwrap();
            let ids: BTreeSet<Uuid> = found.keys().map(|id| id.parse().unwrap()).collect();
            assert_eq!(&ids, seen);
            assert_eq!(found[&shop.id("in-a").to_string()].title, "in-a");
        }
    })
    .await
    .unwrap();
}
