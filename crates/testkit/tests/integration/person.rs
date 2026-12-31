//! Đồ thử ổn định về một người: xuất / xoá dữ liệu cá nhân qua đúng các sổ core hỏi, phiên đăng nhập đã lâu, lùi rồi
//! nâng lại migration trên database đang có dữ liệu. Chỉ dùng API ổn định (module ngoài không cần `unstable`).

use std::sync::Arc;

use autoxide_kernel::access::{Permission, Principal, Risk};
use autoxide_kernel::db::{Queries as _, Record, RecordInfo, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::mcp::{NoInput, Tool};
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Migration, Plan};
use autoxide_kernel::module::{DormantContext, Manifest, Module, StartContext};
use autoxide_kernel::privacy::{PersonalData, Subject, SubjectData, USER_DELETED, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_testkit::mcp::CallToolRequestParams;
use autoxide_testkit::{TestApp, TestDatabase, signed_in_long_ago};
use serde_json::{Value, json};
use uuid::Uuid;

const READ: Permission = Permission::new("testkit.read", "Read wallets.");
const WIPE: Permission =
    Permission::new("testkit.wipe", "Wipe wallets.").with_risk(Risk::Destructive);

const ADA: Uuid = Uuid::from_u128(0xada);
const BOB: Uuid = Uuid::from_u128(0xb0b);

/// Một thẻ: của tài khoản (`user_id`) hay của người không có tài khoản (`email`).
#[derive(Record, Clone, Debug)]
#[record(table = "testkit_card", scope = tenant)]
struct Card {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    user_id: Option<Uuid>,
    email: Option<String>,
    label: String,
}

struct CreateCard;

impl Migration for CreateCard {
    fn name(&self) -> &'static str {
        "m0001_create_card"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("testkit_card")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid_null("user_id"))
                .column(schema::string_len_null("email", 200))
                .column(schema::string_len("label", 50)),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("testkit_card");
    }
}

struct AddColour;

impl Migration for AddColour {
    fn name(&self) -> &'static str {
        "m0002_card_colour"
    }

    fn up(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("testkit_card").add_column(schema::text_null("colour")));
    }

    fn down(&self, plan: &mut Plan) {
        plan.alter_table(Alter::table("testkit_card").drop_column("colour"));
    }
}

fn labels(cards: Vec<Card>) -> Value {
    json!(cards.into_iter().map(|card| card.label).collect::<Vec<_>>())
}

/// Phần dữ liệu cá nhân của module: xuất theo tài khoản, theo địa chỉ thư, xoá khi tài khoản bị xoá.
struct Cards;

#[autoxide_kernel::async_trait]
impl PersonalData for Cards {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let read = tenant.db().read_latest();
        let cards = read.find::<Card>().filter(Card::USER_ID.eq(Some(user_id))).all().await?;
        Ok(labels(cards))
    }
}

fn address(subject: &Subject) -> Option<String> {
    match subject {
        Subject::Email(email) => Some(email.clone()),
        _ => None,
    }
}

#[autoxide_kernel::async_trait]
impl SubjectData for Cards {
    async fn export(&self, tenant: &TenantContext, subject: &Subject) -> Result<Value, Error> {
        let Some(email) = address(subject) else { return Ok(Value::Null) };
        let read = tenant.db().read_latest();
        let cards = read.find::<Card>().filter(Card::EMAIL.eq(Some(email))).all().await?;
        Ok(labels(cards))
    }

    async fn erase(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
        let Some(email) = address(subject) else { return Ok(()) };
        let write = tenant.db().begin_write().await?;
        write.delete::<Card>().filter(Card::EMAIL.eq(Some(email))).exec().await?;
        write.commit().await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for Cards {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user) = deleted_user(event) else { return Ok(()) };
        if event.subject.as_deref() != Some(format!("auth.user:{user}").as_str()) {
            return Err(Error::internal("the deletion does not name the account"));
        }
        let write = event.tenant.db().begin_write().await?;
        write.delete::<Card>().filter(Card::USER_ID.eq(Some(user))).exec().await?;
        write.commit().await
    }
}

struct Wallet;

impl Module for Wallet {
    fn manifest(&self) -> Manifest {
        Manifest::new("testkit", "")
            .permissions([READ, WIPE])
            .records([RecordInfo::of::<Card>()])
            .migrations(|| vec![Box::new(CreateCard), Box::new(AddColour)])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.contribute::<dyn PersonalData>(Arc::new(Cards))?;
        context.contribute::<dyn SubjectData>(Arc::new(Cards))?;
        context.subscribe(Subscription::new(USER_DELETED, Arc::new(Cards)))?;
        let tool = |name, permission| {
            Tool::new(name, "Do it.", |_: TenantContext, _: Principal, _: NoInput| async {
                Ok::<_, Error>(json!({}))
            })
            .requires(permission)
        };
        context.tools(vec![tool("look", READ), tool("wipe", WIPE)])
    }

    fn dormant(&self, context: &mut DormantContext<'_>) -> Result<(), Error> {
        context.personal_data(Arc::new(Cards))?;
        context.subject_data(Arc::new(Cards))?;
        context.on_user_deleted(Arc::new(Cards))
    }
}

async fn fill(tenant: &TenantContext) {
    let write = tenant.db().begin_write().await.unwrap();
    for (user_id, email, label) in [
        (Some(ADA), None, "ada"),
        (Some(BOB), None, "bob"),
        (None, Some("guest@example.com"), "guest"),
    ] {
        let card = Card {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            user_id,
            email: email.map(str::to_owned),
            label: label.to_owned(),
        };
        write.insert(card).exec().await.unwrap();
    }
    write.commit().await.unwrap();
}

async fn count(tenant: &TenantContext) -> i64 {
    tenant.db().read_latest().find::<Card>().count().await.unwrap()
}

#[tokio::test]
async fn xuat_va_xoa_du_lieu_cua_mot_nguoi_qua_dung_cac_so() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Wallet).build().await.unwrap();
        let tenant = app.default_tenant();
        fill(&tenant).await;

        let data = app.export_personal_data(&tenant, ADA).await.unwrap();
        assert_eq!(data["testkit"], json!(["ada"]));
        let guest = Subject::Email("  Guest@Example.com ".to_owned());
        let data = app.export_subject_data(&tenant, &guest).await.unwrap();
        assert_eq!(
            data["testkit"],
            json!(["guest"]),
            "địa chỉ được chuẩn hoá như module `privacy`"
        );

        // Không cần module tài khoản; gọi lại cũng được.
        for _ in 0..2 {
            let received = app.erase_personal_data(&tenant, ADA).await.unwrap();
            assert!(received.contains(&"testkit"), "{received:?}");
        }
        assert_eq!(app.export_personal_data(&tenant, ADA).await.unwrap()["testkit"], json!([]));
        assert_eq!(
            app.export_personal_data(&tenant, BOB).await.unwrap()["testkit"],
            json!(["bob"])
        );

        assert!(app.erase_subject_data(&tenant, &guest).await.unwrap().contains(&"testkit"));
        assert_eq!(count(&tenant).await, 1, "chỉ còn thẻ của Bob");
        let user = Subject::User(BOB);
        assert!(app.export_subject_data(&tenant, &user).await.is_err());
        assert!(app.erase_subject_data(&tenant, &user).await.is_err());
        assert_eq!(count(&tenant).await, 1);
    })
    .await
    .unwrap();
}

/// Module đang tắt vẫn được hỏi, nơi bảng của nó còn: như server.
#[tokio::test]
async fn module_tat_cung_duoc_xoa() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module_turned_off(Wallet).build().await.unwrap();
        let tenant = app.default_tenant();
        // Chưa có bảng: không có dữ liệu, không lỗi, và không tính là đã nhận.
        let received = app.erase_personal_data(&tenant, ADA).await.unwrap();
        assert!(!received.contains(&"testkit"), "{received:?}");
        // Một bản đang bật (cùng database) để lại bảng và dữ liệu.
        let running = TestApp::builder(test).module(Wallet).build().await.unwrap();
        fill(&running.default_tenant()).await;
        let data = app.export_personal_data(&tenant, ADA).await.unwrap();
        assert_eq!(data["testkit"], json!(["ada"]));
        let received = app.erase_personal_data(&tenant, ADA).await.unwrap();
        assert!(received.contains(&"testkit"), "{received:?}");
        assert_eq!(count(&tenant).await, 2);
    })
    .await
    .unwrap();
}

/// Một module nhận event xoá rồi hỏng: trả lỗi, hay panic.
struct Broken {
    name: &'static str,
    panics: bool,
}

struct Fails {
    panics: bool,
}

#[autoxide_kernel::async_trait]
impl EventHandler for Fails {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        assert!(!self.panics, "handler panics");
        // Chủ thể của event là người tự xoá: như server.
        assert_eq!(event.actor.user_id, deleted_user(event));
        Err(Error::internal("handler fails"))
    }
}

impl Module for Broken {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.name, "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let handler = Arc::new(Fails { panics: self.panics });
        context.subscribe(Subscription::new(USER_DELETED, handler))
    }
}

/// Handler hỏng không bị che, và không chặn module đứng sau.
#[tokio::test]
async fn handler_hong_thi_loi_neu_ten_va_module_khac_van_xoa() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .module(Broken { name: "fails", panics: false })
            .module(Broken { name: "panics", panics: true })
            .module(Wallet)
            .build()
            .await
            .unwrap();
        let tenant = app.default_tenant();
        fill(&tenant).await;
        let error = app.erase_personal_data(&tenant, ADA).await.unwrap_err().to_string();
        assert!(error.contains("`fails`") && error.contains("`panics`"), "{error}");
        assert_eq!(app.export_personal_data(&tenant, ADA).await.unwrap()["testkit"], json!([]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn lui_roi_nang_lai_migration_tren_du_lieu_that() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Wallet).build().await.unwrap();
        let tenant = app.default_tenant();
        fill(&tenant).await;
        assert_eq!(app.migrate_up().await.unwrap(), Vec::<String>::new());

        let reverted = app.migrate_down("testkit", 1).await.unwrap();
        assert_eq!(reverted, ["testkit/m0002_card_colour"]);
        assert_eq!(count(&tenant).await, 3, "dữ liệu còn nguyên");
        assert_eq!(app.migrate_up().await.unwrap(), ["testkit/m0002_card_colour"]);
        assert_eq!(count(&tenant).await, 3);

        let reverted = app.migrate_down("testkit", 5).await.unwrap();
        assert_eq!(reverted, ["testkit/m0002_card_colour", "testkit/m0001_create_card"]);
        assert!(tenant.db().read_latest().find::<Card>().count().await.is_err());
        app.migrate_up().await.unwrap();
        assert_eq!(count(&tenant).await, 0);
        assert!(app.migrate_down("nothing", 1).await.is_err());
    })
    .await
    .unwrap();
}

/// Nâng từng bước của một module: dừng được giữa hai migration để ghi dữ liệu đúng dạng lúc đó, module khác không bị đụng.
#[tokio::test]
async fn nang_dung_mot_so_buoc_cua_mot_module() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test).module(Wallet).build().await.unwrap();
        let tenant = app.default_tenant();
        app.migrate_down("testkit", 2).await.unwrap();
        let kernel = app.migrate_down("kernel", 1).await.unwrap();

        assert_eq!(app.migrate_up_steps("testkit", 0).await.unwrap(), Vec::<String>::new());
        let first = app.migrate_up_steps("testkit", 1).await.unwrap();
        assert_eq!(first, ["testkit/m0001_create_card"]);
        fill(&tenant).await;
        // Xin nhiều hơn số còn chờ: áp hết phần của module đó, và chỉ của nó.
        let rest = app.migrate_up_steps("testkit", 9).await.unwrap();
        assert_eq!(rest, ["testkit/m0002_card_colour"]);
        assert_eq!(count(&tenant).await, 3, "dữ liệu ghi giữa hai bước còn nguyên");
        assert_eq!(app.migrate_up_steps("testkit", 1).await.unwrap(), Vec::<String>::new());
        assert_eq!(app.migrate_up().await.unwrap(), kernel);
        assert!(app.migrate_up_steps("nothing", 1).await.is_err());
    })
    .await
    .unwrap();
}

/// Phiên đã lâu: permission phá huỷ và permission khách đánh dấu nhạy cảm đòi xác nhận lại, còn lại chạy.
#[tokio::test]
async fn phien_dang_nhap_da_lau_phai_xac_nhan_lai() {
    TestDatabase::run(async |test| {
        let person =
            |id| Principal::new(id, ["testkit.read".to_owned(), "testkit.wipe".to_owned()]);
        let app = TestApp::builder(test)
            .module(Wallet)
            .principal("fresh", person(ADA))
            .principal("old", signed_in_long_ago(person(BOB), &[]))
            .principal("marked", signed_in_long_ago(person(BOB), &["testkit.read"]))
            .build()
            .await
            .unwrap();
        for (token, tool, code) in [
            ("fresh", "testkit.look", None),
            ("fresh", "testkit.wipe", None),
            ("old", "testkit.look", None),
            ("old", "testkit.wipe", Some("step_up_required")),
            ("marked", "testkit.look", Some("step_up_required")),
        ] {
            let client = app.mcp(token).await.unwrap();
            let params = CallToolRequestParams::new(tool);
            let answer = client.call_tool(params).await.unwrap();
            let body = answer.structured_content.unwrap_or_default();
            assert_eq!(body["code"].as_str(), code, "{token} {tool}: {body}");
        }
        let old = signed_in_long_ago(person(BOB), &[]);
        assert_eq!(old.require_fresh(&READ).unwrap_err().code(), "step_up_required");
    })
    .await
    .unwrap();
}
