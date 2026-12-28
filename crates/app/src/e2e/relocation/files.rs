//! File đi theo bản ghi giữ nó khi tách / gộp, với `files` thật và nội dung thật trên ổ đĩa: module thử `blog` giữ file
//! trên bài viết của mình như một module ở repo riêng (`Attachments`, `RecordFiles`).

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use autoxide_files::api::{Attachments, RecordFiles, RecordKey, Which};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::pagination::PageRequest;
use autoxide_kernel::tenancy::{OrgId, Relocation};
use autoxide_kernel::unstable::storage::Storage;
use autoxide_testkit::TestResponse;
use futures_util::TryStreamExt as _;

use super::*;

mod again;
mod held;
mod scans;
mod stored;

#[derive(Clone, Default)]
struct Blog(Arc<Mutex<Option<RecordFiles>>>);

impl Blog {
    fn files(&self) -> RecordFiles {
        self.0.lock().unwrap().clone().unwrap()
    }
}

struct CreateBlog;

impl autoxide_kernel::migration::Migration for CreateBlog {
    fn name(&self) -> &'static str {
        "m0001_blog"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("blog_topic")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("org_id"))
                .primary_key(["tenant_id", "id"]),
        );
        plan.create_table(
            Table::new("blog_post")
                .column(schema::uuid("tenant_id"))
                .column(schema::uuid("id"))
                .column(schema::uuid("org_id"))
                .column(schema::uuid_null("topic_id"))
                .primary_key(["tenant_id", "id"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("blog_post");
        plan.drop_table("blog_topic");
    }
}

impl Module for Blog {
    fn manifest(&self) -> Manifest {
        Manifest::new("blog", "Test module: posts with files.")
            .migrations(|| vec![Box::new(CreateBlog)])
            .relocation(
                Relocation::new()
                    .by_org(&["blog_post"])
                    .shared_from_above("blog_topic", &[("blog_post", "topic_id")]),
            )
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        *self.0.lock().unwrap() = Some(RecordFiles::new(context));
        Ok(())
    }
}

struct Site {
    /// Thư mục dữ liệu của app: nội dung file nằm ở `files/tenants/<khách>/files/<file>`.
    dir: std::path::PathBuf,
    app: TestApp,
    blog: Blog,
    north: Uuid,
    /// Bài của nhánh, bài ở lại.
    going: RecordKey,
    staying: RecordKey,
}

const OWNER: Uuid = Uuid::from_u128(2);

impl Site {
    async fn new(test: &TestDatabase) -> Self {
        Self::with(test, Vec::new()).await
    }

    /// Như [`new`](Self::new), thêm `modules`.
    async fn with(test: &TestDatabase, modules: Vec<Box<dyn Module>>) -> Self {
        // Lịch hằng giờ chạy theo ô giờ: bài nào chạy vắt qua đầu giờ thì lượt dọn chen vào giữa các bước. Bắt đầu ngay sau đầu giờ, còn cả giờ để chạy;
        // bài nào cần lượt dọn thì tự vặn đồng hồ.
        let into = test.clock().now().as_unix_seconds().rem_euclid(3600);
        test.clock().advance(autoxide_kernel::time::Duration::from_secs(3600 + 60 - into));
        let dir = std::env::temp_dir().join(format!("autoxide-relocate-{}", Uuid::now_v7()));
        let blog = Blog::default();
        let mut builder = with_modules(builder_at(test, &dir, &["spare", "third"]));
        for module in modules {
            builder = builder.boxed_module(module);
        }
        let app = builder.boxed_module(Box::new(blog.clone())).build().await.unwrap();
        app.skip_relocation_wait().unwrap();
        let a = tenant(&app, "a").await;
        let root = a.id().as_uuid();
        let kind = json!({"code": "store", "name": "Store"});
        let answer = app
            .post("/api/v1/organizations/unit-types")
            .token("owner")
            .header("autoxide-tenant", "a")
            .json(kind)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status_code(), 201, "{}", answer.text());
        let north = unit(&app, root, "North").await;
        let south = unit(&app, root, "South").await;
        let going = post(&a, north).await;
        let staying = post(&a, south).await;
        // `OWNER` là người có thật, tài khoản ở khách nền tảng (không theo lượt tách / gộp nào): không thì lượt quét hằng đêm coi họ đã mất tài
        // khoản và xoá file của họ.
        let platform = app.default_tenant();
        let now = Timestamp::now();
        let row = vec![
            ("tenant_id", platform.id().as_uuid().into()),
            ("id", OWNER.into()),
            ("email", "owner@people.example".into()),
            ("name", "Owner".into()),
            ("created_at", now.into()),
            ("updated_at", now.into()),
            ("search_text", "owner".into()),
            ("name_folded", "owner".into()),
            ("realm", "staff".into()),
            ("kind", "person".into()),
        ];
        one_row::insert(platform.database(), "auth_user", row).await;
        Site { dir, app, blog, north, going, staying }
    }

    async fn tenant(&self, slug: &str) -> TenantContext {
        tenant(&self.app, slug).await
    }

    /// Tải `content` lên khách `a`, gắn vào `records`.
    async fn file(&self, content: &str, records: &[&RecordKey]) -> Uuid {
        let app = &self.app;
        let start = json!({"name": format!("{content}.txt"), "content_type": "text/plain", "size": content.len()});
        let answer = self.send(app.post("/api/v1/files/uploads").json(start)).await;
        assert_eq!(answer.status_code(), 201, "{}", answer.text());
        let id: Uuid = answer.json()["data"]["id"].as_str().unwrap().parse().unwrap();
        let parts = self.send(app.get(&format!("/api/v1/files/uploads/{id}/parts"))).await;
        let url = parts.json()["data"][0]["target"]["url"].as_str().unwrap().to_owned();
        app.put(&url).bytes(content.as_bytes().to_vec()).send().await.unwrap();
        let done = self.send(app.post(&format!("/api/v1/files/uploads/{id}/complete"))).await;
        assert_eq!(done.status_code(), 200, "{}", done.text());
        self.run_the_backup_job().await;
        self.attach("a", id, records).await;
        id
    }

    /// Lượt hoàn tất trong request để lại job dự phòng hẹn sau 2 phút (không còn gì để làm): chạy ngay, để không job hẹn
    /// giờ nào tới hạn giữa một lượt tách / gộp.
    async fn run_the_backup_job(&self) {
        let a = self.tenant("a").await;
        let update = Query::update()
            .table(Alias::new("files_jobs"))
            .value(Alias::new("run_at"), Timestamp::now())
            .and_where(Expr::col(Alias::new("tenant_id")).eq(a.id().as_uuid()))
            .and_where(Expr::col(Alias::new("kind")).eq("files.complete_upload"))
            .and_where(Expr::col(Alias::new("completed_at")).is_null())
            .to_owned();
        a.database().write().execute(&update).await.unwrap();
        settle(&self.app).await;
    }

    async fn attach(&self, slug: &str, id: Uuid, records: &[&RecordKey]) {
        let tenant = self.tenant(slug).await;
        let owner = Principal::with_all_permissions(OWNER).in_tenant(tenant.id());
        for record in records {
            self.attachments().attach(&tenant, &owner, record, id).await.unwrap();
        }
    }

    fn attachments(&self) -> Arc<dyn Attachments> {
        self.app.api::<dyn Attachments>().unwrap()
    }

    async fn send(&self, request: autoxide_testkit::TestRequest<'_>) -> TestResponse {
        request.token("owner").header("autoxide-tenant", "a").send().await.unwrap()
    }

    /// Công khai file, trả địa chỉ.
    async fn publish(&self, id: Uuid) -> String {
        let answer = self.send(self.app.put(&format!("/api/v1/files/{id}/public"))).await;
        assert_eq!(answer.status_code(), 200, "{}", answer.text());
        answer.json()["data"]["url"].as_str().unwrap().to_owned()
    }

    async fn share(&self, id: Uuid) -> String {
        let request = self.app.post(&format!("/api/v1/files/{id}/share-links"));
        let answer = self.send(request.json(json!({"permanent": true}))).await;
        assert_eq!(answer.status_code(), 201, "{}", answer.text());
        answer.json()["data"]["url"].as_str().unwrap().to_owned()
    }

    /// Người lạ mở `url`: nội dung, hay mã lỗi.
    async fn open(&self, url: &str) -> Result<String, u16> {
        let answer = self.app.get(url).send().await.unwrap();
        let status = answer.status_code().as_u16();
        if status == 200 { Ok(answer.text()) } else { Err(status) }
    }

    /// Các file của `record` ở khách `slug` mở được, kèm nội dung đọc qua bản ghi.
    async fn held(&self, slug: &str, record: &RecordKey) -> BTreeSet<String> {
        let tenant = self.tenant(slug).await;
        let page = PageRequest::first(50, autoxide_kernel::pagination::Order::Asc);
        let files = self.attachments().list(&tenant, record, &page).await.unwrap();
        let mut found = BTreeSet::new();
        for file in files.data {
            let opened = self.attachments().open(&tenant, record, file.id).await.unwrap();
            let content: Vec<_> = opened.content.try_collect().await.unwrap();
            found.insert(String::from_utf8(content.concat()).unwrap());
        }
        found
    }

    /// Khoá nội dung ở nơi lưu của khách `id`.
    async fn stored(&self, id: Uuid) -> BTreeSet<String> {
        let store = self.app.api::<dyn Storage>().unwrap();
        let prefix = format!("tenants/{id}/");
        let keys = store.keys_with_prefix(&prefix).await.unwrap();
        keys.iter().map(|key| key.trim_start_matches(&prefix).to_owned()).collect()
    }

    /// Một ảnh thu nhỏ của file ở khách `slug` (dòng và nội dung); trả khoá nội dung.
    async fn thumbnail(&self, slug: &str, file: Uuid) -> String {
        let tenant = self.tenant(slug).await;
        let (owner, id) = (tenant.id().as_uuid(), Uuid::now_v7());
        let row = vec![
            ("tenant_id", owner.into()),
            ("id", id.into()),
            ("file_id", file.into()),
            ("size", 64i64.into()),
            ("content_type", "image/jpeg".into()),
            ("bytes", 3i64.into()),
            ("width", 64i64.into()),
            ("height", 64i64.into()),
            ("sha256", "0".repeat(64).into()),
            ("created_at", Timestamp::now().into()),
        ];
        one_row::insert(tenant.database(), "files_variants", row).await;
        let key = format!("files-variants/{file}/64-{id}");
        let content = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"jpg"))]);
        let store = self.app.api::<dyn Storage>().unwrap();
        store.put(&format!("tenants/{owner}/{key}"), Box::pin(content)).await.unwrap();
        key
    }

    /// Công khai theo địa chỉ mà khách `slug` cấp hôm nay.
    async fn public_at(&self, slug: &str, id: Uuid) -> bool {
        let tenant = self.tenant(slug).await;
        let files = self.app.api::<dyn autoxide_files::api::Files>().unwrap();
        let urls = files.public_files(&tenant, &[id]).await.unwrap();
        match urls.get(&id) {
            Some(file) => self.open(&file.url).await.is_ok(),
            None => false,
        }
    }

    async fn split(&self) {
        self.split_off("a", self.north, "a-north", "spare").await;
    }

    async fn split_off(&self, from: &str, unit: Uuid, slug: &str, placement: &str) {
        settle(&self.app).await;
        quiet_split(&self.app, from, OrgId::from_uuid(unit), slug, placement).await;
    }

    /// Lúc bản của khách `slug` vào thùng rác; `None`: còn sống.
    async fn binned_at(&self, slug: &str, id: Uuid) -> Option<Timestamp> {
        let tenant = self.tenant(slug).await;
        let select = Query::select()
            .column(Alias::new("deleted_at"))
            .from(Alias::new("files_file"))
            .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.id().as_uuid()))
            .and_where(Expr::col(Alias::new("id")).eq(id))
            .to_owned();
        let row = tenant.database().write().query_one(&select).await.unwrap().unwrap();
        row.try_get("", "deleted_at").unwrap()
    }

    /// Khách `a` xoá hẳn bản của mình.
    async fn destroy(&self, id: Uuid) {
        for path in [format!("/api/v1/files/{id}"), format!("/api/v1/files/trash/{id}")] {
            let answer = self.send(self.app.delete(&path)).await;
            assert_eq!(answer.status_code(), 204, "{}", answer.text());
        }
    }

    async fn merge(&self) {
        let root = self.tenant("a").await.id().as_uuid();
        quiet_merge(&self.app, "a-north", "a", OrgId::from_uuid(root)).await;
        self.app.registry().invalidate(TenantId::from_uuid(self.north));
    }

    async fn plan(&self, input: &RelocationInput) -> Value {
        settle(&self.app).await;
        let service = self.app.api::<TenantRelocations>().unwrap();
        serde_json::to_value(service.plan(input, Language::En).await.unwrap()).unwrap()
    }

    fn splitting(&self) -> RelocationInput {
        RelocationInput::new(RelocationKind::Split, "a", "A test splits a branch.")
            .org_id(Some(self.north))
            .slug(Some("a-north".to_owned()))
            .name(Some("A North".to_owned()))
            .placement(Some("spare".to_owned()))
    }
}

async fn post(tenant: &TenantContext, org: Uuid) -> RecordKey {
    let id = Uuid::now_v7();
    let row = vec![
        ("tenant_id", tenant.id().as_uuid().into()),
        ("id", id.into()),
        ("org_id", org.into()),
    ];
    one_row::insert(tenant.database(), "blog_post", row).await;
    RecordKey::new("blog.post", id).unwrap()
}

fn contents(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[tokio::test]
async fn files_go_with_the_records_that_hold_them() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (going, staying) = (&site.going, &site.staying);
        let a = site.tenant("a").await;
        let root = a.id().as_uuid();
        let own = site.file("own", &[going]).await;
        let both = site.file("both", &[going, staying]).await;
        let kept = site.file("kept", &[staying]).await;
        let loose = site.file("loose", &[]).await;
        // Bài ở lại nêu đích danh `ordered` phải ẩn; bài của nhánh ẩn cả bài, `quiet` vẫn mở nhờ bài ở lại.
        let ordered = site.file("ordered", &[going, staying]).await;
        let quiet_post = post(&a, site.north).await;
        let quiet = site.file("quiet", &[&quiet_post, staying]).await;
        let binned = site.file("binned", &[going]).await;
        let mut public = Vec::new();
        for id in [own, both, kept, loose, ordered, quiet] {
            public.push(site.publish(id).await);
        }
        let (own_link, both_link) = (site.share(own).await, site.share(both).await);
        let ordered_link = site.share(ordered).await;
        let (own_small, both_small) =
            (site.thumbnail("a", own).await, site.thumbnail("a", both).await);
        let files = site.blog.files();
        files.hide(&a, Actor::system(), staying, Which::Only(&[ordered])).await.unwrap();
        files.hide(&a, Actor::system(), &quiet_post, Which::All).await.unwrap();
        let answer = site.send(site.app.delete(&format!("/api/v1/files/{binned}"))).await;
        assert_eq!(answer.status_code(), 204, "{}", answer.text());

        // Kích thước ảnh nằm trên dòng file: đi theo cả file rời hẳn lẫn file được chép.
        let sized = Query::update()
            .table(Alias::new("files_file"))
            .value(Alias::new("width"), 640i64)
            .value(Alias::new("height"), 480i64)
            .and_where(Expr::col(Alias::new("id")).is_in([own, both]))
            .to_owned();
        a.database().write().execute(&sized).await.unwrap();

        let plan = site.plan(&site.splitting()).await;
        assert_eq!(plan["ready"], json!(true), "{plan}");
        let row = |name: &str| {
            let tables = plan["tables"].as_array().unwrap();
            let table = tables.iter().find(|table| table["table"] == json!(name)).unwrap();
            (table["rows"].as_u64().unwrap(), table["kept"].as_u64().unwrap())
        };
        assert_eq!(row("files_file"), (5, 3), "{plan}");
        assert_eq!(row("files_attachments"), (5, 0), "{plan}");
        assert_eq!(row("files_share_links"), (1, 0), "{plan}");
        let codes: Vec<&str> = plan["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|warning| warning["code"].as_str())
            .filter(|code| code.starts_with("files."))
            .collect();
        assert_eq!(codes, ["files.split_owners_left", "files.split_publications_ended"], "{plan}");

        site.split().await;
        let north = site.tenant("a-north").await;
        assert_eq!(site.held("a-north", going).await, contents(&["both", "ordered", "own"]));
        assert_eq!(site.held("a", staying).await, contents(&["both", "kept", "ordered", "quiet"]));
        // Nội dung: mỗi khách một bản riêng, khách nguồn không giữ bản của file đã đi.
        let names = |ids: &[Uuid]| -> BTreeSet<String> {
            ids.iter().map(|id| format!("files/{id}")).collect()
        };
        let mut there = names(&[own, both, ordered, quiet, binned]);
        there.extend([own_small, both_small.clone()]);
        assert_eq!(site.stored(site.north).await, there);
        let mut here = names(&[both, kept, loose, ordered, quiet]);
        here.insert(both_small);
        assert_eq!(site.stored(root).await, here);
        // Công khai: như trước, trừ lệnh ẩn mất cùng liên kết (thôi hẳn) và file chỉ còn bản ghi đang ẩn (giữ lại).
        for (id, at_north, at_source) in [
            (own, true, false),
            (both, true, true),
            (kept, false, true),
            (loose, false, true),
            (ordered, false, false),
            (quiet, false, true),
        ] {
            assert_eq!(site.public_at("a-north", id).await, at_north, "{id} at the new tenant");
            assert_eq!(site.public_at("a", id).await, at_source, "{id} at the source");
        }
        let api = site.app.api::<dyn autoxide_files::api::Files>().unwrap();
        for (tenant, id) in [(&north, own), (&north, both), (&a, both)] {
            let file = api.public_files(tenant, &[id]).await.unwrap().remove(&id).unwrap();
            assert_eq!((file.width, file.height), (Some(640), Some(480)), "{id}");
            // Địa chỉ của chính khách trả lời, ảnh thu nhỏ của bản nó giữ.
            assert!(file.url.contains(&tenant.id().as_uuid().simple().to_string()), "{}", file.url);
            assert_eq!(file.thumbnails.len(), 1, "{id}");
            assert_eq!(site.open(&file.thumbnails[0].url).await, Ok("jpg".to_owned()), "{id}");
        }
        // Địa chỉ và link cấp trước lúc tách.
        assert_eq!(site.open(&public[0]).await, Ok("own".to_owned()));
        assert_eq!(site.open(&public[1]).await, Ok("both".to_owned()));
        assert_eq!(site.open(&public[4]).await, Err(404));
        assert_eq!(site.open(&own_link).await, Ok("own".to_owned()));
        assert_eq!(site.open(&both_link).await, Ok("both".to_owned()));
        assert_eq!(site.open(&ordered_link).await, Err(404));
        // Người tải lên không sang: file ở khách mới không còn chủ; ở khách nguồn vẫn của người đó.
        let owners: Vec<Uuid> =
            one_row::values(north.database(), "files_file", "owner_id", site.north).await;
        assert_eq!(owners, vec![Uuid::nil(); 5]);
        let owners: Vec<Uuid> = one_row::values(a.database(), "files_file", "owner_id", root).await;
        assert_eq!(owners, vec![OWNER; 5]);

        // Chủ bản ghi ở khách mới mở lại bài đang ẩn: file của bài lại công khai, chỉ ở khách mới.
        files.show(&north, Actor::system(), &quiet_post, Which::All).await.unwrap();
        assert!(site.public_at("a-north", quiet).await);
        // Khách nguồn xoá hẳn bản của mình: bản của khách mới còn nguyên, địa chỉ cũ của khách nguồn không sống lại nhờ
        // bản đó.
        site.destroy(both).await;
        assert_eq!(site.open(&public[1]).await, Err(404));
        assert_eq!(site.open(&both_link).await, Err(404));
        assert!(site.public_at("a-north", both).await);
        assert_eq!(site.held("a-north", going).await, contents(&["both", "ordered", "own"]));
    })
    .await
    .unwrap();
}

/// Gộp ngược: file hai bên cùng có giữ dòng của khách nhận, nhưng lệnh ẩn và việc còn dùng ở khách bị gộp không mất, và
/// không file nào thành công khai vì gộp.
#[tokio::test]
async fn merging_back_keeps_restrictions_and_files_in_use() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let (going, staying) = (&site.going, &site.staying);
        let own = site.file("own", &[going]).await;
        let hidden = site.file("hidden", &[going, staying]).await;
        let private = site.file("private", &[going, staying]).await;
        let binned = site.file("binned", &[going, staying]).await;
        let own_public = site.publish(own).await;
        for id in [hidden, private, binned] {
            site.publish(id).await;
        }
        site.split().await;
        let north = site.tenant("a-north").await;
        let files = site.blog.files();
        files.hide(&north, Actor::system(), going, Which::Only(&[hidden])).await.unwrap();
        for request in [
            site.app.delete(&format!("/api/v1/files/{private}/public")),
            site.app.delete(&format!("/api/v1/files/{binned}")),
        ] {
            let answer = site.send(request).await;
            assert_eq!(answer.status_code(), 204, "{}", answer.text());
        }
        // Mỗi bên tự dựng ảnh thu nhỏ của file chung: không thành xung đột, ảnh của khách nhận ở lại.
        let small = site.thumbnail("a", private).await;
        site.thumbnail("a-north", private).await;
        settle(&site.app).await;
        let merging = RelocationInput::new(RelocationKind::Merge, "a-north", "Back.")
            .into(Some("a".to_owned()))
            .under_org(Some(site.tenant("a").await.id().as_uuid()));
        let plan = site.plan(&merging).await;
        assert_eq!(plan["ready"], json!(true), "{plan}");
        let left = plan["warnings"].as_array().unwrap().iter();
        assert_eq!(
            left.filter(|warning| warning["code"] == "files.merge_publications_left_out").count(),
            1,
            "{plan}"
        );
        let moved_public = {
            let urls = site.app.api::<dyn autoxide_files::api::Files>().unwrap();
            urls.public_files(&north, &[own]).await.unwrap()[&own].url.clone()
        };

        // Chỉ khách bị gộp biết kích thước ảnh của file chung.
        let sized = Query::update()
            .table(Alias::new("files_file"))
            .value(Alias::new("width"), 640i64)
            .value(Alias::new("height"), 480i64)
            .and_where(Expr::col(Alias::new("id")).eq(hidden))
            .to_owned();
        north.database().write().execute(&sized).await.unwrap();

        site.merge().await;
        let everything = contents(&["binned", "hidden", "own", "private"]);
        assert_eq!(site.held("a", going).await, everything);
        assert_eq!(site.held("a", staying).await, contents(&["binned", "hidden", "private"]));
        assert!(site.public_at("a", own).await);
        for id in [hidden, private, binned] {
            assert!(!site.public_at("a", id).await, "{id}");
        }
        let a = site.tenant("a").await;
        let rows: Vec<Uuid> =
            one_row::values(a.database(), "files_variants", "id", a.id().as_uuid()).await;
        assert_eq!(rows.len(), 1);
        assert!(small.ends_with(&rows[0].to_string()), "{small}");
        // Địa chỉ cấp ở khách nào cũng dẫn tới khách nhận.
        assert_eq!(site.open(&own_public).await, Ok("own".to_owned()));
        assert_eq!(site.open(&moved_public).await, Ok("own".to_owned()));
        // Bản ghi của nhánh thôi ẩn: chỉ lúc đó file mở lại.
        files.show(&a, Actor::system(), going, Which::All).await.unwrap();
        assert!(site.public_at("a", hidden).await);
        let api = site.app.api::<dyn autoxide_files::api::Files>().unwrap();
        let shown = api.public_files(&a, &[hidden]).await.unwrap().remove(&hidden).unwrap();
        assert_eq!((shown.width, shown.height), (Some(640), Some(480)));
        assert_eq!(site.stored(site.north).await, BTreeSet::new());
    })
    .await
    .unwrap();
}

/// Tiến trình chết sau khi bước dọn xoá dòng mà chưa xoá nội dung: chạy lại xoá nốt nội dung của file đã đi, không đụng
/// nội dung của file khách nguồn còn giữ.
#[tokio::test]
async fn a_clean_step_run_again_removes_only_what_left() {
    TestDatabase::run(async |test| {
        let site = Site::new(test).await;
        let own = site.file("own", &[&site.going]).await;
        let both = site.file("both", &[&site.going, &site.staying]).await;
        settle(&site.app).await;
        let root = site.tenant("a").await.id().as_uuid();
        let service = site.app.api::<TenantRelocations>().unwrap();
        quiet(&site.app, &["a"]).await;
        let started = service.start(Actor::system(), &site.splitting(), None, false).await.unwrap();
        settle(&site.app).await;
        while service.step(started.id, "first").await.unwrap().state != "cleaned" {}
        assert_eq!(site.stored(root).await, contents(&[&format!("files/{both}")]));
        let store = site.app.api::<dyn Storage>().unwrap();
        let again = futures_util::stream::iter([Ok(bytes::Bytes::from_static(b"own"))]);
        store.put(&format!("tenants/{root}/files/{own}"), Box::pin(again)).await.unwrap();
        let rewind = Query::update()
            .table(Alias::new("kernel_relocations"))
            .value(Alias::new("state"), "switched")
            .and_where(Expr::col(Alias::new("id")).eq(started.id))
            .to_owned();
        site.app.database().write().execute(&rewind).await.unwrap();
        assert_eq!(service.run(started.id, "second").await.unwrap().state, "done");
        assert_eq!(site.stored(root).await, contents(&[&format!("files/{both}")]));
        assert_eq!(site.held("a", &site.staying).await, contents(&["both"]));
        assert_eq!(site.held("a-north", &site.going).await, contents(&["both", "own"]));
    })
    .await
    .unwrap();
}
