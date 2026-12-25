//! Tin tới người phụ trách: thứ chờ duyệt (role, API key, đơn vị), sự cố (webhook hỏng / bị tắt, SMTP, tên miền, quét file, nhật
//! ký kiểm toán, sự cố dữ liệu), yêu cầu dữ liệu vừa giao, lượt nhập / xuất file xong. Đúng người theo permission và đơn vị,
//! nhiều việc cùng giờ gộp một tin, giao lại không trùng, không ai giữ quyền thì quản trị viên, không lộ dữ liệu cá nhân. Chạy
//! trên SQLite và Postgres.

use super::listeners::{Emitter, record};
use super::*;

use autoxide_kernel::access::Permission;
use autoxide_kernel::event::{Actor, Delivered, Event, EventHandler, EventInfo};
use autoxide_kernel::tenancy::{OrgId, OrgTree, root_of};
use autoxide_kernel::unstable::access::{HolderKind, PermissionHolders};
use autoxide_testkit::FakeHolders;

use crate::service::NotificationsService;
use crate::{approval_notices, incidents, kernel_events, listeners};

/// Permission cùng tên với bản thật; mô tả chép câu đã có bản dịch.
const fn permission(name: &'static str) -> Permission {
    Permission::new(
        name,
        "Send security and transactional notifications of a declared kind to people of the tenant.",
    )
}

const ROLES: Permission = permission("auth.roles.manage");
const KEYS: Permission = permission("auth.api_keys.approve");
const UNITS: Permission = permission("organizations.units.manage");
const SERVICES: Permission = permission("auth.service_accounts.manage");
const SCIM: Permission = permission("auth.scim.manage");
const HOOKS: Permission = permission("webhooks.manage");
const FILES: Permission = permission("files.manage");
const AUDIT: Permission = permission("audit.verify");
const BREACHES: Permission = permission("privacy.breaches.manage");
// Permission của kernel: danh mục của app thật đã có; chỉ cần cái tên để `FakeHolders` khớp.
const SETTINGS: Permission = permission("kernel.settings.manage");
const DOMAINS: Permission = permission("kernel.domains.manage");

/// Người trong test: 1 quản trị viên, 2 Alice, 3 và 4 hai người phụ trách, 5 tài khoản dịch vụ.
const PEOPLE: [(&str, u128); 4] = [("admin", 1), ("alice", 2), ("carol", 3), ("dave", 4)];
const ROBOT: u128 = 5;

struct Fx {
    app: TestApp,
    holders: Arc<FakeHolders>,
    mails: Arc<FakeMailer>,
}

async fn fixture(test: &TestDatabase) -> Fx {
    let mut people: HashMap<Uuid, User> = PEOPLE
        .iter()
        .map(|(name, id)| (Uuid::from_u128(*id), user(*id, &format!("{name}@example.com"))))
        .collect();
    let mut robot = user(ROBOT, "");
    robot.service_account = true;
    people.insert(Uuid::from_u128(ROBOT), robot);
    let people = Arc::new(People(people));
    let holders = Arc::new(FakeHolders::new());
    let mails = Arc::new(FakeMailer::new());
    let mut builder = TestApp::builder(test)
        .provide::<dyn Users>(people.clone() as Arc<dyn Users>)
        .provide::<dyn TenantAdmins>(people as Arc<dyn TenantAdmins>)
        .provide::<dyn Mailer>(mails.clone() as Arc<dyn Mailer>)
        .provide::<dyn PermissionHolders>(holders.clone() as Arc<dyn PermissionHolders>);
    for (name, id) in PEOPLE {
        builder = builder.user(name, id, &[]);
    }
    let about = |name| EventInfo::new(name, "A request deadline.").about_tenant();
    let modules = [
        (
            "auth",
            vec![about(Raw::<0>::NAME), about(Raw::<1>::NAME)],
            vec![ROLES, KEYS, SERVICES, SCIM],
        ),
        ("organizations", vec![about(Raw::<2>::NAME)], vec![UNITS]),
        ("webhooks", vec![], vec![HOOKS]),
        ("files", vec![], vec![FILES]),
        ("audit", vec![], vec![AUDIT]),
        ("privacy", vec![about(Raw::<3>::NAME)], vec![BREACHES]),
    ];
    for (name, events, permissions) in modules {
        builder = builder.module(Emitter { name, events, permissions });
    }
    let app = builder.module(crate::module()).build().await.unwrap();
    Fx { app, holders, mails }
}

/// ID cố định của một đơn vị trong test.
fn unit_id(number: u128) -> Uuid {
    Uuid::from_u128(0xA0 + number)
}

/// Payload tuỳ ý dưới tên `NAME`.
#[derive(serde::Serialize)]
#[serde(transparent)]
struct Raw<const N: usize>(Value);

impl Event for Raw<0> {
    const NAME: &'static str = "auth.role_activation_requested";
}
impl Event for Raw<1> {
    const NAME: &'static str = "auth.api_key_created";
}
impl Event for Raw<2> {
    const NAME: &'static str = "organizations.unit_created";
}
impl Event for Raw<3> {
    const NAME: &'static str = "privacy.request_assigned";
}

impl Fx {
    fn hold(&self, permission: &Permission, unit: Option<Uuid>, who: u128) {
        let tenant = self.app.default_tenant().id();
        let unit = unit.map_or_else(|| root_of(tenant), OrgId::from_uuid);
        self.holders.hold(tenant, permission, unit, Uuid::from_u128(who), HolderKind::Person);
    }

    /// Giao mọi event đã ghi qua bộ phát thật.
    async fn dispatch(&self) {
        let dispatcher = self.app.modules().dispatcher().unwrap();
        while dispatcher.run_once().await.unwrap() > 0 {}
    }

    /// Giao `event` hai lần thẳng vào bên nghe của nó, như khi bộ phát giao lại.
    async fn twice(&self, event: &Delivered) {
        let service = self.app.api::<NotificationsService>().unwrap();
        let name = event.name.as_str();
        let handler: Box<dyn EventHandler> = if incidents::ALL.contains(&name) {
            Box::new(incidents::IncidentListener(service))
        } else if approval_notices::ALL.contains(&name) {
            Box::new(approval_notices::ApprovalListener(service))
        } else if name.starts_with("kernel.") {
            Box::new(kernel_events::FileRunListener(service))
        } else {
            Box::new(listeners::PrivacyRequestAssignedListener(service))
        };
        handler.handle(event).await.unwrap();
        handler.handle(event).await.unwrap();
    }

    fn event(&self, name: &str, payload: Value) -> Delivered {
        let module: &'static str = match name.split('.').next().unwrap() {
            "webhooks" => "webhooks",
            "kernel" => "kernel",
            "organizations" => "organizations",
            _ => "auth",
        };
        Delivered::new(self.app.default_tenant(), module, name.to_owned(), payload)
            .occurred_at(Timestamp::parse_rfc3339("2026-12-24T09:15:00Z").unwrap())
    }

    /// Tiêu đề các tin trong hộp thư của `who`, mới nhất trước (sau khi chạy hết job gửi).
    async fn inbox(&self, who: &str) -> Vec<Value> {
        run_jobs(&self.app).await;
        let (status, page) = call(&self.app, "GET", "/me/inbox?limit=100", who, None).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        page["data"].as_array().unwrap().clone()
    }

    async fn titles(&self, who: &str) -> Vec<String> {
        let rows = self.inbox(who).await;
        rows.iter().map(|row| row["title"].as_str().unwrap().to_owned()).collect()
    }

    /// Số mail đã gửi tới `who`.
    fn mails_to(&self, who: &str) -> usize {
        let address = format!("{who}@example.com");
        self.mails.sent().iter().filter(|mail| mail.to == address).count()
    }
}

/// Nhiều đơn vị chờ duyệt ở hai nhánh: mỗi người duyệt một tin, chỉ về đơn vị trong phạm vi của mình. Đơn vị tạo ra đã dùng
/// được ngay thì không báo.
#[tokio::test]
async fn don_vi_cho_duyet_gop_mot_tin_moi_nguoi_dung_pham_vi() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let tenant = fx.app.default_tenant();
        let units: Vec<Uuid> = (0..5).map(|_| Uuid::now_v7()).collect();
        // Carol duyệt được ba đơn vị đầu, Dave hai đơn vị sau.
        for (index, unit) in units.iter().enumerate() {
            fx.hold(&UNITS, Some(*unit), if index < 3 { 3 } else { 4 });
            let payload = json!({"after": {"org_id": unit, "name": format!("Store {index}\nnow"),
                                            "unit_type": "store", "status": "pending"}});
            record(&tenant, "organizations", None, &Raw::<2>(payload)).await;
        }
        let ready = Uuid::now_v7();
        fx.hold(&UNITS, Some(ready), 2);
        let payload = json!({"after": {"org_id": ready, "name": "Ready", "status": "active"}});
        record(&tenant, "organizations", None, &Raw::<2>(payload)).await;
        fx.dispatch().await;

        // Cả năm event có thể vắt qua mốc giờ (UTC): khi đó tối đa hai tin; thường là một.
        for (who, names) in [("carol", 0..3), ("dave", 3..5)] {
            let rows = fx.inbox(who).await;
            assert!((1..=2).contains(&rows.len()), "{who}: {rows:?}");
            for row in &rows {
                assert_eq!(row["title"], "An organization unit waits for your approval");
                let body = row["body"].as_str().unwrap();
                assert!(
                    names.clone().any(|n| body.contains(&format!("\"Store {n} now\""))),
                    "{body}"
                );
            }
            assert_eq!(fx.mails_to(who), rows.len());
        }
        assert!(fx.inbox("admin").await.is_empty(), "someone in charge was reached");
        assert!(fx.inbox("alice").await.is_empty());
    })
    .await
    .unwrap();
}

/// Xin bật role: báo người giữ `auth.roles.manage` ở nơi của role, không báo chính người xin; tin không chép lý do họ gõ. Người
/// xin là người giữ quyền duy nhất thì quản trị viên nhận.
#[tokio::test]
async fn role_cho_duyet_khong_bao_nguoi_xin() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let tenant = fx.app.default_tenant();
        let unit = Uuid::now_v7();
        fx.hold(&ROLES, Some(unit), 2);
        fx.hold(&ROLES, Some(unit), 3);
        let request = |unit: Uuid| {
            json!({"after": {
                "activation_id": Uuid::now_v7(), "approval_id": Uuid::now_v7(), "user_id": Uuid::from_u128(2),
                "role_id": Uuid::from_u128(77), "role": "Night shift", "org_id": unit, "minutes": 45,
                "reason": "call me at 0912345678", "status": "pending",
            }})
        };
        let actor = Actor::user(Uuid::from_u128(2));
        let event = fx.event("auth.role_activation_requested", request(unit)).actor(actor);
        fx.twice(&event).await;
        // Huỷ rồi xin lại cùng role trong giờ: không thêm tin.
        fx.twice(&fx.event("auth.role_activation_requested", request(unit)).actor(actor)).await;
        let rows = fx.inbox("carol").await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!((&rows[0]["category"], &rows[0]["reason"]), (&json!("security"), &json!("role")));
        let body = rows[0]["body"].as_str().unwrap();
        assert!(body.contains("\"Night shift\"") && body.contains("45 minutes"), "{body}");
        assert!(!body.contains("0912345678"), "{body}");
        assert_eq!(fx.mails_to("carol"), 1);
        assert!(fx.inbox("alice").await.is_empty());
        assert!(fx.inbox("admin").await.is_empty());

        // Người giữ quyền nhờ membership ở đơn vị cha cũng nhận; người của nhánh khác thì không (họ duyệt là từ chối).
        let root = {
            let write = tenant.db().begin_write().await.unwrap();
            let root = OrgTree::insert_root(&write, tenant.id()).await.unwrap();
            for unit in [unit_id(1), unit_id(2)] {
                OrgTree::insert(&write, tenant.id(), OrgId::from_uuid(unit), root, 8).await.unwrap();
            }
            write.commit().await.unwrap();
            root
        };
        fx.hold(&ROLES, Some(root.as_uuid()), 4);
        fx.hold(&ROLES, Some(unit_id(2)), 3);
        fx.twice(&fx.event("auth.role_activation_requested", request(unit_id(1))).actor(actor)).await;
        assert_eq!(fx.inbox("dave").await.len(), 1);
        assert_eq!(fx.inbox("carol").await.len(), 1, "the notice of the other branch");
    })
    .await
    .unwrap();
}

/// Không ai duyệt được ngoài chính người xin: quản trị viên nhận, qua bộ phát thật.
#[tokio::test]
async fn role_cho_duyet_khong_co_nguoi_duyet_thi_bao_quan_tri_vien() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let tenant = fx.app.default_tenant();
        let actor = Actor::user(Uuid::from_u128(2));
        let request = |unit: Uuid| {
            json!({"after": {"approval_id": Uuid::now_v7(), "user_id": Uuid::from_u128(2), "org_id": unit,
                             "role_id": Uuid::from_u128(77), "role": "Night shift", "minutes": 45}})
        };
        // Ở đơn vị khác chỉ Alice (người xin) giữ quyền: quản trị viên nhận. Đi qua bộ phát thật.
        let elsewhere = Uuid::now_v7();
        fx.hold(&ROLES, Some(elsewhere), 2);
        let outbox = autoxide_kernel::event::Outbox::standalone("auth", []);
        let transaction = tenant.db().begin_write().await.unwrap();
        let payload = Raw::<0>(request(elsewhere));
        outbox.record(&transaction, &tenant, actor, None, &payload).await.unwrap();
        transaction.commit().await.unwrap();
        fx.dispatch().await;
        assert_eq!(fx.titles("admin").await, ["A role waits for your approval"]);
        assert!(fx.inbox("alice").await.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn api_key_cho_duyet_bao_nguoi_duyet_mot_tin_moi_nguoi_tao() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        fx.hold(&KEYS, None, 3);
        let key = |owner: u128, status: &str| {
            let after = json!({"user_id": Uuid::from_u128(owner), "name": "Sync of An Nguyen",
                               "prefix": "axk2_ab12", "status": status, "kind": "service"});
            fx.event("auth.api_key_created", json!({"after": after}))
        };
        fx.twice(&key(2, "active")).await;
        assert!(fx.inbox("carol").await.is_empty());
        for _ in 0..4 {
            fx.twice(&key(2, "pending")).await;
        }
        fx.twice(&key(4, "pending")).await;
        let rows = fx.inbox("carol").await;
        assert_eq!(rows.len(), 2, "one for each person who created keys: {rows:?}");
        let body = rows[0]["body"].as_str().unwrap();
        assert!(body.contains("axk2_ab12") && !body.contains("An Nguyen"), "{body}");
        assert!(fx.inbox("admin").await.is_empty());
    })
    .await
    .unwrap();
}

/// Webhook bắt đầu hỏng, rồi bị tắt: người giữ `webhooks.manage` ở đơn vị của endpoint nhận (không phải mọi quản trị viên);
/// endpoint của cả khách thì người giữ ở gốc; không ai giữ thì quản trị viên.
#[tokio::test]
async fn webhook_hong_bao_nguoi_quan_ly_o_nhanh() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let unit = Uuid::now_v7();
        fx.hold(&HOOKS, Some(unit), 3);
        fx.hold(&HOOKS, None, 4);
        let send = async |name: &str, org: Option<Uuid>, endpoint: Uuid| {
            let after = json!({"endpoint_id": endpoint, "url": "https://hooks.example.com", "org_id": org,
                               "failures": 10, "paused_reason": "delivery_failing"});
            let event = fx
                .event(name, json!({"after": after}))
                .subject(Some(format!("webhooks.endpoint:{endpoint}")));
            fx.twice(&event).await;
        };
        let endpoint = Uuid::now_v7();
        send("webhooks.endpoint_failing", Some(unit), endpoint).await;
        send("webhooks.endpoint_paused", Some(unit), endpoint).await;
        assert_eq!(
            fx.titles("carol").await,
            ["A webhook endpoint was turned off", "Deliveries to a webhook endpoint are failing"]
        );
        assert!(fx.inbox("dave").await.is_empty());
        send("webhooks.endpoint_failing", None, Uuid::now_v7()).await;
        assert_eq!(fx.titles("dave").await, ["Deliveries to a webhook endpoint are failing"]);
        assert!(fx.inbox("admin").await.is_empty());
        send("webhooks.endpoint_paused", Some(Uuid::now_v7()), Uuid::now_v7()).await;
        assert_eq!(fx.titles("admin").await, ["A webhook endpoint was turned off"]);
        assert_eq!(fx.titles("carol").await.len(), 2);
    })
    .await
    .unwrap();
}

/// Mỗi sự cố tới đúng người phụ trách, chữ lạ trong payload không thành link hay câu riêng; SMTP hỏng thì không có email.
#[tokio::test]
async fn su_co_khac_bao_dung_nguoi_phu_trach() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let (breach, file) = (Uuid::now_v7(), Uuid::now_v7());
        let cases = [
            (&FILES, "files.scan_failed", json!({"file_id": file, "file": {"name": "salary.xlsx"}}),
             "An uploaded file could not be checked for malware", 1),
            (&AUDIT, "audit.chain_broken", json!({}), "The audit log does not verify", 1),
            (&DOMAINS, "kernel.domain_failed",
             json!({"id": Uuid::now_v7(), "domain": "shop.example.com <a href=x>", "status": "failed"}),
             "A domain of this workspace stopped working", 1),
            (&SETTINGS, "mail.smtp_failing",
             json!({"reason": "mail.smtp_unreachable", "error": "cannot connect to the SMTP server"}),
             "Your mail server does not send mail", 0),
            (&BREACHES, "privacy.breach_recorded",
             json!({"after": {"id": breach, "severity": "high", "authority_due_at": "2026-12-27T09:00:00Z"}}),
             "A personal data breach was recorded", 1),
        ];
        let mut titles = Vec::new();
        for (permission, name, payload, title, mails) in cases {
            // Người vừa ghi sự cố dữ liệu (Dave) cũng giữ quyền: không báo họ.
            fx.hold(permission, None, 3);
            fx.hold(&BREACHES, None, 4);
            let before = fx.mails_to("carol");
            let event = fx.event(name, payload).actor(Actor::user(Uuid::from_u128(4)));
            fx.twice(&event).await;
            titles.insert(0, title.to_owned());
            assert_eq!(fx.titles("carol").await, titles, "{name}");
            assert_eq!(fx.mails_to("carol") - before, mails, "{name}");
        }
        assert!(fx.inbox("dave").await.is_empty());
        assert!(fx.inbox("admin").await.is_empty());
        let rows = fx.inbox("carol").await;
        let bodies: Vec<&str> = rows.iter().map(|row| row["body"].as_str().unwrap()).collect();
        let all = bodies.join("\n");
        assert!(all.contains(&breach.to_string()) && all.contains("2026-12-27 09:00"), "{all}");
        assert!(all.contains(&file.to_string()) && !all.contains("salary"), "{all}");
        assert!(all.contains("cannot connect to the SMTP server") && !all.contains('<'), "{all}");
        // Không ai giữ quyền: quản trị viên nhận, không mất tin.
        fx.holders.forget(fx.app.default_tenant().id(), Uuid::from_u128(3));
        fx.twice(&fx.event("audit.chain_broken", json!({}))).await;
        assert_eq!(fx.titles("admin").await, ["The audit log does not verify"]);
    })
    .await
    .unwrap();
}

/// Key của tài khoản dịch vụ sắp hết hạn: người quản lý ở đơn vị của key hay trên nó, không phải người của nhánh khác. Token
/// SCIM: người quản lý SCIM. Mỗi cái một tin, kể cả nhiều cái cùng giờ; tên do người khác đặt nằm trên một dòng.
#[tokio::test]
async fn key_va_token_sap_het_han_bao_nguoi_quan_ly() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let (north, south) = (unit_id(1), unit_id(2));
        fx.hold(&SERVICES, Some(north), 3);
        fx.hold(&SERVICES, Some(south), 4);
        fx.hold(&SCIM, None, 2);
        let expiring = |name: &str, unit: Option<Uuid>| {
            json!({"after": {"id": Uuid::now_v7(), "user_id": Uuid::from_u128(ROBOT), "org_id": unit,
                             "name": name, "prefix": "axk_12345678", "created_by": Uuid::from_u128(1),
                             "expires_at": "2027-01-10T08:30:00Z"}})
        };
        for name in ["nightly sync", "stock\n\nfeed"] {
            fx.twice(&fx.event("auth.api_key_expiring", expiring(name, Some(north)))).await;
        }
        fx.twice(&fx.event("auth.scim_token_expiring", expiring("Entra", None))).await;
        let title = "An API key of a service account expires soon";
        assert_eq!(fx.titles("carol").await, [title, title]);
        assert_eq!(fx.titles("alice").await, ["A SCIM token expires soon"]);
        assert!(fx.inbox("dave").await.is_empty() && fx.inbox("admin").await.is_empty());
        let rows = fx.inbox("carol").await;
        let body = rows[0]["body"].as_str().unwrap();
        assert!(
            body.contains("\"stock feed\" (axk_12345678)") && body.contains("2027-01-10 08:30"),
            "{body}"
        );
        // Key của cả khách mà không ai giữ quyền ở gốc: quản trị viên.
        fx.twice(&fx.event("auth.api_key_expiring", expiring("root", None))).await;
        assert_eq!(fx.titles("admin").await, [title]);
        assert_eq!(fx.titles("carol").await.len(), 2);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn yeu_cau_du_lieu_vua_giao_bao_nguoi_duoc_giao() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let tenant = fx.app.default_tenant();
        let request = Uuid::now_v7();
        let assigned = |to: u128| {
            json!({"request_id": request, "kind": "delete", "assignee_id": Uuid::from_u128(to),
                   "previous_assignee_id": null, "due_at": "2027-01-10T08:30:00Z"})
        };
        let given = |to: u128, by: u128| {
            fx.event("privacy.request_assigned", assigned(to))
                .actor(Actor::user(Uuid::from_u128(by)))
        };
        // Tự nhận, giao cho tài khoản dịch vụ hay tài khoản đã xoá: không tin.
        for event in [given(3, 3), given(ROBOT, 1), given(0xdead, 1)] {
            fx.twice(&event).await;
        }
        for (who, _) in PEOPLE {
            assert!(fx.inbox(who).await.is_empty(), "{who}");
        }
        // Giao cho Carol, rồi chuyển sang Dave — lần sau đi qua bộ phát thật.
        fx.twice(&given(3, 1)).await;
        record(&tenant, "privacy", None, &Raw::<3>(assigned(4))).await;
        fx.dispatch().await;
        for who in ["carol", "dave"] {
            let rows = fx.inbox(who).await;
            assert_eq!(rows.len(), 1, "{who}: {rows:?}");
            assert_eq!(rows[0]["title"], "A data subject request was assigned to you");
            assert_eq!(rows[0]["reason"], "assigned");
            let body = rows[0]["body"].as_str().unwrap();
            assert!(
                body.contains(&request.to_string()) && body.contains("2027-01-10 08:30"),
                "{body}"
            );
        }
        assert!(fx.inbox("admin").await.is_empty());
    })
    .await
    .unwrap();
}

/// Lượt nhập / xuất xong hay hỏng: báo người bấm, chỉ trong ứng dụng. Event chưa có `requested_by`: không báo, không lỗi.
#[tokio::test]
async fn nhap_xuat_xong_bao_nguoi_bam() {
    TestDatabase::run(async |test| {
        let fx = fixture(test).await;
        let import = |status: &str| {
            json!({"import_id": Uuid::now_v7(), "importer": "notes.notes", "status": status, "dry_run": false,
                   "rows_read": 12, "rows_valid": 11, "rows_failed": 1, "rows_written": 11,
                   "error_code": (status == "failed").then_some("internal")})
        };
        let export = |status: &str| {
            json!({"export_id": Uuid::now_v7(), "exporter": "notes.notes", "status": status, "rows_written": 7,
                   "file_size": 100, "error_code": (status == "failed").then_some("internal")})
        };
        fx.twice(&fx.event("kernel.import_finished", import("succeeded"))).await;
        let mut titles = Vec::new();
        for (name, mut payload, title, text) in [
            ("kernel.import_finished", import("succeeded"), "Import finished: notes.notes", "11 written"),
            ("kernel.import_finished", import("failed"), "Import failed: notes.notes", "(internal)"),
            ("kernel.export_finished", export("succeeded"), "Export ready: notes.notes", "7 rows"),
            ("kernel.export_finished", export("failed"), "Export failed: notes.notes", "(internal)"),
        ] {
            for nobody in [Value::Null, json!(Uuid::from_u128(ROBOT)), json!(Uuid::from_u128(0xdead))] {
                payload["requested_by"] = nobody;
                fx.twice(&fx.event(name, payload.clone())).await;
            }
            payload["requested_by"] = json!(Uuid::from_u128(2));
            fx.twice(&fx.event(name, payload)).await;
            titles.insert(0, title.to_owned());
            let rows = fx.inbox("alice").await;
            assert!(rows[0]["body"].as_str().unwrap().contains(text), "{}", rows[0]);
            assert_eq!(fx.titles("alice").await, titles);
        }
        assert!(fx.inbox("admin").await.is_empty());
        assert!(fx.mails.sent().is_empty());
        // Kernel thật có hai event này: module nghe chúng.
        let app = &fx.app;
        let names: Vec<String> =
            app.modules().events().iter().map(|event| event.name().to_owned()).collect();
        assert!(names.contains(&"kernel.import_finished".to_owned()));
        assert!(names.contains(&"kernel.export_finished".to_owned()));
        assert!(names.contains(&"kernel.domain_failed".to_owned()));
    })
    .await
    .unwrap();
}
