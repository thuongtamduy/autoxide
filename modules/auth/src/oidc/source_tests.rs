//! Nhà cung cấp đổi trong lúc một lượt đang chờ nơi phát cũ trả lời: kết quả của nơi cũ không thêm liên kết, không mở phiên.
//! Gọi thẳng từng bước với bản nhà cung cấp đọc trước lần đổi. Cả SQLite và Postgres.

use autoxide_kernel::access::Principal;
use autoxide_kernel::event::Actor;
use autoxide_testkit::TestDatabase;
use uuid::Uuid;

use super::OidcService;
use super::identity::{self, External};
use super::provider::{NewProvider, Provider, ProviderChanges};
use super::source::Source;
use super::unlink_tests::service;
use crate::testing::Services;
use crate::user::NewUser;

const OLD: &str = "https://id.example.com";
const NEW: &str = "https://login.example.org";

struct Setup {
    services: Services,
    oidc: OidcService,
    boss: Principal,
    ada: Uuid,
    before: Provider,
}

fn external(subject: &str) -> External {
    External {
        subject: subject.to_owned(),
        email: Some("ada@example.com".to_owned()),
        email_verified: true,
        name: None,
    }
}

/// Nhà cung cấp `idp` do `boss` cấu hình, tài khoản `ada`.
async fn setup(test: &TestDatabase) -> Setup {
    let services = crate::testing::services(test).await;
    let oidc = service(&services);
    let mut ids = Vec::new();
    for name in ["ada", "boss"] {
        let input =
            NewUser { email: format!("{name}@example.com"), name: name.to_owned(), password: None };
        ids.push(services.users.create(&services.tenant, Actor::system(), input).await.unwrap().id);
    }
    let ada = ids[0];
    crate::user::entity_for_tests::verify_email(&services.tenant, ada).await;
    let boss = Principal::with_all_permissions(ids[1]).in_tenant(services.tenant.id());
    let input = NewProvider {
        slug: "idp".to_owned(),
        kind: "oidc".to_owned(),
        name: "ID".to_owned(),
        issuer: Some(OLD.to_owned()),
        client_id: "client".to_owned(),
        client_secret: None,
        scopes: None,
        redirect_uris: vec!["https://app.example.com/callback".to_owned()],
        allowed_email_domains: None,
        allow_signup: false,
        realm: autoxide_kernel::access::Realm::Staff,
        default_org_id: None,
        default_role_id: None,
        enabled: true,
    };
    let made = oidc.providers.create(&services.tenant, &boss, &oidc.client, input).await.unwrap();
    let before = oidc.providers.get(&services.tenant, made.id).await.unwrap();
    Setup { services, oidc, boss, ada, before }
}

impl Setup {
    async fn change(&self, changes: ProviderChanges) -> Option<u64> {
        let Setup { services, oidc, boss, before, .. } = self;
        let changed = oidc
            .providers
            .update(&services.tenant, boss, &oidc.client, before.id, None, changes)
            .await;
        changed.unwrap().removed_links
    }

    async fn move_to(&self, issuer: &str) -> Option<u64> {
        let issuer = Some(Some(issuer.to_owned()));
        self.change(ProviderChanges { issuer, ..Default::default() }).await
    }

    /// Bản nhà cung cấp đang lưu.
    async fn now(&self) -> Provider {
        self.oidc.providers.get(&self.services.tenant, self.before.id).await.unwrap()
    }

    async fn link(&self, provider: &Provider, subject: &str) -> Result<(), String> {
        let (tenant, external) = (&self.services.tenant, external(subject));
        let ada = self.services.users.get_latest(tenant, self.ada).await.unwrap().unwrap();
        let linked = self.oidc.link_by_email(tenant, &ada, provider, &external).await;
        linked.map(|_| ()).map_err(|error| error.code().to_owned())
    }

    async fn sign_in(&self, source: Source, subject: &str) -> Result<(), String> {
        let sessions = &self.services.sessions;
        let tenant = &self.services.tenant;
        let opened = sessions.login_with_identity(tenant, self.ada, source, subject, None).await;
        opened.map(|_| ()).map_err(|error| error.code().to_owned())
    }

    async fn links(&self) -> usize {
        identity::for_user(&self.services.tenant, self.ada).await.unwrap().len()
    }
}

#[tokio::test]
async fn ket_qua_cua_noi_phat_cu_khong_them_lien_ket() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let invalid = Err("auth.oidc_state_invalid".to_owned());
        assert_eq!(setup.move_to(NEW).await, Some(0));
        assert_eq!(setup.link(&setup.before, "s-1").await, invalid);
        assert_eq!(setup.links().await, 0);
        // Về lại nơi phát cũ thì lượt mở sau đó dùng được; đổi điều khác, tắt hay xoá nhà cung cấp giữa chừng thì không.
        assert_eq!(setup.move_to(OLD).await, Some(0));
        assert_eq!(setup.link(&setup.before, "s-1").await, invalid);
        let back = setup.now().await;
        assert_eq!(setup.link(&back, "s-1").await, Ok(()));
        let domains = Some(Some(vec!["example.com".to_owned()]));
        let narrower = ProviderChanges { allowed_email_domains: domains, ..Default::default() };
        assert_eq!(setup.change(narrower).await, None);
        assert_eq!(setup.link(&back, "s-2").await, invalid);
        let off = ProviderChanges { enabled: Some(false), ..Default::default() };
        assert_eq!(setup.change(off).await, None);
        assert_eq!(setup.link(&back, "s-2").await, invalid);
        let Setup { services, oidc, boss, before, .. } = &setup;
        oidc.providers.delete(&services.tenant, boss, before.id, None).await.unwrap();
        assert_eq!(setup.link(&setup.before, "s-3").await, invalid);
        assert_eq!(setup.links().await, 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ket_qua_cua_noi_phat_khac_khong_mo_phien() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        setup.link(&setup.before, "s-1").await.unwrap();
        let here = Source::of(&setup.before);
        for other in [
            Source { issuer: Some(NEW.to_owned()), ..here.clone() },
            Source { client_id: "another".to_owned(), ..here.clone() },
            Source { issuer: None, ..here.clone() },
        ] {
            let tenant = &setup.services.tenant;
            assert!(identity::find(tenant, &other, "s-1").await.unwrap().is_none());
            let refused = Err("auth.invalid_credentials".to_owned());
            assert_eq!(setup.sign_in(other, "s-1").await, refused);
        }
        assert_eq!(setup.sign_in(here, "s-1").await, Ok(()));
    })
    .await
    .unwrap();
}

/// Đổi nơi phát và thêm liên kết theo nơi cũ cùng lúc: thứ tự nào thì cuối cùng cũng không còn liên kết của nơi cũ.
#[tokio::test]
async fn doi_noi_phat_va_them_lien_ket_cung_luc() {
    TestDatabase::run(async |test| {
        let mut setup = setup(test).await;
        for round in 0..6 {
            let subject = format!("s-{round}");
            let next = if round % 2 == 0 { NEW } else { OLD };
            let (_, linked) =
                tokio::join!(setup.move_to(next), setup.link(&setup.before, &subject));
            assert!(linked.is_ok() || linked == Err("auth.oidc_state_invalid".to_owned()));
            assert_eq!(setup.links().await, 0, "{linked:?}");
            setup.before = setup.now().await;
        }
    })
    .await
    .unwrap();
}

/// Người cấu hình bị khoá hết cửa vào trong lúc một lượt đang chờ: lượt đó không tự liên kết theo quyền của họ nữa.
#[tokio::test]
async fn nguoi_cau_hinh_bi_khoa_giua_chung_thi_khong_tu_lien_ket() {
    TestDatabase::run(async |test| {
        let setup = setup(test).await;
        let users = &setup.services.users;
        let (tenant, boss) = (&setup.services.tenant, setup.boss.user_id());
        let transaction = tenant.db().begin_write().await.unwrap();
        users.lock_out_in(tenant, &transaction, Actor::system(), boss, false).await.unwrap();
        transaction.commit().await.unwrap();
        let invalid = Err("auth.oidc_state_invalid".to_owned());
        assert_eq!(setup.link(&setup.before, "s-1").await, invalid);
        assert_eq!(setup.links().await, 0);
    })
    .await
    .unwrap();
}

/// Lưu nhà cung cấp và khoá tài khoản người lưu cùng lúc: thứ tự nào thì họ cũng không còn là người cấu hình.
#[tokio::test]
async fn luu_nha_cung_cap_va_khoa_nguoi_luu_cung_luc() {
    TestDatabase::run(async |test| {
        let mut setup = setup(test).await;
        let tenant = setup.services.tenant.clone();
        for round in 0..4 {
            let input = NewUser {
                email: format!("saver-{round}@example.com"),
                name: "Saver".to_owned(),
                password: None,
            };
            let saver = setup.services.users.create(&tenant, Actor::system(), input).await.unwrap();
            // Phiên thật: khoá hết cửa vào kết thúc nó.
            let session = setup.services.sessions.login_with_link(&tenant, saver.id, None, None);
            let crate::session::LoginOutcome::Tokens(tokens) = session.await.unwrap() else {
                panic!("no second factor here");
            };
            setup.boss = Principal::with_all_permissions(saver.id)
                .in_tenant(tenant.id())
                .with_session(tokens.session_id);
            let rename = ProviderChanges { name: Some(format!("N{round}")), ..Default::default() };
            let saved = setup.oidc.providers.update(
                &tenant,
                &setup.boss,
                &setup.oidc.client,
                setup.before.id,
                None,
                rename,
            );
            let locked = async {
                let transaction = tenant.db().begin_write().await.unwrap();
                let users = &setup.services.users;
                users
                    .lock_out_in(&tenant, &transaction, Actor::system(), saver.id, false)
                    .await
                    .unwrap();
                transaction.commit().await.unwrap();
            };
            let (saved, ()) = tokio::join!(saved, locked);
            if let Err(error) = &saved {
                assert_eq!(error.code(), "auth.session_ended");
            }
            assert_ne!(setup.now().await.configured_by, Some(saver.id));
        }
    })
    .await
    .unwrap();
}
