//! Bỏ app thì mọi phần module đã góp vào kernel được bỏ theo, kể cả khi service của module giữ chính những service của
//! kernel đang giữ nó (vòng `Arc`): đo bằng `Weak`, không đo giờ hay RAM. Và khi các module đã dừng, request còn dở bị từ
//! chối chứ không chạy thiếu phép kiểm của module. Chạy trên cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use autoxide_kernel::access::{OrgTarget, Permission, Principal};
use autoxide_kernel::db::TenantTx;
use autoxide_kernel::error::Error;
use autoxide_kernel::figures::{Figure, FigureSource, FigureValue};
use autoxide_kernel::find::{FinderSource, Found, SearchQuery};
use autoxide_kernel::i18n::Language;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::pagination::{Order, PageRequest};
use autoxide_kernel::privacy::{DataProcessors, PersonalData, Processor, Subject, SubjectData};
use autoxide_kernel::resource::{Resource, ResourceResolver};
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::{
    CallerScope, OrgId, ProposedSetting, SettingGuard, TenantContext, TenantSeed, TenantSetting,
    TenantSettings, root_of,
};
use autoxide_kernel::unstable::access::{ShareKind, ShareRelation, ShareTarget, Shares};
use autoxide_kernel::unstable::connections::ConnectionProbe;
use autoxide_kernel::unstable::entitlement::{Limit, UsageCounter};
use autoxide_kernel::unstable::resource::{
    BadgeResolver, HistoryLine, RecordHistory, RecordLabels, ResourceRef, ResourceTree,
};
use autoxide_kernel::unstable::storage::{Storage, StoredFile};
use autoxide_kernel::unstable::tenancy::{
    BeforeTenantErased, DnsTxtLookup, OrgNodes, OrgSetting, OrgSettingStore, SettingRule,
    SettingSystem, StoredOrgSetting, TenantAdmin, TenantDomains,
};
use autoxide_kernel::unstable::work::{WorkItem, WorkSource};
use autoxide_testkit::http::Method;
use autoxide_testkit::{TestApp, TestDatabase};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const STRICT: TenantSetting = TenantSetting::new("knot.strict", "Strict mode.");
const HOURS: OrgSetting = OrgSetting::new("knot.hours", "Opening hours.").with_default("8");
const KNOTS: Limit = Limit::count("knot.items", "Items.");
const READ: Permission = Permission::new("knot.read", "Read knots.");
const SHARE: Permission = Permission::new("knot.share", "Share knots.");
const VIEWER: ShareRelation = ShareRelation::new("viewer", &[READ]);
const ITEMS: ShareKind = ShareKind::new("knot.item", SHARE, &[VIEWER]);

/// Service của module: giữ mọi thứ module lấy được từ kernel, và là chính thứ module góp cho kernel.
struct Knot {
    #[allow(dead_code)]
    held: Vec<Box<dyn Any + Send + Sync>>,
}

/// Mọi tay cầm của kernel mà một module giữ được.
fn everything(context: &mut StartContext<'_>) -> Result<Vec<Box<dyn Any + Send + Sync>>, Error> {
    use autoxide_kernel::unstable as u;
    macro_rules! boxed {
        ($($value:expr),+ $(,)?) => { vec![$(Box::new($value) as Box<dyn Any + Send + Sync>),+] };
    }
    Ok(boxed![
        context.require::<dyn TenantSettings>()?,
        context.require::<SettingSystem>()?,
        context.require::<TenantAdmin>()?,
        context.require::<u::tenancy::TenantDomains>()?,
        context.require::<u::tenancy::TenantExports>()?,
        context.require::<u::access::Shares>()?,
        context.kernel::<autoxide_kernel::job::JobQueue>()?,
        context.kernel::<u::tenancy::DatabaseRegistry>()?,
        context.kernel::<u::entitlement::EntitlementsHandle>()?,
        context.kernel::<u::privacy::PersonalDataExport>()?,
        context.kernel::<u::resource::ResourceDirectory>()?,
        context.kernel::<u::connections::ConnectionStatus>()?,
    ])
}

macro_rules! implement {
    ($($contract:ident { $($body:tt)* })+) => {$(
        #[async_trait::async_trait]
        impl $contract for Knot { $($body)* }
    )+};
}

implement! {
    SettingGuard {
        fn settings(&self) -> Vec<&'static str> {
            vec![STRICT.name(), HOURS.key()]
        }
        async fn check(
            &self,
            _: &TenantTx,
            _: &TenantContext,
            proposed: &ProposedSetting<'_>,
        ) -> Result<(), Error> {
            match proposed.text() {
                Some("on") => Err(Error::conflict("knot.not_ready", "Not ready.")),
                _ => Ok(()),
            }
        }
    }
    OrgSettingStore {
        async fn stored(&self, _: &TenantContext) -> Result<Vec<StoredOrgSetting>, Error> {
            Ok(Vec::new())
        }
    }
    UsageCounter {
        async fn count(&self, _: &TenantContext) -> Result<i64, Error> {
            Ok(0)
        }
    }
    TenantSeed {
        async fn seed(&self, _: &TenantContext) -> Result<(), Error> {
            Ok(())
        }
    }
    BeforeTenantErased {
        async fn before_erase(&self, _: &TenantContext) -> Result<(), Error> {
            Ok(())
        }
    }
    OrgNodes {
        async fn has_node(&self, _: &TenantContext, _: OrgId) -> Result<bool, Error> {
            Ok(true)
        }
    }
    DnsTxtLookup {
        async fn txt(&self, _: &str) -> Result<Vec<String>, Error> {
            Ok(Vec::new())
        }
    }
    RecordHistory {
        async fn history_page(
            &self,
            _: &TenantContext,
            _: &Principal,
            _: &str,
            page: &autoxide_kernel::pagination::PageRequest,
            _: autoxide_kernel::i18n::Language,
        ) -> Result<autoxide_kernel::pagination::Page<HistoryLine>, Error> {
            autoxide_kernel::pagination::page_of(Vec::new(), |line: &HistoryLine| line.id.to_string(), page)
        }
    }
    Storage {
        async fn put(&self, _: &str, _: ByteStream) -> Result<u64, Error> {
            Ok(0)
        }
        async fn get(&self, _: &str) -> Result<Option<StoredFile>, Error> {
            Ok(None)
        }
        async fn delete(&self, _: &str) -> Result<(), Error> {
            Ok(())
        }
        async fn keys(&self) -> Result<Vec<String>, Error> {
            Ok(Vec::new())
        }
    }
    WorkSource {
        fn id(&self) -> &'static str {
            "knot.work"
        }
        fn permission(&self) -> Permission {
            READ
        }
        async fn count(&self, _: &TenantContext, _: &Principal, _: OrgTarget) -> Result<u64, Error> {
            Ok(0)
        }
        async fn items(
            &self,
            _: &TenantContext,
            _: &Principal,
            _: OrgTarget,
            _: u16,
        ) -> Result<Vec<WorkItem>, Error> {
            Ok(Vec::new())
        }
    }
    FinderSource {
        fn kind(&self) -> &'static str {
            "knot.item"
        }
        fn permission(&self) -> Permission {
            READ
        }
        async fn find(&self, _: &CallerScope<'_>, _: &SearchQuery) -> Result<Vec<Found>, Error> {
            Ok(Vec::new())
        }
    }
    FigureSource {
        fn figure(&self) -> Figure {
            Figure::count("knot.items", "Items", READ)
        }
        async fn read(&self, _: &CallerScope<'_>) -> Result<FigureValue, Error> {
            Ok(FigureValue::Count(0))
        }
    }
    ConnectionProbe {
        fn connection(&self) -> &'static str {
            "knot.connection.partner"
        }
        async fn test(&self, _: &TenantContext) -> Result<(), Error> {
            Ok(())
        }
    }
    DataProcessors {
        async fn processors(&self, _: &TenantContext) -> Result<Vec<Processor>, Error> {
            Ok(Vec::new())
        }
    }
    PersonalData {
        async fn export(&self, _: &TenantContext, _: Uuid) -> Result<Value, Error> {
            Ok(Value::Null)
        }
    }
    SubjectData {
        async fn export(&self, _: &TenantContext, _: &Subject) -> Result<Value, Error> {
            Ok(Value::Null)
        }
        async fn erase(&self, _: &TenantContext, _: &Subject) -> Result<(), Error> {
            Ok(())
        }
    }
    ShareTarget {
        async fn target(&self, _: &TenantContext, _: Uuid) -> Result<Option<OrgTarget>, Error> {
            Ok(None)
        }
    }
    ResourceResolver {
        async fn resolve(
            &self,
            _: &TenantContext,
            _: &Principal,
            _: &[String],
            _: Language,
        ) -> Result<HashMap<String, Resource>, Error> {
            Ok(HashMap::new())
        }
    }
    ResourceTree {
        async fn children(
            &self,
            _: &TenantContext,
            _: &str,
            _: Language,
            _: usize,
        ) -> Result<Vec<ResourceRef>, Error> {
            Ok(Vec::new())
        }
    }
    BadgeResolver {
        async fn badges(
            &self,
            _: &TenantContext,
            _: &str,
            _: &Principal,
        ) -> Result<Vec<&'static str>, Error> {
            Ok(Vec::new())
        }
    }
    RecordLabels {
        async fn labels(
            &self,
            _: &TenantContext,
            _: &Principal,
            _: &[Uuid],
        ) -> Result<HashMap<Uuid, String>, Error> {
            Ok(HashMap::new())
        }
    }
}

/// Một chỗ góp: tên, và cách module góp service của mình vào đó.
type Part = (&'static str, fn(&mut StartContext<'_>, Arc<Knot>) -> Result<(), Error>);

const PARTS: [Part; 22] = [
    ("shareable", |context, knot| context.shareable(ITEMS, knot)),
    ("setting guard", |context, knot| context.contribute::<dyn SettingGuard>(knot)),
    ("setting rule", |context, knot| {
        context.require::<SettingSystem>()?.rule(SettingRule::new(&[STRICT.name()], move |_| {
            let _ = &knot;
            Ok(())
        }))
    }),
    ("setting store", |context, knot| context.require::<SettingSystem>()?.use_org_store(knot)),
    ("usage counter", |context, knot| context.usage_counter(&KNOTS, knot)),
    ("tenant seed", |context, knot| context.contribute::<dyn TenantSeed>(knot)),
    ("erase hook", |context, knot| context.contribute::<dyn BeforeTenantErased>(knot)),
    ("org nodes", |context, knot| context.provide::<dyn OrgNodes>(knot)),
    ("dns lookup", |context, knot| context.provide::<dyn DnsTxtLookup>(knot)),
    ("record history", |context, knot| context.provide::<dyn RecordHistory>(knot)),
    ("storage", |context, knot| context.provide::<dyn Storage>(knot)),
    ("work source", |context, knot| context.contribute::<dyn WorkSource>(knot)),
    ("finder source", |context, knot| context.contribute::<dyn FinderSource>(knot)),
    ("figure source", |context, knot| context.contribute::<dyn FigureSource>(knot)),
    ("connection probe", |context, knot| context.contribute::<dyn ConnectionProbe>(knot)),
    ("data processors", |context, knot| context.contribute::<dyn DataProcessors>(knot)),
    ("personal data", |context, knot| context.contribute::<dyn PersonalData>(knot)),
    ("subject data", |context, knot| context.contribute::<dyn SubjectData>(knot)),
    ("resource type", |context, knot| context.resource_type("knot.item", knot)),
    ("resource tree", |context, knot| context.resource_tree("knot.item", knot)),
    ("badge source", |context, knot| context.badge_source("knot.item", &["tied"], knot)),
    ("record labels", |context, knot| context.record_labels(&["knot_id"], knot)),
];

type Watched = Arc<Mutex<Weak<Knot>>>;

/// Module góp service của mình vào các chỗ `parts`; `broken`: rồi khởi động hỏng.
struct Tied {
    parts: Vec<Part>,
    knot: Watched,
    broken: bool,
}

impl Module for Tied {
    fn manifest(&self) -> Manifest {
        Manifest::new("knot", "")
            .tenant_settings([STRICT])
            .org_settings([HOURS])
            .limits([KNOTS])
            .permissions([READ, SHARE])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let knot = Arc::new(Knot { held: everything(context)? });
        *self.knot.lock().unwrap() = Arc::downgrade(&knot);
        for (_, tie) in &self.parts {
            tie(context, knot.clone())?;
        }
        if self.broken { Err(Error::internal("broken on purpose")) } else { Ok(()) }
    }
}

/// Task ghi nhật ký request kết thúc ở nền sau khi bản sao cuối của hàng đợi bị bỏ: chờ có hạn, vòng thì không bao giờ về 0.
async fn freed(knot: &Watched) -> bool {
    let knot = knot.lock().unwrap().clone();
    for _ in 0..250 {
        if knot.strong_count() == 0 {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    false
}

#[tokio::test]
async fn bo_app_thi_moi_phan_da_gop_duoc_giai_phong() {
    TestDatabase::run(async |test| {
        let mut kept = Vec::new();
        // Từng chỗ một (hỏng thì biết chỗ nào), rồi tất cả cùng lúc.
        for parts in PARTS.map(|part| vec![part]).into_iter().chain([PARTS.to_vec()]) {
            let names: Vec<_> = parts.iter().map(|(name, _)| *name).collect();
            let knot = Watched::default();
            let module = Tied { parts, knot: knot.clone(), broken: false };
            let app = TestApp::builder(test).module(module).build().await.unwrap();
            assert!(knot.lock().unwrap().strong_count() > 0, "{names:?}: app đang chạy");
            drop(app);
            if !freed(&knot).await {
                kept.push(names);
            }
        }
        assert!(kept.is_empty(), "vẫn bị giữ sau khi bỏ app: {kept:?}");
    })
    .await
    .unwrap();
}

/// Module khởi động hỏng sau khi đã góp: phần đã góp cũng được bỏ.
#[tokio::test]
async fn khoi_dong_hong_cung_giai_phong() {
    TestDatabase::run(async |test| {
        let knot = Watched::default();
        let module = Tied { parts: PARTS.to_vec(), knot: knot.clone(), broken: true };
        let failed = TestApp::builder(test).module(module).build().await.map(drop).unwrap_err();
        assert!(failed.to_string().contains("broken on purpose"), "{failed}");
        assert!(freed(&knot).await);
    })
    .await
    .unwrap();
}

/// Các module đã dừng mà request còn chạy: lần lưu cài đặt bị từ chối, không lưu mà thiếu bộ kiểm; việc khác cần phần góp
/// của module cũng vậy.
#[tokio::test]
async fn module_da_dung_thi_lan_luu_bi_tu_choi_khong_bo_qua_bo_kiem() {
    TestDatabase::run(async |test| {
        let module = Tied { parts: PARTS.to_vec(), knot: Watched::default(), broken: false };
        let app = TestApp::builder(test)
            .module(module)
            .tenant("acme")
            .user_in("acme", "admin", 1, &["kernel.settings.manage"])
            .build()
            .await
            .unwrap();
        let uri = "/api/v1/kernel/settings/knot.strict";
        let put = |value: &str| {
            app.request(Method::PUT, uri).token("admin").json(json!({ "value": value })).send()
        };
        let refused = put("on").await.unwrap();
        assert_eq!(refused.json()["code"], "knot.not_ready", "{}", refused.text());

        // Giữ lại thứ một request còn dở đang giữ, rồi bỏ app.
        let router = app.router().into_axum();
        let tenant = app.tenant("acme").await.unwrap();
        let system = app.api::<SettingSystem>().unwrap();
        let admin = app.api::<TenantAdmin>().unwrap();
        let registry = app.registry().clone();
        let shares = app.api::<Shares>().unwrap();
        let resources = app.modules().resources();
        let personal = app.modules().personal_data();
        let domains = app.api::<TenantDomains>().unwrap();
        let actor = autoxide_kernel::event::Actor::system;
        let domain = domains.add(actor(), &tenant, "shop.example.org").await.unwrap();
        let before = shares.shared_permissions();
        drop(app);

        for value in ["on", "off"] {
            let request = axum::http::Request::put(uri)
                .header("authorization", "Bearer admin")
                .header("autoxide-tenant", "acme")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(json!({ "value": value }).to_string()))
                .unwrap();
            let answer = router.clone().oneshot(request).await.unwrap();
            assert_eq!(answer.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
            let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["code"], "shutting_down", "{body}");
        }
        let code = |error: Error| error.code().to_owned();
        let stopped = || Err("shutting_down".to_owned());

        // Cài đặt theo nút: bên lưu được bảo là có luật, và cả hai phép kiểm đều từ chối.
        let node = root_of(tenant.id());
        let tx = tenant.db().begin_write().await.unwrap();
        assert!(system.has_rules(HOURS.key()));
        let value = json!("9");
        let guards = system.check_org_guards(&tx, &tenant, node, HOURS.key(), Some(&value)).await;
        assert_eq!(guards.map_err(code), stopped());
        let rules =
            system.check_org_change(&tx, &tenant, node, HOURS.key(), Some(&value), vec![]).await;
        assert_eq!(rules.map_err(code), stopped());
        tx.rollback().await.unwrap();
        // Đọc giá trị theo nút: không trả mặc định như thể nút chưa đặt gì.
        assert_eq!(
            system.effective(&tenant, node, HOURS.key()).await.map(drop).map_err(code),
            stopped()
        );

        // Gieo dữ liệu đầu của khách thiếu module, xoá khách mà không gọi hook hay bỏ sót file: đều không được.
        let provisioned = admin.provision(actor(), "acme").await;
        assert_eq!(provisioned.map(drop).map_err(code), stopped());
        // Chia sẻ: key "chỉ các bản ghi đã chọn" vẫn bị đóng với đúng các permission đó (danh sách rỗng là mở hết), và không
        // cấp được chia sẻ nào khi không hỏi được bản ghi ở đâu.
        assert_eq!(shares.shared_permissions(), before);
        assert!(before.contains(&"knot.read".to_owned()));
        let owner = Principal::with_all_permissions(Uuid::from_u128(1));
        let records = [("knot.item".to_owned(), Uuid::from_u128(5), "viewer".to_owned())];
        let prepared = shares.prepare_for_key(&tenant, &owner, &records).await;
        assert_eq!(prepared.map(drop).map_err(code), stopped());
        assert_eq!(registry.shared_storage().map(drop).map_err(code), stopped());

        // Đọc: không trả danh sách rỗng như thật.
        let request = axum::http::Request::get("/api/v1/kernel/records/types")
            .header("authorization", "Bearer admin")
            .header("autoxide-tenant", "acme")
            .body(axum::body::Body::empty())
            .unwrap();
        let answer = router.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert!(resources.knows("knot.item"));
        let badges = resources.badges(&tenant, "knot.item", "1", &owner).await;
        assert_eq!(badges.map(drop).map_err(code), stopped());
        assert_eq!(personal.modules().map(drop).map_err(code), stopped());
        // Không ghi vào tên miền như thể DNS của khách hỏng.
        let verified = domains.verify(actor(), &tenant, domain.id).await;
        assert_eq!(verified.map(drop).map_err(code), stopped());
        let page = PageRequest::first(10, Order::Asc);
        let after = domains.list(&tenant, &page).await.unwrap().data;
        assert_eq!(after, [domain]);
    })
    .await
    .unwrap();
}
