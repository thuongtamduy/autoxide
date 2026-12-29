//! Từng tình huống cụ thể của [`super`]: rào của key, hạ agent về nhánh, đổi lối giữ quyền, nhân sự nền tảng.

use super::*;

async fn tree(app: &TestApp) {
    let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
    OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
    for id in [71, 72] {
        OrgTree::insert(&write, DEFAULT_TENANT, unit(id), root(), 8).await.unwrap();
    }
    write.commit().await.unwrap();
}

fn holds(user: u128, permission: &Permission, org: OrgId, scope: Scope) -> Principal {
    Principal::with_grants(
        Uuid::from_u128(user),
        [(permission.name().to_owned(), Grant::new(org, scope))],
    )
}

/// Rào nút của key lúc xin vẫn áp khi lệnh chạy, dù key vừa được bỏ rào.
#[tokio::test]
async fn rao_cua_key_luc_xin_con_ap_khi_chay() {
    TestDatabase::run(async |test| {
        let id = Uuid::from_u128;
        let both = |user, org| {
            let grants =
                [KEEP, OPEN].map(|p| (p.name().to_owned(), Grant::new(org, Scope::Tenant)));
            Principal::with_grants(id(user), grants)
        };
        let app = TestApp::builder(test)
            .principal("robot", keyed(both(9, root()), None, ActorKind::Agent))
            .principal("branch", both(1, unit(71)))
            .principal("boss", Principal::with_all_permissions(id(2)))
            .module(Vault)
            .build()
            .await
            .unwrap();
        tree(&app).await;
        let path = format!("/api/v1/vault/k/kroot/{}/-", root().as_uuid());
        for (owner, who) in
            [(both(9, root()), "branch"), (Principal::with_all_permissions(id(9)), "boss")]
        {
            app.users().set("robot", keyed(owner.clone(), Some(unit(71)), ActorKind::Agent));
            let ask = app.post(&path).token("robot").send().await.unwrap();
            let id = ask.json()["data"]["id"].as_str().unwrap().to_owned();
            let approve = format!("/api/v1/kernel/approvals/{id}/approve");
            let approved = app.post(&approve).token(who).send().await.unwrap();
            assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
            app.users().set("robot", keyed(owner, None, ActorKind::Agent));
            let ran = app.post(&path).token("robot").header("Autoxide-Approval", &id).send().await;
            let ran = ran.unwrap();
            assert_eq!(ran.status_code(), StatusCode::FORBIDDEN, "{who}: {}", ran.text());
        }
    })
    .await
    .unwrap();
}

/// Agent ở gốc nên người ở nhánh không duyệt được; hạ agent về nhánh rồi agent gửi lại lệnh.
#[tokio::test]
async fn ha_agent_ve_nhanh_thi_yeu_cau_cu_van_doi_nguoi_o_goc() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .principal(
                "robot",
                keyed(holds(9, &OPEN, root(), Scope::Tenant), None, ActorKind::Agent),
            )
            .principal("branch", holds(1, &OPEN, unit(71), Scope::Tenant))
            .principal("chief", holds(2, &OPEN, root(), Scope::Tenant))
            .module(Vault)
            .build()
            .await
            .unwrap();
        tree(&app).await;
        let path = format!("/api/v1/vault/o/ow/{}/-", unit(71).as_uuid());
        let ask = async || {
            app.post(&path).token("robot").send().await.unwrap().json()["data"]["id"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let approve = async |id: &str| {
            app.post(&format!("/api/v1/kernel/approvals/{id}/approve"))
                .token("branch")
                .send()
                .await
                .unwrap()
        };
        let first = ask().await;
        assert_eq!(approve(&first).await.status_code(), StatusCode::FORBIDDEN);
        app.users()
            .set("robot", keyed(holds(9, &OPEN, unit(71), Scope::Tenant), None, ActorKind::Agent));
        // Vẫn là yêu cầu cũ, mang quyền lúc xin: người ở nhánh chưa quyết được. Người ở gốc từ chối nó thì lần xin sau là yêu cầu
        // mới, mang quyền bây giờ.
        assert_eq!(ask().await, first);
        assert_eq!(approve(&first).await.status_code(), StatusCode::FORBIDDEN);
        let reject = format!("/api/v1/kernel/approvals/{first}/reject");
        let reason = serde_json::json!({"reason": "Asked again with less"});
        let rejected = app.post(&reject).token("chief").json(reason).send().await.unwrap();
        assert_eq!(rejected.status_code(), StatusCode::OK, "{}", rejected.text());
        let second = ask().await;
        assert_ne!(first, second);
        let answer = approve(&second).await;
        assert_eq!(answer.status_code(), StatusCode::OK, "{}", answer.text());
    })
    .await
    .unwrap();
}

/// Cả hai lần xét người đó đều với tới MỌI đơn vị; việc chạy sau phải còn với tới mọi đơn vị.
#[tokio::test]
async fn hai_lan_cung_phu_ca_cay_thi_phan_chung_phu_ca_cay() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Vault).build().await.unwrap();
        let t = app.default_tenant();
        tree(&app).await;
        let catalog = PermissionCatalog::new(vec![("vault", vec![KEEP, OPEN])]).unwrap();
        let (branch, top) =
            (holds(9, &OPEN, unit(71), Scope::Tenant), holds(9, &OPEN, root(), Scope::Subtree));
        let mut lost = Vec::new();
        for (now, then) in [(&branch, &top), (&top, &branch)] {
            let both = now.clone().bounded_by(&t, then, &catalog).await.unwrap();
            for target in [("ow", unit(71), "-"), ("ow", unit(72), "-"), ("ow", root(), "-")] {
                assert!(can(now, &t, &target).await && can(then, &t, &target).await);
                if !can(&both, &t, &target).await {
                    lost.push(format!(
                        "{target:?}: nay {} xưa {} chung {}",
                        show(now),
                        show(then),
                        show(&both)
                    ));
                }
            }
        }
        assert!(lost.is_empty(), "{lost:#?}");
    })
    .await
    .unwrap();
}

/// Loại bản ghi không có chủ: `own` ở gốc chỉ với tới gốc; phần chung không được mở ra nhánh.
#[tokio::test]
async fn own_o_goc_khong_mo_ra_nhanh() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .principal(
                "robot",
                keyed(holds(9, &OPEN, unit(71), Scope::Tenant), None, ActorKind::Agent),
            )
            .principal("chief", holds(1, &OPEN, root(), Scope::Tenant))
            .module(Vault)
            .build()
            .await
            .unwrap();
        let t = app.default_tenant();
        tree(&app).await;
        let target = ("ow", unit(71), "-");
        let path = format!("/api/v1/vault/o/ow/{}/-", unit(71).as_uuid());
        let id = app.post(&path).token("robot").send().await.unwrap().json()["data"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            app.post(&format!("/api/v1/kernel/approvals/{id}/approve"))
                .token("chief")
                .send()
                .await
                .unwrap()
                .status_code(),
            StatusCode::OK
        );
        // Chủ agent bị hạ còn `own` ở gốc: chính họ không ghi được bản ghi của nhánh 71.
        let less = holds(9, &OPEN, root(), Scope::Own);
        assert!(!can(&less, &t, &target).await);
        app.users().set("robot", keyed(less, None, ActorKind::Agent));
        let ran =
            app.post(&path).token("robot").header("Autoxide-Approval", &id).send().await.unwrap();
        assert_eq!(
            ran.status_code(),
            StatusCode::FORBIDDEN,
            "chạy vượt quyền hiện tại: {}",
            ran.text()
        );
    })
    .await
    .unwrap();
}

/// Nhân sự nền tảng (grant ở gốc khách nền tảng) vào khách khác bằng key agent; người của khách và nhân sự khác duyệt.
#[tokio::test]
async fn nhan_su_nen_tang_vao_khach_khac() {
    TestDatabase::run(async |test| {
        let all = |user: u128, org: OrgId, scope: Scope| {
            Principal::with_grants(
                Uuid::from_u128(user),
                [
                    (KEEP.name(), Scope::Tenant),
                    (OPEN.name(), scope),
                    ("kernel.tenants.operate", Scope::Tenant),
                ]
                .map(|(p, s)| (p.to_owned(), Grant::new(org, s))),
            )
        };
        let app = TestApp::builder(test)
            .multi_tenant()
            .tenant("shop")
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0")
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE", "0")
            .principal("robot", keyed(all(9, root(), Scope::Tenant), None, ActorKind::Agent))
            .principal("staff", all(5, root(), Scope::Tenant))
            .principal("staff-branch", all(6, unit(71), Scope::Tenant))
            .user_in("shop", "chief", 1, &["vault.keep", "vault.open"])
            .module(Vault)
            .build()
            .await
            .unwrap();
        tree(&app).await;
        let shop = app.tenant("shop").await.unwrap();
        let top = root_of(shop.id());
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, shop.id()).await.unwrap();
        OrgTree::insert(&write, shop.id(), unit(81), top, 8).await.unwrap();
        write.commit().await.unwrap();
        let at = |org: OrgId, scope: Scope| {
            Principal::with_grants(
                Uuid::from_u128(2),
                [KEEP, OPEN].map(|p| (p.name().to_owned(), Grant::new(org, scope))),
            )
            .in_tenant(shop.id())
        };
        app.users().set("tree", at(top, Scope::Subtree));
        app.users().set(
            "branch",
            Principal::with_grants(
                Uuid::from_u128(3),
                [KEEP, OPEN].map(|p| (p.name().to_owned(), Grant::new(unit(81), Scope::Tenant))),
            )
            .in_tenant(shop.id()),
        );
        let mut round = 0;
        let mut out = Vec::new();
        for (family, what, org) in [
            ("k", "kroot", top),
            ("k", "kany", top),
            ("o", "oroot", top),
            ("o", "ow", unit(81)),
            ("b", "broot", top),
            ("b", "brw", unit(81)),
        ] {
            for who in ["chief", "tree", "staff", "branch", "staff-branch"] {
                round += 1;
                let path = format!("/api/v1/vault/{family}/{what}/{}/-_{round}", org.as_uuid());
                let ask = app
                    .post(&path)
                    .token("robot")
                    .header("autoxide-tenant", "shop")
                    .send()
                    .await
                    .unwrap();
                assert_eq!(ask.status_code(), StatusCode::ACCEPTED, "{}", ask.text());
                let id = ask.json()["data"]["id"].as_str().unwrap().to_owned();
                let approved = app
                    .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
                    .token(who)
                    .header("autoxide-tenant", "shop")
                    .send()
                    .await
                    .unwrap();
                let alone = app
                    .post(&path)
                    .token(who)
                    .header("autoxide-tenant", "shop")
                    .send()
                    .await
                    .unwrap();
                let ran = app
                    .post(&path)
                    .token("robot")
                    .header("autoxide-tenant", "shop")
                    .header("Autoxide-Approval", &id)
                    .send()
                    .await
                    .unwrap();
                let line = format!(
                    "{family}/{what} {who}: duyệt {} ({}), tự làm {} , chạy {}",
                    approved.status_code(),
                    approved.json()["code"],
                    alone.status_code(),
                    ran.status_code()
                );
                let bad = (ran.status_code() == StatusCode::OK
                    && alone.status_code() != StatusCode::OK)
                    || (["chief", "tree", "staff"].contains(&who)
                        && ran.status_code() != StatusCode::OK);
                if bad {
                    out.push(line);
                }
            }
        }
        assert!(out.is_empty(), "{out:#?}");
    })
    .await
    .unwrap();
}

/// Lệnh đòi thêm permission mà endpoint không khai: người duyệt không có nó thì lệnh không chạy, câu trả lời nói rõ là người
/// duyệt thiếu; người có đủ duyệt thì chạy.
#[tokio::test]
async fn nguoi_duyet_thieu_thu_endpoint_khong_khai() {
    TestDatabase::run(async |test| {
        let id = Uuid::from_u128;
        let all = |user| {
            let grants =
                [KEEP, OPEN].map(|p| (p.name().to_owned(), Grant::new(root(), Scope::Tenant)));
            Principal::with_grants(id(user), grants)
        };
        let app = TestApp::builder(test)
            .principal("robot", keyed(all(9), None, ActorKind::Agent))
            .principal("few", holds(1, &KEEP, root(), Scope::Tenant))
            .principal("both", all(2))
            // Giữ `vault.open` ở nhánh: chỉ thua agent ở chỗ không giữ ở gốc.
            .principal(
                "branch",
                Principal::with_grants(
                    id(3),
                    [(KEEP, root()), (OPEN, unit(71))]
                        .map(|(p, org)| (p.name().to_owned(), Grant::new(org, Scope::Tenant))),
                ),
            )
            .module(Vault)
            .build()
            .await
            .unwrap();
        tree(&app).await;
        let mut answers = Vec::new();
        for (who, what) in [("few", "kow"), ("branch", "koroot"), ("both", "kow")] {
            let path = format!("/api/v1/vault/k/{what}/{}/-", unit(71).as_uuid());
            let ask = app.post(&path).token("robot").send().await.unwrap();
            let id = ask.json()["data"]["id"].as_str().unwrap().to_owned();
            let approve = format!("/api/v1/kernel/approvals/{id}/approve");
            let approved = app.post(&approve).token(who).send().await.unwrap();
            assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
            let ran = app
                .post(&path)
                .token("robot")
                .header("Autoxide-Approval", &id)
                .send()
                .await
                .unwrap();
            answers.push((ran.status_code(), ran.json()));
        }
        for (answer, reason) in answers.iter().zip(["permission_denied", "org_out_of_scope"]) {
            assert_eq!(answer.0, StatusCode::FORBIDDEN);
            assert_eq!(answer.1["code"], "kernel.approval_beyond_approver", "{}", answer.1);
            assert!(answer.1["detail"].as_str().unwrap().contains(reason), "{}", answer.1);
        }
        assert_eq!(answers[2].0, StatusCode::OK, "{}", answers[2].1);
    })
    .await
    .unwrap();
}

/// Agent chỉ với tới bản ghi của chủ nó (`own`), người duyệt phủ cả cây bằng `subtree` hay nhiều nhánh ghép lại: lệnh chạy.
#[tokio::test]
async fn nguoi_phu_ca_cay_duyet_lenh_own() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .principal(
                "robot",
                keyed(holds(9, &OPEN, unit(71), Scope::Own), None, ActorKind::Agent),
            )
            .principal("chief", holds(1, &OPEN, root(), Scope::Subtree))
            .principal(
                "parts",
                Principal::with_grants(
                    Uuid::from_u128(2),
                    [(root(), Scope::Unit), (unit(71), Scope::Subtree), (unit(72), Scope::Subtree)]
                        .map(|(org, scope)| (OPEN.name().to_owned(), Grant::new(org, scope))),
                ),
            )
            .module(Vault)
            .build()
            .await
            .unwrap();
        tree(&app).await;
        app.users().set("branch", holds(3, &OPEN, unit(71), Scope::Subtree));
        let own = |org| holds(9, &OPEN, org, Scope::Own);
        for (who, owner, fence, expected) in [
            ("chief", "9", None, StatusCode::OK),
            ("parts", "9", None, StatusCode::OK),
            ("chief", "1", None, StatusCode::FORBIDDEN),
            // Key gắn nhánh 71: phủ nhánh đó là đủ.
            ("branch", "9", Some(unit(71)), StatusCode::OK),
        ] {
            let org = fence.map_or(unit(71), |_| root());
            app.users().set("robot", keyed(own(org), fence, ActorKind::Agent));
            let path = format!("/api/v1/vault/o/ow/{}/{owner}_{who}", unit(71).as_uuid());
            let ask = app.post(&path).token("robot").send().await.unwrap();
            let id = ask.json()["data"]["id"].as_str().unwrap().to_owned();
            let approve = format!("/api/v1/kernel/approvals/{id}/approve");
            let approved = app.post(&approve).token(who).send().await.unwrap();
            assert_eq!(approved.status_code(), StatusCode::OK, "{}", approved.text());
            let ran = app
                .post(&path)
                .token("robot")
                .header("Autoxide-Approval", &id)
                .send()
                .await
                .unwrap();
            assert_eq!(ran.status_code(), expected, "{who} {owner}: {}", ran.text());
        }
    })
    .await
    .unwrap();
}

/// `own` của người khác không thành "bản ghi của mình", và phần bị cắt khỏi gốc vẫn ở ngoài gốc sau khi chụp lại.
#[tokio::test]
async fn phan_chung_voi_nguoi_khac() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Vault).build().await.unwrap();
        let t = app.default_tenant();
        tree(&app).await;
        let catalog = PermissionCatalog::new(vec![("vault", vec![KEEP, OPEN])]).unwrap();
        let wide = holds(9, &OPEN, root(), Scope::Tenant);
        let other = holds(1, &OPEN, unit(71), Scope::Own);
        let both = wide.clone().bounded_by(&t, &other, &catalog).await.unwrap();
        assert!(!can(&other, &t, &("ow", unit(71), "9")).await);
        assert!(!can(&both, &t, &("ow", unit(71), "9")).await, "{}", show(&both));
        let every = Principal::with_all_permissions(Uuid::from_u128(9));
        let both = every.bounded_by(&t, &other, &catalog).await.unwrap();
        assert!(!can(&both, &t, &("ow", unit(71), "9")).await, "{}", show(&both));

        let low = holds(9, &KEEP, unit(71), Scope::Tenant);
        let cut =
            holds(9, &KEEP, root(), Scope::Tenant).bounded_by(&t, &low, &catalog).await.unwrap();
        assert!(cut.require(&KEEP).is_ok() && cut.require_at_root(&KEEP).is_err());
        assert!(cut.snapshot().restore().require_at_root(&KEEP).is_err());
    })
    .await
    .unwrap();
}
