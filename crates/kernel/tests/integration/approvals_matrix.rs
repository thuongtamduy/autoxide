//! Lệnh của agent và phần chung hai lần quyền (`bounded_by`) trên tổ hợp grant sinh ngẫu nhiên từ hạt cố định. Phép xét độc lập với
//! cách cài đặt: người duyệt / mỗi bên tự gọi chính lệnh đó thì có được không.

use autoxide_kernel::access::{
    ActorKind, Grant, OrgTarget, Permission, Principal, Scope, ScopedPermission,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::Path;
use autoxide_kernel::http::endpoint;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::unstable::access::PermissionCatalog;
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use autoxide_testkit::http::StatusCode;
use autoxide_testkit::{TestApp, TestDatabase};
use uuid::Uuid;

mod cases;

const KEEP: Permission = Permission::new("vault.keep", "Keep the vault.");
const OPEN: Permission = ScopedPermission::new("vault.open", "Open boxes.").permission();

/// (đòi gì, nút, chủ) — `owner`: "-" loại không có chủ, "0" có cột chủ mà trống, số khác: chủ.
async fn act(
    p: &Principal,
    t: &TenantContext,
    what: &str,
    unit: Uuid,
    owner: &str,
) -> Result<(), Error> {
    let db = t.db().read_latest();
    let org = OrgId::from_uuid(unit);
    let owner = owner.split('_').next().unwrap();
    let target = match owner {
        "-" => OrgTarget::unowned(org),
        "0" => OrgTarget::owned(org, None),
        id => OrgTarget::owned(org, Some(Uuid::from_u128(id.parse().unwrap()))),
    };
    match what {
        "kroot" => p.require_at_root(&KEEP),
        "kany" => p.require(&KEEP),
        "kw" => p.require_write_at_unlocked(&db, &KEEP, target).await,
        "oroot" => p.require_at_root(&OPEN),
        "ow" => p.require_write_at_unlocked(&db, &OPEN, target).await,
        "or" => p.require_at(&db, &OPEN, target).await,
        "broot" => {
            p.require_at_root(&KEEP)?;
            p.require_at_root(&OPEN)
        }
        "bw" => {
            p.require(&KEEP)?;
            p.require_write_at_unlocked(&db, &OPEN, target).await
        }
        "brw" => {
            p.require_at_root(&KEEP)?;
            p.require_write_at_unlocked(&db, &OPEN, target).await
        }
        // Đòi thêm `vault.open` mà endpoint không khai: người duyệt chỉ có `vault.keep` thì lúc duyệt chưa ai biết.
        "kow" => {
            p.require(&KEEP)?;
            p.require_write_at_unlocked(&db, &OPEN, target).await
        }
        "koroot" => {
            p.require(&KEEP)?;
            p.require_at_root(&OPEN)
        }
        other => panic!("{other}"),
    }
}

/// Việc đòi thứ endpoint không khai.
const HIDDEN: [&str; 2] = ["kow", "koroot"];

/// Do it.
#[endpoint(post, path = "/k/{what}/{unit}/{owner}", permission = "vault.keep", approval = "agent",
    params(("what" = String, Path, description = "x"), ("unit" = Uuid, Path, description = "x"), ("owner" = String, Path, description = "x")),
    responses((status = 200, description = "Done.", body = String)))]
async fn k(
    p: Principal,
    t: TenantContext,
    Path((what, unit, owner)): Path<(String, Uuid, String)>,
) -> Result<String, Error> {
    act(&p, &t, &what, unit, &owner).await?;
    Ok("ok".to_owned())
}
/// Do it.
#[endpoint(post, path = "/o/{what}/{unit}/{owner}", permission = "vault.open", approval = "agent",
    params(("what" = String, Path, description = "x"), ("unit" = Uuid, Path, description = "x"), ("owner" = String, Path, description = "x")),
    responses((status = 200, description = "Done.", body = String)))]
async fn o(
    p: Principal,
    t: TenantContext,
    Path((what, unit, owner)): Path<(String, Uuid, String)>,
) -> Result<String, Error> {
    act(&p, &t, &what, unit, &owner).await?;
    Ok("ok".to_owned())
}
/// Do it.
#[endpoint(post, path = "/b/{what}/{unit}/{owner}", permission = ["vault.keep", "vault.open"], approval = "agent",
    params(("what" = String, Path, description = "x"), ("unit" = Uuid, Path, description = "x"), ("owner" = String, Path, description = "x")),
    responses((status = 200, description = "Done.", body = String)))]
async fn b(
    p: Principal,
    t: TenantContext,
    Path((what, unit, owner)): Path<(String, Uuid, String)>,
) -> Result<String, Error> {
    act(&p, &t, &what, unit, &owner).await?;
    Ok("ok".to_owned())
}

struct Vault;
impl Module for Vault {
    fn manifest(&self) -> Manifest {
        Manifest::new("vault", "").permissions([KEEP, OPEN])
    }
    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![k, o, b])
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 >> 11
    }
    fn of<T: Clone>(&mut self, list: &[T]) -> T {
        list[usize::try_from(self.next()).unwrap() % list.len()].clone()
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

fn root() -> OrgId {
    root_of(DEFAULT_TENANT)
}
fn unit(id: u128) -> OrgId {
    OrgId::from_uuid(Uuid::from_u128(id))
}
const UNITS: [u128; 5] = [71, 711, 712, 72, 721];
fn orgs() -> Vec<OrgId> {
    std::iter::once(root()).chain(UNITS.map(unit)).collect()
}

fn random(rng: &mut Rng, user: u128) -> Principal {
    let user = Uuid::from_u128(user);
    if rng.chance(4) {
        return Principal::with_all_permissions(user);
    }
    let mut grants = Vec::new();
    let orgs = orgs();
    for _ in 0..rng.of(&[0, 1, 1, 1, 2]) {
        let org = if rng.chance(35) { root() } else { rng.of(&orgs) };
        grants.push((KEEP.name().to_owned(), Grant::new(org, Scope::Tenant)));
    }
    for _ in 0..rng.of(&[0, 1, 1, 2, 2, 3]) {
        let org = if rng.chance(35) { root() } else { rng.of(&orgs) };
        let scope =
            rng.of(&[Scope::Own, Scope::Unit, Scope::Subtree, Scope::Subtree, Scope::Tenant]);
        grants.push((OPEN.name().to_owned(), Grant::new(org, scope)));
    }
    Principal::with_grants(user, grants)
}

const KEY: u128 = 10;
fn keyed(p: Principal, fence: Option<OrgId>, kind: ActorKind) -> Principal {
    let p = p.via_api_key(Uuid::from_u128(KEY)).with_actor_kind(kind);
    match fence {
        Some(org) => p.with_fence(org),
        None => p,
    }
}

fn all_targets(family: &str) -> Vec<(&'static str, OrgId, &'static str)> {
    let kinds: &[&'static str] = match family {
        "k" => &["kroot", "kany", "kw", "kow", "koroot"],
        "o" => &["oroot", "ow", "or"],
        _ => &["broot", "bw", "brw"],
    };
    let mut list = Vec::new();
    for what in kinds {
        for org in orgs() {
            for owner in ["-", "0", "9", "1"] {
                list.push((*what, org, owner));
            }
        }
    }
    list
}

fn has_own(p: &Principal) -> bool {
    p.grant_map().is_some_and(|map| map.values().flatten().any(|g| g.scope == Scope::Own))
}

fn apart(a: Option<OrgId>, b: Option<OrgId>) -> bool {
    let above = |org: OrgId| match org.as_uuid().as_u128() {
        711 | 712 => vec![org, unit(71), root()],
        721 => vec![org, unit(72), root()],
        _ => vec![org, root()],
    };
    a.zip(b).is_some_and(|(a, b)| !above(a).contains(&b) && !above(b).contains(&a))
}

async fn can(
    p: &Principal,
    t: &TenantContext,
    target: &(&'static str, OrgId, &'static str),
) -> bool {
    act(p, t, target.0, target.1.as_uuid(), target.2).await.is_ok()
}

fn show(p: &Principal) -> String {
    let short = |org: OrgId| {
        if org == root() { "root".to_owned() } else { format!("{}", org.as_uuid().as_u128()) }
    };
    let grants = p.grant_map().map_or("ALL".to_owned(), |map| {
        map.iter()
            .map(|(name, list)| {
                format!(
                    "{}:{}",
                    &name[6..7],
                    list.iter()
                        .map(|g| format!("{}/{:?}", short(g.org), g.scope))
                        .collect::<Vec<_>>()
                        .join("+")
                )
            })
            .collect::<Vec<_>>()
            .join(" ")
    });
    format!(
        "[u{} {grants}{}]",
        p.user_id().as_u128(),
        p.fence().map_or(String::new(), |f| format!(" fence {}", short(f)))
    )
}

async fn run(seed: u64, rounds: usize, change: bool) {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_PER_MINUTE", "0")
            .setting("AUTOXIDE_HTTP_RATE_LIMIT_API_KEY_PER_MINUTE", "0")
            .principal(
                "robot",
                keyed(Principal::with_all_permissions(Uuid::from_u128(9)), None, ActorKind::Agent),
            )
            .principal("p1", Principal::with_all_permissions(Uuid::from_u128(1)))
            .principal("p9", Principal::with_all_permissions(Uuid::from_u128(9)))
            .module(Vault)
            .build()
            .await
            .unwrap();
        let t = app.default_tenant();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        for (id, parent) in
            [(71, root()), (711, unit(71)), (712, unit(71)), (72, root()), (721, unit(72))]
        {
            OrgTree::insert(&write, DEFAULT_TENANT, unit(id), parent, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let mut rng = Rng(seed);
        let (mut ran_well, mut refused) = (0, 0);
        let mut bad = Vec::new();
        for round in 0..rounds {
            let family = rng.of(&["k", "o", "b"]);
            let targets = all_targets(family);
            let fence = if rng.chance(30) { Some(rng.of(&orgs())) } else { None };
            let (asked, who) = (random(&mut rng, 9), if rng.chance(25) { 9 } else { 1 });
            let approver = random(&mut rng, who);
            let who = if who == 9 { "p9" } else { "p1" };
            // Ưu tiên việc agent làm được lúc xin.
            let twin = keyed(asked.clone(), fence, ActorKind::Human);
            let mut possible = Vec::new();
            for target in &targets {
                if can(&twin, &t, target).await {
                    possible.push(*target);
                }
            }
            let target = if possible.is_empty() || rng.chance(10) {
                rng.of(&targets)
            } else {
                rng.of(&possible)
            };
            app.users().set("robot", keyed(asked.clone(), fence, ActorKind::Agent));
            app.users().set(who, approver.clone());
            let path = format!(
                "/api/v1/vault/{family}/{}/{}/{}_{round}",
                target.0,
                target.1.as_uuid(),
                target.2
            );
            let ask = app.post(&path).token("robot").send().await.unwrap();
            if ask.status_code() != StatusCode::ACCEPTED {
                assert!(!can(&twin, &t, &target).await, "{}", ask.text());
                continue;
            }
            let id = ask.json()["data"]["id"].as_str().unwrap().to_owned();
            let inbox = app
                .get("/api/v1/kernel/work")
                .token(who)
                .send()
                .await
                .unwrap()
                .text()
                .contains(&id);
            let approved = app
                .post(&format!("/api/v1/kernel/approvals/{id}/approve"))
                .token(who)
                .send()
                .await
                .unwrap();
            let ok = approved.status_code() == StatusCode::OK;
            let case = format!(
                "#{round} {family} {target:?} agent {} duyệt {}",
                show(&twin),
                show(&approver)
            );
            if inbox != ok {
                bad.push(format!("HỘP VIỆC {inbox} != DUYỆT {ok} {case}"));
            }
            if ok {
                for target in &targets {
                    // Thứ endpoint không khai thì lần chạy mới xét (dưới).
                    if !HIDDEN.contains(&target.0)
                        && can(&twin, &t, target).await
                        && !can(&approver, &t, target).await
                    {
                        bad.push(format!("DUYỆT VƯỢT {target:?} {case}"));
                        break;
                    }
                }
            } else {
                refused += 1;
                // Giữ ở gốc, độ sâu cả khách, mọi permission: luôn duyệt được.
                let top = |p: &Permission| {
                    approver.grant_map().is_none_or(|m| {
                        m.get(p.name())
                            .is_some_and(|l| l.contains(&Grant::new(root(), Scope::Tenant)))
                    })
                };
                let needs: &[Permission] = match family {
                    "k" => &[KEEP],
                    "o" => &[OPEN],
                    _ => &[KEEP, OPEN],
                };
                if needs.iter().all(|p| top(p) || !asked.allows(p.name()))
                    && needs.iter().any(|p| approver.allows(p.name()))
                {
                    bad.push(format!("GỐC MÀ KHÔNG DUYỆT ĐƯỢC {case}: {}", approved.text()));
                }
                continue;
            }
            let (mut now, mut after) = (asked.clone(), approver.clone());
            let mut moved = false;
            if change {
                if rng.chance(70) {
                    now = random(&mut rng, 9);
                }
                if rng.chance(30) {
                    after = random(&mut rng, approver.user_id().as_u128());
                }
                if rng.chance(30) {
                    moved = true;
                    let write =
                        autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
                    OrgTree::move_subtree(&write, DEFAULT_TENANT, unit(711), unit(72), 8)
                        .await
                        .unwrap();
                    write.commit().await.unwrap();
                }
                app.users().set("robot", keyed(now.clone(), fence, ActorKind::Agent));
                app.users().set(who, after.clone());
            }
            let ran = app
                .post(&path)
                .token("robot")
                .header("Autoxide-Approval", &id)
                .send()
                .await
                .unwrap();
            let now = keyed(now, fence, ActorKind::Human);
            let case = format!(
                "{case} -> agent {} duyệt {} dời {moved}: {} {}",
                show(&now),
                show(&after),
                ran.status_code(),
                ran.json()["code"]
            );
            let (a, b, c) = (
                can(&twin, &t, &target).await,
                can(&now, &t, &target).await,
                can(&after, &t, &target).await,
            );
            if ran.status_code() == StatusCode::OK {
                ran_well += 1;
                if !(a && b && c) {
                    bad.push(format!("CHẠY VƯỢT xin={a} nay={b} người duyệt={c} {case}"));
                }
            } else if a
                && b
                && c
                && ran.json()["code"] != "kernel.approval_approver_revoked"
                // Phần chung của `own` với một nhánh (quyền đổi giữa chừng, hay thứ không khai) không viết được bằng grant, nên
                // bỏ (phía chặt).
                && !((change || HIDDEN.contains(&target.0)) && [&asked, &now, &after].into_iter().any(has_own))
            {
                bad.push(format!("CẢ BA LÀM ĐƯỢC MÀ KHÔNG CHẠY {case}"));
            }
            if moved {
                let write =
                    autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
                OrgTree::move_subtree(&write, DEFAULT_TENANT, unit(711), unit(71), 8)
                    .await
                    .unwrap();
                write.commit().await.unwrap();
            }
        }
        assert!(bad.is_empty(), "{} vi phạm:\n{}", bad.len(), bad.join("\n"));
        assert!(ran_well > 10 && refused > 10, "tổ hợp nghèo: chạy {ran_well}, từ chối {refused}");
    })
    .await
    .unwrap();
}

const ROUNDS: usize = 150;

#[tokio::test]
async fn nguoi_duyet_tu_lam_duoc_moi_viec_ho_duyet() {
    run(0x9e37_79b9_7f4a_7c15, ROUNDS, false).await;
}
#[tokio::test]
async fn quyen_doi_giua_chung_thi_lenh_khong_rong_hon_ben_nao() {
    run(0xdead_beef_1234_5678, ROUNDS, true).await;
}

/// `bounded_by`: kết quả không bao giờ rộng hơn một trong hai bên; và không mất việc cả hai cùng làm được.
#[tokio::test]
async fn phan_chung_dung_bang_viec_ca_hai_lam_duoc() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Vault).build().await.unwrap();
        let t = app.default_tenant();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        for (id, parent) in
            [(71, root()), (711, unit(71)), (712, unit(71)), (72, root()), (721, unit(72))]
        {
            OrgTree::insert(&write, DEFAULT_TENANT, unit(id), parent, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let catalog = PermissionCatalog::new(vec![("vault", vec![KEEP, OPEN])]).unwrap();
        let empty = PermissionCatalog::new(vec![]).unwrap();
        let mut rng = Rng(0x1234_5678_9abc_def1);
        let (mut wide, mut lost) = (Vec::new(), Vec::new());
        let targets: Vec<_> = ["k", "o"].into_iter().flat_map(all_targets).collect();
        for round in 0..ROUNDS {
            let (mut now, mut then) = (random(&mut rng, 9), random(&mut rng, 9));
            if rng.chance(15) {
                now = now.with_fence(rng.of(&orgs()));
            }
            if rng.chance(15) {
                then = then.with_fence(rng.of(&orgs()));
            }
            let known = rng.chance(80);
            let both = now
                .clone()
                .bounded_by(&t, &then, if known { &catalog } else { &empty })
                .await
                .unwrap();
            // `own` là bản ghi của chính người đó ở nút đó: phép so hai grant chỉ nhận `own` với `own` cùng nút hay với grant phủ
            // cả cây, nên phần chung với grant khác có thể hẹp hơn (phía chặt).
            let own = has_own(&now) || has_own(&then);
            for target in &targets {
                let (a, b, c) = (
                    can(&now, &t, target).await,
                    can(&then, &t, target).await,
                    can(&both, &t, target).await,
                );
                let line = || {
                    format!(
                        "#{round} catalog={known} {target:?} nay {} xưa {} chung {}",
                        show(&now),
                        show(&then),
                        show(&both)
                    )
                };
                if c && !(a && b) {
                    wide.push(line());
                    break;
                }
                // Hai rào ở hai nhánh rời nhau: không còn quyền nào, kể cả permission không theo nút (phía chặt).
                if a && b && !c && !own && !apart(now.fence(), then.fence()) {
                    lost.push(line());
                    break;
                }
            }
        }
        assert!(wide.is_empty(), "rộng hơn một bên:\n{}", wide.join("\n"));
        assert!(lost.is_empty(), "mất việc cả hai làm được:\n{}", lost.join("\n"));
    })
    .await
    .unwrap();
}

/// Quyền KHÔNG đổi thì phần chung với chính nó (qua bản chụp ghi ra JSON, một hay nhiều lần) không mất và không thêm việc nào, kể
/// cả `own`; key gắn rào còn đúng phần trong rào.
#[tokio::test]
async fn quyen_khong_doi_thi_khong_mat_gi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Vault).build().await.unwrap();
        let t = app.default_tenant();
        let write = autoxide_testkit::all_tenants(app.database()).begin_write().await.unwrap();
        OrgTree::insert_root(&write, DEFAULT_TENANT).await.unwrap();
        for (id, parent) in
            [(71, root()), (711, unit(71)), (712, unit(71)), (72, root()), (721, unit(72))]
        {
            OrgTree::insert(&write, DEFAULT_TENANT, unit(id), parent, 8).await.unwrap();
        }
        write.commit().await.unwrap();
        let catalog = PermissionCatalog::new(vec![("vault", vec![KEEP, OPEN])]).unwrap();
        let mut rng = Rng(0x7777_1234_5678_9abc);
        let targets: Vec<_> = ["k", "o", "b"].into_iter().flat_map(all_targets).collect();
        let mut bad = Vec::new();
        let again = |p: &Principal| -> Principal {
            let json = serde_json::to_string(&p.snapshot()).unwrap();
            serde_json::from_str::<autoxide_kernel::access::PrincipalSnapshot>(&json)
                .unwrap()
                .restore()
        };
        for round in 0..ROUNDS {
            let now = random(&mut rng, 9);
            let then = if rng.chance(40) {
                keyed(now.clone(), Some(rng.of(&orgs())), ActorKind::Human)
            } else {
                now.clone()
            };
            let once = again(&then).bounded_by(&t, &now, &catalog).await.unwrap();
            let twice = again(&once).bounded_by(&t, &now, &catalog).await.unwrap();
            for target in &targets {
                let want = can(&then, &t, target).await;
                let got = (can(&once, &t, target).await, can(&twice, &t, target).await);
                if got != (want, want) {
                    bad.push(format!(
                        "#{round} {target:?} {want} {got:?} {} -> {} -> {}",
                        show(&then),
                        show(&once),
                        show(&twice)
                    ));
                    break;
                }
            }
        }
        assert!(bad.is_empty(), "{} vi phạm:\n{}", bad.len(), bad.join("\n"));
    })
    .await
    .unwrap();
}
