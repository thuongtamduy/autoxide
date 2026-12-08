//! Test của module `automations`, trên cả SQLite và Postgres (`TestDatabase`).
//!
//! Module mẫu `shop` cho test: phát `shop.order_placed` (kèm số liệu báo cáo `shop.revenue`), khai số
//! liệu tóm tắt `shop.pending` và các tool: `tag_order` (đếm số lần gọi), `place_order` (phát lại
//! `shop.order_placed` — để thử vòng lặp), `flaky` (hỏng lần đầu), `purge` (xoá: rủi ro, chờ duyệt).

mod dormant;
mod metrics;
mod own_runs;
mod rules;
mod run_hours;
mod runs;
mod step_up;
mod sweeps;

use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::module::Manifest;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use autoxide_kernel::access::{Grant, OrgTarget, Permission, Principal, Scope};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Delivered, Event, EventInfo, Outbox};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::module::{Module, StartContext};
use autoxide_kernel::money::{Currency, Money};
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::unstable::access::Authenticator;
use autoxide_kernel::unstable::idempotency::IdempotencyStore;
use autoxide_kernel::unstable::report::{Fact, FactKind, FactSource, Measure, money_field};
use autoxide_kernel::unstable::summary::{MetricInfo, MetricValue, SummaryMetric};
use autoxide_testkit::{TestApp, TestDatabase};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{rule, run};
use crate::service::Automations;
use crate::service::rules::{NewRule, Rule};
use crate::service::validate::RawBody;

pub(crate) use fixtures::*;

/// Bản giả của `OrgDirectory` cho test: chỉ `is_within` có thật — đọc cây tổ chức của kernel (`OrgTree::is_within`,
/// cùng hàm module `organizations` dùng); các hàm khác trả rỗng.
pub(crate) struct TreeOrgs;

#[autoxide_kernel::async_trait]
impl autoxide_organizations::api::OrgDirectory for TreeOrgs {
    async fn unit(
        &self,
        _: &TenantContext,
        _: autoxide_kernel::tenancy::OrgId,
    ) -> Result<Option<autoxide_organizations::api::Unit>, Error> {
        Ok(None)
    }
    async fn root(&self, _: &TenantContext) -> Result<autoxide_organizations::api::Unit, Error> {
        Err(Error::internal("not used"))
    }
    async fn ancestors(
        &self,
        _: &TenantContext,
        _: autoxide_kernel::tenancy::OrgId,
    ) -> Result<Vec<autoxide_organizations::api::Unit>, Error> {
        Ok(Vec::new())
    }
    async fn is_within(
        &self,
        tenant: &TenantContext,
        id: autoxide_kernel::tenancy::OrgId,
        root: autoxide_kernel::tenancy::OrgId,
    ) -> Result<bool, Error> {
        autoxide_kernel::tenancy::OrgTree::is_within(&tenant.db().read(), tenant.id(), id, &[root])
            .await
    }
    async fn setting(
        &self,
        _: &TenantContext,
        _: autoxide_kernel::tenancy::OrgId,
        _: &str,
    ) -> Result<Option<autoxide_organizations::api::EffectiveSetting>, Error> {
        Ok(None)
    }
}

/// Người dùng `id` với các permission `permissions` cho cả khách.
pub(crate) fn person(id: u128, permissions: &[&str]) -> Principal {
    let root = root_of(autoxide_kernel::unstable::tenancy::DEFAULT_TENANT);
    Principal::with_grants(
        Uuid::from_u128(id),
        permissions
            .iter()
            .map(|permission| ((*permission).to_owned(), Grant::new(root, Scope::Tenant))),
    )
}

/// App của test: `shop`, `idempotency`, `automations`; người 1 có đủ quyền (token `1`).
pub(crate) struct Harness {
    pub app: TestApp,
    pub shop: Shop,
    pub people: People,
    pub service: Arc<Automations>,
    pub tenant: TenantContext,
    pub owner: Principal,
}

impl Harness {
    pub(crate) async fn new(test: &TestDatabase) -> Harness {
        Harness::with(test, &[]).await
    }

    pub(crate) async fn with(test: &TestDatabase, settings: &[(&str, &str)]) -> Harness {
        Harness::build(test, settings, false).await
    }

    /// Như [`Harness::new`] kèm bản giả `TreeOrgs` của `OrgDirectory` (đọc cây tổ chức của kernel).
    pub(crate) async fn with_orgs(test: &TestDatabase) -> Harness {
        Harness::build(test, &[], true).await
    }

    async fn build(test: &TestDatabase, settings: &[(&str, &str)], orgs: bool) -> Harness {
        let shop = Shop::default();
        let people = People::default();
        let owner = person(1, &OWNER);
        people.set(owner.clone());
        let (module, shared) = crate::module_with_service();
        // Khách thứ hai (`other`): test lượt quét mọi khách mở đúng khách của từng luật.
        let mut builder = TestApp::builder(test)
            .tenant("other")
            .provide::<dyn Authenticator>(Arc::new(people.clone()))
            .provide::<dyn IdempotencyStore>(Arc::new(
                autoxide_testkit::MemoryIdempotencyStore::default(),
            ))
            .module(shop.clone());
        if orgs {
            builder = builder
                .provide::<dyn autoxide_organizations::api::OrgDirectory>(Arc::new(TreeOrgs));
        }
        let mut builder = builder.module(module);
        for (name, value) in settings {
            builder = builder.setting(name, value);
        }
        let app = builder.build().await.unwrap();
        let service = shared.get().unwrap().clone();
        let tenant = app.default_tenant();
        Harness { app, shop, people, service, tenant, owner }
    }

    /// Tạo luật (người 1) và trả nó; lỗi thì panic kèm lỗi.
    pub(crate) async fn rule(&self, trigger: Value, conditions: Value, actions: Value) -> Rule {
        self.rule_by(&self.owner, trigger, conditions, actions).await.unwrap()
    }

    pub(crate) async fn rule_by(
        &self,
        principal: &Principal,
        trigger: Value,
        conditions: Value,
        actions: Value,
    ) -> Result<Rule, Error> {
        let input = NewRule {
            name: "Test rule".to_owned(),
            description: None,
            org_id: None,
            body: RawBody { trigger, conditions, actions },
            enabled: true,
        };
        self.service.create_rule(&self.tenant, principal, input).await
    }

    /// Giao mọi event rồi chạy mọi job tới khi hết việc.
    pub(crate) async fn settle(&self) {
        let dispatcher = self.app.modules().dispatcher().unwrap();
        let worker = self.app.modules().worker(4).unwrap();
        for _ in 0..10 {
            let delivered = dispatcher.run_once().await.unwrap();
            let ran = worker.run_once().await.unwrap();
            if delivered == 0 && ran == 0 {
                break;
            }
        }
    }

    pub(crate) async fn runs(&self, rule_id: Uuid) -> Vec<run::Model> {
        use autoxide_kernel::db::Queries as _;
        self.tenant
            .db()
            .read()
            .find::<run::Model>()
            .filter(run::Model::RULE_ID.eq(rule_id))
            .order_asc(run::Model::ID)
            .all()
            .await
            .unwrap()
    }

    pub(crate) async fn reload(&self, rule_id: Uuid) -> Rule {
        use autoxide_kernel::db::Queries as _;
        self.tenant
            .db()
            .read()
            .find::<rule::Model>()
            .filter(rule::Model::ID.eq(rule_id))
            .one()
            .await
            .unwrap()
            .unwrap()
    }

    pub(crate) fn count(&self, pick: impl Fn(&Counters) -> &AtomicU64) -> u64 {
        pick(&self.shop.counters).load(Ordering::SeqCst)
    }
}

/// Kích hoạt theo event `shop.order_placed`.
pub(crate) fn on_order() -> Value {
    json!({"type": "event", "event": "shop.order_placed"})
}

// Module mẫu và bộ xác thực của test nằm trong `#[cfg(test)] mod fixtures` để `cargo xtask check`
// bỏ qua mã lỗi của chúng (`shop.busy`, `auth.invalid_token` — không phải mã của module này).
#[cfg(test)]
mod fixtures {
    use super::*;

    pub(crate) const SHOP_WRITE: Permission = Permission::new("shop.write", "Change the shop.");
    pub(crate) const SHOP_READ: Permission = Permission::new("shop.read", "See the shop.");
    pub(crate) const SHOP_PERSONAL: Permission =
        Permission::new("shop.read_personal", "See customer emails unmasked.");
    /// Đụng tới tiền: REST đòi xác nhận lại (step-up) khi phiên đã cũ.
    pub(crate) const SHOP_REFUND: Permission = Permission::new("shop.refund", "Refund an order.")
        .with_risk(autoxide_kernel::access::Risk::Money);
    pub(crate) const REVENUE: FactKind =
        FactKind::new("shop.revenue", "Money from orders.", Measure::Amount, &[]);

    /// Quyền của người tạo luật trong test.
    pub(crate) const OWNER: [&str; 5] =
        ["automations.read", "automations.manage", "automations.run", "shop.write", "shop.read"];

    #[derive(Serialize)]
    struct OrderPlaced(Value);

    impl Event for OrderPlaced {
        const NAME: &'static str = "shop.order_placed";
    }

    /// Số lần gọi từng tool, và giá trị của số liệu tóm tắt.
    #[derive(Default)]
    pub(crate) struct Counters {
        pub tagged: AtomicU64,
        pub placed: AtomicU64,
        pub flaky: AtomicU64,
        pub purged: AtomicU64,
        pub pending: AtomicU64,
        pub reconfigured: AtomicU64,
    }

    #[derive(Clone, Default)]
    pub(crate) struct Shop {
        pub outbox: Arc<OnceLock<Outbox>>,
        pub counters: Arc<Counters>,
    }

    /// An order to tag.
    #[derive(Debug, Deserialize, Validate, Schema)]
    #[serde(deny_unknown_fields)]
    pub(crate) struct TagInput {
        /// Id of the order.
        order_id: String,
        /// The tag.
        #[schema(min_length = 1, max_length = 20)]
        tag: String,
    }

    /// No arguments.
    #[derive(Debug, Default, Deserialize, Validate, Schema)]
    #[serde(deny_unknown_fields)]
    pub(crate) struct Nothing {}

    fn revenue(event: &Delivered) -> Result<Vec<Fact>, Error> {
        let amount =
            money_field(&event.payload, "total")?.ok_or_else(|| Error::internal("total"))?;
        Ok(vec![Fact::new(REVENUE.kind, event.occurred_at).amount(amount)])
    }

    struct Pending(Arc<Counters>);

    #[autoxide_kernel::async_trait]
    impl SummaryMetric for Pending {
        fn info(&self) -> MetricInfo {
            MetricInfo::new(
                "shop.pending",
                "Pending orders",
                "Orders not shipped yet, right now.",
                "sales",
            )
        }

        fn permission(&self) -> Permission {
            SHOP_READ
        }

        async fn value(
            &self,
            _: &TenantContext,
            _: &Principal,
            _: OrgTarget,
        ) -> Result<MetricValue, Error> {
            Ok(MetricValue::Count(self.0.pending.load(Ordering::SeqCst)))
        }
    }

    impl Module for Shop {
        fn manifest(&self) -> Manifest {
            Manifest::new("shop", "")
.migrations(|| vec![
                autoxide_kernel::event::outbox_migration("m0001_events", "shop"),
                autoxide_kernel::event::outbox_actor_migration("m0002_actor", "shop"),
                autoxide_kernel::tenancy::migration::adopt(
                    "m0003_tenancy",
                    vec![autoxide_kernel::event::tenant_table("shop")],
                ),
                autoxide_kernel::event::outbox_access_migration("k0001_access", "shop"),
            ])
.permissions([SHOP_WRITE, SHOP_READ, SHOP_REFUND, SHOP_PERSONAL])
.events([
                EventInfo::new("shop.order_placed", "An order was placed (`total`, `code`).")
                    .streamable(SHOP_READ),
                EventInfo::new("shop.customer_joined", "A customer signed up (`email`).")
                    .personal(SHOP_PERSONAL),
            ])
.unstable(|unstable| unstable.facts([FactSource::new("shop.order_placed", vec![REVENUE], revenue)]).automation_templates({
let tag = |tag: &str| {
                json!({
                    "trigger": {"type": "event", "event": "shop.order_placed"},
                    "actions": [{"tool": "shop.tag_order", "arguments": {"order_id": "{{ event.code }}", "tag": tag}}],
                })
            };
            let refund = json!({
                "trigger": {"type": "event", "event": "shop.order_placed"},
                "actions": [{"tool": "shop.refund"}],
            });
            use autoxide_kernel::unstable::automation::AutomationTemplate as Template;
            vec![
                Template::new("shop.tag_vip", "Tag VIP", "Tag every order VIP.", tag("vip")),
                Template::new("shop.tag_new", "Tag new", "Tag every order new.", tag("new")),
                Template::new("shop.refund_all", "Refund", "Refund every order.", refund),
                Template::new("shop.tag_big", "Tag big", "Tag every order big.", tag("big")),
                Template::new("shop.tag_gift", "Tag gift", "Tag every order gift.", tag("gift")),
            ]
}))
        }

        fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
            let _ = self.outbox.set(context.kernel::<autoxide_kernel::event::Outbox>()?);
            context.contribute::<dyn autoxide_kernel::unstable::summary::SummaryMetric>(
                Arc::new(Pending(self.counters.clone())),
            )?;
            context.tools({
                let (tag, place, flaky, purge, reconfigure) =
                    (self.clone(), self.clone(), self.clone(), self.clone(), self.clone());
                vec![
                    Tool::new(
                        "tag_order",
                        "Tag an order.",
                        move |tenant: TenantContext, _: Principal, input: TagInput| {
                            let shop = tag.clone();
                            async move {
                                shop.counters.tagged.fetch_add(1, Ordering::SeqCst);
                                // Nhãn `pause-rules`: tạm dừng mọi luật của khách ngay giữa lần chạy (test kiểm runner
                                // xem lại trạng thái luật trước mỗi bước).
                                // Nhãn `reenable-rules`: như có người tạm dừng rồi bật lại luật (phiên bản tăng, `run_as`
                                // đổi) ngay giữa lần chạy.
                                if input.tag == "reenable-rules" {
                                    use crate::entity::rule::Model as Rule;
                                    use autoxide_kernel::db::Expr;
                                    let transaction = tenant.db().begin_write().await?;
                                    transaction
                                        .update::<Rule>()
                                        .set_expr(
                                            Rule::VERSION,
                                            Rule::VERSION.expr() + Expr::value(1),
                                        )
                                        .set(Rule::RUN_AS, uuid::Uuid::from_u128(9))
                                        .exec()
                                        .await?;
                                    transaction.commit().await?;
                                }
                                if input.tag == "pause-rules" {
                                    use crate::entity::rule::Model as Rule;
                                    let transaction = tenant.db().begin_write().await?;
                                    transaction
                                        .update::<Rule>()
                                        .set(Rule::STATUS, "paused".to_owned())
                                        .exec()
                                        .await?;
                                    transaction.commit().await?;
                                }
                                Ok::<_, Error>(
                                    json!({"order_id": input.order_id, "tag": input.tag}),
                                )
                            }
                        },
                    )
                    .requires(SHOP_WRITE),
                    Tool::new(
                        "place_order",
                        "Place an order.",
                        move |tenant: TenantContext, principal: Principal, _: Nothing| {
                            let shop = place.clone();
                            async move {
                                shop.counters.placed.fetch_add(1, Ordering::SeqCst);
                                shop.place_as(&tenant, Actor::from(&principal), 100).await;
                                Ok::<_, Error>(json!({"placed": true}))
                            }
                        },
                    )
                    .requires(SHOP_WRITE),
                    Tool::new(
                        "flaky",
                        "Fail the first time.",
                        move |_: TenantContext, _: Principal, _: Nothing| {
                            let shop = flaky.clone();
                            async move {
                                if shop.counters.flaky.fetch_add(1, Ordering::SeqCst) == 0 {
                                    return Err(Error::conflict("shop.busy", "Busy; try again."));
                                }
                                Ok(json!({"ok": true}))
                            }
                        },
                    )
                    .requires(SHOP_WRITE),
                    Tool::new(
                        "purge",
                        "Delete every order.",
                        move |_: TenantContext, _: Principal, _: Nothing| {
                            let shop = purge.clone();
                            async move {
                                shop.counters.purged.fetch_add(1, Ordering::SeqCst);
                                Ok::<_, Error>(json!({"purged": true}))
                            }
                        },
                    )
                    .requires(SHOP_WRITE)
                    .destructive(),
                    // Như service thật đòi xác nhận lại riêng cho một việc (đổi cấu hình nhạy cảm, trao quyền vào).
                    Tool::new(
                        "reconfigure",
                        "Change a sensitive shop setting.",
                        move |_: TenantContext, principal: Principal, _: Nothing| {
                            let shop = reconfigure.clone();
                            async move {
                                principal.require_fresh(&SHOP_WRITE)?;
                                shop.counters.reconfigured.fetch_add(1, Ordering::SeqCst);
                                Ok::<_, Error>(json!({"reconfigured": true}))
                            }
                        },
                    )
                    .requires(SHOP_WRITE),
                    Tool::new(
                        "refund",
                        "Refund an order.",
                        move |_: TenantContext, _: Principal, _: Nothing| async move {
                            Ok::<_, Error>(json!({"refunded": true}))
                        },
                    )
                    .requires(SHOP_REFUND)
                    .destructive(),
                    // Tool chỉ cho phiên đăng nhập của chính người (như tạo API key): luật không bao giờ dùng được.
                    Tool::new(
                        "rotate_key",
                        "Rotate the shop's key.",
                        move |_: TenantContext, _: Principal, _: Nothing| async move {
                            Ok::<_, Error>(json!({"rotated": true}))
                        },
                    )
                    .requires(SHOP_WRITE)
                    .not_for_api_keys(),
                    // Tool đòi permission `money` mà module không gắn cờ duyệt.
                    Tool::new(
                        "charge",
                        "Charge a stored card.",
                        move |_: TenantContext, _: Principal, _: Nothing| async move {
                            Ok::<_, Error>(json!({"charged": true}))
                        },
                    )
                    .requires(SHOP_REFUND),
                ]
            })?;
            Ok(())
        }
    }

    impl Shop {
        /// Phát `shop.order_placed` (trong transaction, như module thật) với tổng tiền `total` VND.
        pub(crate) async fn place_as(&self, tenant: &TenantContext, actor: Actor, total: i64) {
            let outbox = self.outbox.get().unwrap();
            let transaction = tenant.db().begin_write().await.unwrap();
            let payload =
                json!({"total": Money::new(total, Currency::VND), "code": "DH1", "tags": ["new"]});
            outbox.record(&transaction, tenant, actor, None, &OrderPlaced(payload)).await.unwrap();
            transaction.commit().await.unwrap();
        }

        pub(crate) async fn place(&self, tenant: &TenantContext, total: i64) {
            self.place_as(tenant, Actor::system(), total).await;
        }
    }

    /// Bộ xác thực của test: người dùng theo ID, đổi quyền được giữa chừng (mất quyền); credential (API key, grant)
    /// thu hồi được mà không phát event.
    #[derive(Clone, Default)]
    pub(crate) struct People(
        pub Arc<Mutex<HashMap<Uuid, Principal>>>,
        pub Arc<Mutex<std::collections::HashSet<Uuid>>>,
        // Người đang ngoài khung giờ làm việc: quyền khi CHẠY THAY họ (`acting_principal_of`) trống.
        pub Arc<Mutex<std::collections::HashSet<Uuid>>>,
    );

    impl People {
        pub(crate) fn set(&self, principal: Principal) {
            self.0.lock().unwrap().insert(principal.user_id(), principal);
        }

        pub(crate) fn remove(&self, id: Uuid) {
            self.0.lock().unwrap().remove(&id);
        }

        pub(crate) fn revoke(&self, credential: Uuid) {
            self.1.lock().unwrap().insert(credential);
        }

        pub(crate) fn off_hours(&self, id: Uuid) {
            self.2.lock().unwrap().insert(id);
        }
    }

    #[autoxide_kernel::async_trait]
    impl Authenticator for People {
        async fn authenticate(
            &self,
            authorization: Option<&str>,
            _: &autoxide_kernel::unstable::tenancy::TenantHint,
        ) -> Result<Principal, Error> {
            let id = authorization
                .and_then(|value| value.strip_prefix("Bearer "))
                .and_then(|token| token.parse::<u128>().ok())
                .map(Uuid::from_u128);
            id.and_then(|id| self.0.lock().unwrap().get(&id).cloned()).ok_or_else(|| {
                Error::unauthenticated("auth.invalid_token", "The token is not valid.")
            })
        }

        async fn principal_of(
            &self,
            _: &TenantContext,
            user_id: Uuid,
        ) -> Result<Option<Principal>, Error> {
            Ok(self.0.lock().unwrap().get(&user_id).cloned())
        }

        async fn acting_principal_of(
            &self,
            tenant: &TenantContext,
            user_id: Uuid,
        ) -> Result<Option<Principal>, Error> {
            if self.2.lock().unwrap().contains(&user_id) {
                return Ok(Some(Principal::new(user_id, Vec::<String>::new())));
            }
            self.principal_of(tenant, user_id).await
        }

        async fn credential_active(
            &self,
            _: &TenantContext,
            credential: Uuid,
        ) -> Result<bool, Error> {
            Ok(!self.1.lock().unwrap().contains(&credential))
        }
    }
}
