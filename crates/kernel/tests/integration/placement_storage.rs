//! Nơi lưu file riêng của placement: đặt / bỏ bằng `Placements`, lưu mã
//! hoá, API không bao giờ trả khoá bí mật; khách trên placement đó lưu file ở nơi lưu riêng
//! (`TenantStorage` tự chọn); dời khách sang placement có nơi lưu riêng chép file sang đó và xoá ở
//! nguồn, `keep_source` giữ lại, `purge` xoá bản sao; hai cấu hình cùng một chỗ thì không chép, không
//! xoá. Chạy trên cả SQLite và Postgres (placement là một database thêm cùng loại).

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use autoxide_kernel::config::DatabaseBackend;
use autoxide_kernel::db::AllTenantsTx;
use autoxide_kernel::event::Actor;
use autoxide_kernel::host::tenancy::Placements;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::stream::ByteStream;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::db::SqlQueries as _;
use autoxide_kernel::unstable::storage::{
    S3Location, Storage, StorageLocation, StorageOpener, TenantStorage,
};
use autoxide_kernel::unstable::tenancy::{NewTenant, TenantAdmin, TenantMoves};
use autoxide_testkit::http::Method;
use autoxide_testkit::{MemoryStorage, MemoryStorageOpener, TestApp, TestDatabase, all_tenants};
use futures_util::{StreamExt as _, TryStreamExt as _};
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};

struct World {
    app: TestApp,
    shared: Arc<MemoryStorage>,
    opener: MemoryStorageOpener,
}

async fn world(test: &TestDatabase) -> World {
    let shared = Arc::new(MemoryStorage::new());
    let opener = MemoryStorageOpener::new();
    let shared_api: Arc<dyn Storage> = shared.clone();
    let opener_api: Arc<dyn StorageOpener> = Arc::new(opener.clone());
    let app = TestApp::builder(test)
        // Dời chờ TTL cache + thời gian tối đa của request: test bỏ qua bằng `skip_move_wait`.
        .setting("AUTOXIDE_TENANCY_CACHE_SECONDS", "1")
        .provide::<dyn Storage>(shared_api)
        .provide::<dyn StorageOpener>(opener_api)
        .tenant("a")
        .placement("spare")
        .user("platform", 1, &["kernel.placements.read", "kernel.tenants.move"])
        .build()
        .await
        .unwrap();
    World { app, shared, opener }
}

impl World {
    fn placements(&self) -> Placements {
        autoxide_kernel::host::tenancy::placements(self.app.modules(), self.app.registry()).unwrap()
    }

    fn moves(&self) -> Arc<TenantMoves> {
        self.app.api::<TenantMoves>().unwrap()
    }

    async fn tenant(&self, slug: &str) -> TenantContext {
        self.app.registry().invalidate(self.app.tenant(slug).await.unwrap().id());
        self.app.tenant(slug).await.unwrap()
    }

    /// Nơi lưu của khách `tenant`, như module dùng.
    fn store(&self, tenant: &TenantContext) -> TenantStorage {
        TenantStorage::new(self.shared.clone(), tenant)
    }

    async fn move_to(&self, to: &str, keep_source: bool) {
        let moves = self.moves();
        let started = moves.start(Actor::system(), "a", to, keep_source, false).await.unwrap();
        self.app.skip_move_wait().await.unwrap();
        assert_eq!(moves.run(started.id, "test").await.unwrap().state, "done");
    }
}

fn body(text: &'static str) -> ByteStream {
    futures_util::stream::iter([Ok(bytes::Bytes::from_static(text.as_bytes()))]).boxed()
}

async fn read(storage: &dyn Storage, key: &str) -> Option<String> {
    let file = storage.get(key).await.unwrap()?;
    let chunks: Vec<bytes::Bytes> = file.content.try_collect().await.unwrap();
    Some(String::from_utf8(chunks.concat()).unwrap())
}

fn local(dir: &str) -> Option<StorageLocation> {
    Some(StorageLocation::Local { dir: dir.to_owned() })
}

#[tokio::test]
async fn noi_luu_rieng_luu_ma_hoa_va_khong_bao_gio_lo_khoa() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let placements = world.placements();
        let s3 = StorageLocation::S3(
            S3Location::new("spare-files", "eu-west-1")
                .prefix(Some("eu".to_owned()))
                .endpoint(Some("https://s3.example.test".to_owned()))
                .access_key_id(Some("KEY-ID-1234".to_owned()))
                .secret_access_key(Some("SECRET-VALUE-5678".to_owned())),
        );
        let placement = placements.set_storage("spare", Some(s3), false).await.unwrap();
        let storage = placement.storage.unwrap();
        assert_eq!(
            (storage.kind.as_str(), storage.bucket.as_deref(), storage.prefix.as_deref()),
            ("s3", Some("spare-files"), Some("eu"))
        );
        assert!(storage.credentials);

        // Lưu mã hoá; danh sách qua REST có phần không bí mật, không có khoá.
        let select = Query::select()
            .column(Alias::new("storage_sealed"))
            .from(Alias::new("kernel_placements"))
            .and_where(Expr::col(Alias::new("name")).eq("spare"))
            .to_owned();
        let row = world.app.database().read().query_one(&select).await.unwrap().unwrap();
        let sealed: String = row.try_get("", "storage_sealed").unwrap();
        assert!(sealed.starts_with("sealed:"), "{sealed}");
        assert!(!sealed.contains("SECRET") && !sealed.contains("spare-files"));
        let answer = world.app.get("/api/v1/kernel/placements").token("platform").send().await;
        let answer = answer.unwrap();
        assert_eq!(answer.status_code(), 200);
        let text = answer.text();
        assert!(!text.contains("SECRET-VALUE-5678") && !text.contains("KEY-ID-1234"), "{text}");
        let listed = answer.json()["data"].as_array().unwrap().clone();
        let spare = listed.iter().find(|placement| placement["name"] == "spare").unwrap();
        assert_eq!(spare["storage"]["endpoint"], "https://s3.example.test");
        let main = listed.iter().find(|placement| placement["name"] == "main").unwrap();
        assert_eq!(main["storage"], serde_json::Value::Null);

        // Sai: `main`, placement không có, giá trị không hợp lệ (báo mọi trường một lần).
        let error = placements.set_storage("main", local("x"), false).await.unwrap_err();
        assert_eq!(error.fields()[0].field, "placement");
        let error = placements.set_storage("nope", local("x"), false).await.unwrap_err();
        assert_eq!(error.code(), "tenant_placement_not_found");
        let bad =
            StorageLocation::S3(S3Location::new("No", " ").endpoint(Some("ftp://x".to_owned())));
        let error = placements.set_storage("spare", Some(bad), false).await.unwrap_err();
        let fields: Vec<&str> = error.fields().iter().map(|field| field.field.as_str()).collect();
        assert_eq!(fields, ["s3_bucket", "s3_region", "s3_endpoint"]);

        // Bỏ: về nơi lưu chung.
        let cleared = placements.set_storage("spare", None, false).await.unwrap();
        assert!(cleared.storage.is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn doi_khach_sang_placement_co_noi_luu_rieng_chep_file() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        world.placements().set_storage("spare", local("spare-dir"), false).await.unwrap();
        let spare = world.opener.store("spare-dir");

        // Khách `a` trên `main`: file ở nơi lưu chung, dưới tiền tố của khách.
        let a = world.tenant("a").await;
        assert!(a.own_storage().is_none());
        world.store(&a).put("files/one", body("one")).await.unwrap();
        let key = format!("tenants/{}/files/one", a.id());
        assert!(world.shared.bytes(&key).is_some());

        // Kế hoạch đếm file sẽ chép.
        let plan = world.moves().plan("a", "spare", false, Language::En).await.unwrap();
        assert!(plan.ready, "{plan:?}");
        assert_eq!(plan.files, 1);

        world.move_to("spare", false).await;
        let a = world.tenant("a").await;
        assert!(a.own_storage().is_some());
        assert_eq!(a.storage_placement(), Some(a.placement()));
        assert_eq!(read(&world.store(&a), "files/one").await.as_deref(), Some("one"));
        assert!(spare.bytes(&key).is_some());
        assert!(world.shared.bytes(&key).is_none(), "the source copy is deleted");
        // File mới của khách vào nơi lưu riêng.
        world.store(&a).put("files/two", body("two")).await.unwrap();
        let two = format!("tenants/{}/files/two", a.id());
        assert!(spare.bytes(&two).is_some() && world.shared.bytes(&two).is_none());

        // Placement đang có khách: đổi nơi lưu cần `force`.
        let error =
            world.placements().set_storage("spare", local("other"), false).await.unwrap_err();
        assert_eq!(error.code(), "tenant_placement_storage_in_use");

        // Dời về `main`, giữ bản sao: file chép về nơi lưu chung, nơi lưu riêng còn nguyên; xoá bản
        // sao thì xoá cả file ở nơi lưu riêng.
        let back = world.moves().plan("a", "main", true, Language::En).await.unwrap();
        assert_eq!(back.files, 2);
        world.move_to("main", true).await;
        let a = world.tenant("a").await;
        assert!(a.own_storage().is_none());
        assert_eq!(read(&world.store(&a), "files/two").await.as_deref(), Some("two"));
        assert!(spare.bytes(&key).is_some(), "keep_source keeps the files");
        world.moves().purge("a", "spare").await.unwrap();
        assert!(spare.keys_with_prefix(&format!("tenants/{}/", a.id())).await.unwrap().is_empty());
        assert!(world.shared.bytes(&key).is_some() && world.shared.bytes(&two).is_some());
    })
    .await
    .unwrap();
}

/// Nơi lưu riêng cấu hình khác nhưng trỏ đúng nơi lưu chung: dời không chép, và nhất là không xoá
/// file đang dùng ở "nguồn".
#[tokio::test]
async fn noi_luu_rieng_trung_noi_luu_chung_thi_khong_xoa() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        world.opener.alias("same-as-shared", world.shared.clone());
        world.placements().set_storage("spare", local("same-as-shared"), false).await.unwrap();
        let a = world.tenant("a").await;
        world.store(&a).put("files/one", body("one")).await.unwrap();
        let key = format!("tenants/{}/files/one", a.id());

        world.move_to("spare", false).await;
        let a = world.tenant("a").await;
        assert_eq!(read(&world.store(&a), "files/one").await.as_deref(), Some("one"));
        assert!(world.shared.bytes(&key).is_some());
        // Không còn file đánh dấu nào.
        let left = world.shared.keys_with_prefix(&format!("tenants/{}/", a.id())).await.unwrap();
        assert_eq!(left, [key]);
    })
    .await
    .unwrap();
}

/// Ghi dòng khách `slug` ở placement `spare` trong `tx`, sau khi khoá dòng placement như `TenantAdmin::create`.
async fn put_tenant_on_spare(test: &TestDatabase, tx: &AllTenantsTx, slug: &str) {
    if test.backend() == DatabaseBackend::Postgres {
        let lock = "SELECT name FROM kernel_placements WHERE name = 'spare' FOR SHARE";
        tx.sql(lock).all::<(String,)>().await.unwrap();
    }
    tx.sql(
        "INSERT INTO kernel_tenants (id, slug, name, status, placement_id, created_at, updated_at) \
         SELECT :id, :slug, :slug, 'active', id, :now, :now FROM kernel_placements WHERE name = 'spare'",
    )
    .bind("id", uuid::Uuid::now_v7())
    .bind("slug", slug.to_owned())
    .bind("now", autoxide_kernel::time::Timestamp::now())
    .execute()
    .await
    .unwrap();
}

/// Khách vừa vào placement mà bản đọc chưa kịp thấy: vẫn từ chối đổi nơi lưu.
#[tokio::test]
async fn doi_noi_luu_khong_tin_ban_doc_tre() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        test.freeze_reads(world.app.database()).await.unwrap();
        let tx = all_tenants(world.app.database()).begin_write().await.unwrap();
        put_tenant_on_spare(test, &tx, "late").await;
        tx.commit().await.unwrap();
        let error = world.placements().set_storage("spare", local("x"), false).await.unwrap_err();
        assert_eq!(error.code(), "tenant_placement_storage_in_use");
        world.placements().set_storage("spare", local("x"), true).await.unwrap();
    })
    .await
    .unwrap();
}

/// Đổi nơi lưu trong lúc một khách đang được đưa vào (chưa commit): lệnh đổi chờ, rồi thấy khách và từ chối.
#[tokio::test]
async fn doi_noi_luu_cho_khach_dang_vao() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let placements = world.placements();
        let tx = all_tenants(world.app.database()).begin_write().await.unwrap();
        put_tenant_on_spare(test, &tx, "late").await;
        let change = placements.set_storage("spare", local("x"), false);
        tokio::pin!(change);
        // Chạy lệnh đổi tới chỗ nó phải chờ transaction kia: hết 500 ms mà chưa xong là đang chờ.
        let early = tokio::time::timeout(std::time::Duration::from_millis(500), &mut change).await;
        assert!(early.is_err(), "must wait for the tenant being placed: {early:?}");
        tx.commit().await.unwrap();
        assert_eq!(change.await.unwrap_err().code(), "tenant_placement_storage_in_use");
    })
    .await
    .unwrap();
}

/// Chiều ngược lại: tạo khách trong lúc placement đang bị đổi (dòng bị khoá) thì chờ, rồi xét lại placement như nó
/// vừa được ghi.
#[tokio::test]
async fn tao_khach_cho_placement_dang_doi() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let admin = world.app.api::<TenantAdmin>().unwrap();
        let tx = all_tenants(world.app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE kernel_placements SET schema_state = 'behind' WHERE name = 'spare'")
            .execute()
            .await
            .unwrap();
        let new = NewTenant::new("late", "Late").placement(Some("spare".to_owned()));
        let create = admin.create(Actor::system(), new);
        tokio::pin!(create);
        let early = tokio::time::timeout(std::time::Duration::from_millis(500), &mut create).await;
        assert!(early.is_err(), "must wait for the placement being changed: {early:?}");
        tx.commit().await.unwrap();
        assert_eq!(create.await.unwrap_err().code(), "tenant_placement_behind");
        assert!(world.app.registry().tenant_by_slug("late").await.is_err(), "no half-made tenant");
    })
    .await
    .unwrap();
}

/// Sandbox nằm cùng placement với khách của nó, nên cũng vào placement như một khách mới: chờ placement đang bị đổi,
/// rồi xét lại placement như nó vừa được ghi.
#[tokio::test]
async fn tao_sandbox_cho_placement_dang_doi() {
    TestDatabase::run(async |test| {
        let app = TestApp::builder(test)
            .tenant_dedicated("acme")
            .user_in("acme", "owner", 1, &["kernel.sandboxes.manage", "kernel.sandboxes.read"])
            .build()
            .await
            .unwrap();
        let path =
            format!("/api/v1/kernel/tenants/{}/sandboxes", app.tenant("acme").await.unwrap().id());
        let sandbox = || {
            app.request(Method::POST, &path).token("owner").json(serde_json::json!({"name": "Try"}))
        };
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE kernel_placements SET schema_state = 'behind' WHERE name = 'acme'")
            .execute()
            .await
            .unwrap();
        let create = sandbox().send();
        tokio::pin!(create);
        let early = tokio::time::timeout(std::time::Duration::from_millis(500), &mut create).await;
        assert!(early.is_err(), "must wait for the placement being changed");
        tx.commit().await.unwrap();
        let refused = create.await.unwrap();
        assert_eq!(refused.status_code(), 409, "{}", refused.text());
        assert_eq!(refused.json()["code"], "tenancy.sandbox_database_behind");
        // Quản trị của khách không thấy tên placement hay lệnh của người vận hành.
        let detail = refused.json()["detail"].as_str().unwrap().to_owned();
        assert!(!detail.contains("acme") && !detail.contains("migrate"), "{detail}");

        // Placement lại sẵn sàng: tạo được, và lần bị từ chối không để lại sandbox dở nào.
        let tx = all_tenants(app.database()).begin_write().await.unwrap();
        tx.sql("UPDATE kernel_placements SET schema_state = 'ready' WHERE name = 'acme'")
            .execute()
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let listed = app.get(&path).token("owner").send().await.unwrap();
        assert_eq!(listed.json()["data"], serde_json::json!([]), "{}", listed.text());
        let created = sandbox().send().await.unwrap();
        assert_eq!(created.status_code(), 201, "{}", created.text());
    })
    .await
    .unwrap();
}

/// Lượt dời chưa xong chép file vào nơi lưu mà placement có lúc này: đổi nơi lưu của đích bị từ chối tới khi lượt xong hay
/// bị huỷ, trừ khi `force`.
#[tokio::test]
async fn doi_noi_luu_khi_luot_doi_chua_xong() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let (placements, moves) = (world.placements(), world.moves());
        placements.set_storage("spare", local("x"), false).await.unwrap();
        let key = "photo.jpg";
        world.store(&world.tenant("a").await).put(key, body("photo")).await.unwrap();
        let moving = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap().id;
        world.app.skip_move_wait().await.unwrap();
        for state in ["copying", "copied"] {
            assert_eq!(moves.get("a", moving).await.unwrap().state, state);
            let refused = placements.set_storage("spare", local("y"), false).await.unwrap_err();
            assert_eq!(refused.code(), "tenant_placement_storage_moving", "{state}");
            assert!(refused.message().contains(&moving.to_string()), "{refused:?}");
            if state == "copying" {
                moves.step(moving, "test").await.unwrap();
            }
        }
        // Cùng nơi, chỉ đổi cách vào: người vận hành nói rõ bằng `force`.
        placements.set_storage("spare", local("x"), true).await.unwrap();
        assert_eq!(moves.run(moving, "test").await.unwrap().state, "done");
        let store = world.store(&world.tenant("a").await);
        assert_eq!(read(&store, key).await.as_deref(), Some("photo"));
        // Hết lượt dời và không còn khách: đổi được.
        world.move_to("main", false).await;
        placements.set_storage("spare", local("y"), false).await.unwrap();
    })
    .await
    .unwrap();
}

/// Placement còn giữ bản sao của khách đã dời đi: đổi nơi lưu thì file của bản sao không ai dọn nữa, nên phải dọn trước.
#[tokio::test]
async fn doi_noi_luu_khi_con_ban_sao() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let placements = world.placements();
        placements.set_storage("spare", local("x"), false).await.unwrap();
        world.move_to("spare", false).await;
        world.move_to("main", true).await;
        let refused = placements.set_storage("spare", local("y"), false).await.unwrap_err();
        assert_eq!(refused.code(), "tenant_placement_storage_in_use");
        assert!(refused.message().contains("purge-copy"), "{refused:?}");
        world.moves().purge("a", "spare").await.unwrap();
        placements.set_storage("spare", local("y"), false).await.unwrap();
    })
    .await
    .unwrap();
}

/// Đích của lượt dời tụt lại sau schema giữa chừng: bước chuyển chờ lần ghi đang mở, rồi từ chối thay vì chuyển khách vào.
#[tokio::test]
async fn doi_khach_sang_placement_vua_tut_lai() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let moves = world.moves();
        let schema = async |state: &str| {
            let tx = all_tenants(world.app.database()).begin_write().await.unwrap();
            let sql = "UPDATE kernel_placements SET schema_state = :s WHERE name = 'spare'";
            tx.sql(sql).bind("s", state.to_owned()).execute().await.unwrap();
            tx
        };
        let moving = moves.start(Actor::system(), "a", "spare", false, false).await.unwrap().id;
        world.app.skip_move_wait().await.unwrap();
        assert_eq!(moves.step(moving, "test").await.unwrap().state, "copied");
        let tx = schema("behind").await;
        let switch = moves.step(moving, "test");
        tokio::pin!(switch);
        let early = tokio::time::timeout(std::time::Duration::from_millis(500), &mut switch).await;
        assert!(early.is_err(), "must wait for the placement being changed: {early:?}");
        tx.commit().await.unwrap();
        assert_eq!(switch.await.unwrap_err().code(), "tenant_placement_behind");
        assert_eq!(moves.get("a", moving).await.unwrap().state, "copied");
        schema("ready").await.commit().await.unwrap();
        assert_eq!(moves.run(moving, "test").await.unwrap().state, "done");
    })
    .await
    .unwrap();
}

/// Nhiều lượt tạo khách và đổi nơi lưu cùng lúc: mọi khách đều vào được, và lệnh đổi nơi lưu hoặc xong trước mọi khách
/// hoặc bị từ chối — đúng một trong hai, không treo.
#[tokio::test]
async fn tao_khach_va_doi_noi_luu_cung_luc() {
    TestDatabase::run(async |test| {
        let world = world(test).await;
        let admin = world.app.api::<TenantAdmin>().unwrap();
        let placements = world.placements();
        let creates = futures_util::future::join_all((0..4).map(|n| {
            let new = NewTenant::new(format!("t{n}"), "T").placement(Some("spare".to_owned()));
            admin.create(Actor::system(), new)
        }));
        let (created, changed) =
            tokio::join!(creates, placements.set_storage("spare", local("x"), false));
        for tenant in created {
            assert_eq!(tenant.unwrap().status, "active");
        }
        if let Err(error) = changed {
            assert_eq!(error.code(), "tenant_placement_storage_in_use");
        }
        let again = placements.set_storage("spare", local("y"), false).await.unwrap_err();
        assert_eq!(again.code(), "tenant_placement_storage_in_use");
    })
    .await
    .unwrap();
}
