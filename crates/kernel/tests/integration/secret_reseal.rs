//! Xoay khoá gốc đi trọn: kernel niêm phong lại mọi cột module khai (`Relocation::sealed` / `sealed_when`) và URL
//! placement, theo lô, chạy lại được; rồi báo khoá `AUTOXIDE_SECRET_KEY_PREVIOUS` còn được cần ở đâu. Giá trị khoá lạ
//! niêm phong thì dừng, nêu bảng và cột. Chạy trên cả SQLite và Postgres.

// File trong `tests/` toàn là code test: hỏng thì phải dừng ngay và báo rõ chỗ.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::migration::prelude::*;
use autoxide_kernel::migration::{Plan, Table};
use autoxide_kernel::module::{Manifest, Module};
use autoxide_kernel::secret::SecretKey;
use autoxide_kernel::tenancy::{Relocation, TenantId};
use autoxide_kernel::unstable::config::{Config, ConfigSource};
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::{
    DEFAULT_TENANT, DatabaseRegistry, NO_TENANT, PLACEMENT_URL,
};
use autoxide_testkit::TestDatabase;
use sea_orm::ConnectionTrait as _;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use uuid::Uuid;

const NEW_KEY: &str = "q8Vt0m3nYc2Lw9Rk5Jx1Hb7Df4Gs6Pa0Ze2Ui8Oy";
const OLD_KEY: &str = "Zr4Kx9Wq2Lm7Pt5Vb8Nc3Hd6Gf1Js0Ya4Ue7Io2";
const LOST_KEY: &str = "Lp3Mx8Qw1Nz6Rt4Vy9Bc2Hd7Gf0Js5Ka3Ue8Io1";
const PURPOSE: &str = "vault.secret";

struct CreateVault;

impl autoxide_kernel::migration::Migration for CreateVault {
    fn name(&self) -> &'static str {
        "m0001_vault"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("vault_items")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::text_null("secret"))
                // `note` chỉ niêm phong khi `private` bật (giá trị trơn ở dòng khác).
                .column(schema::text_null("note"))
                .column(schema::boolean("private")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("vault_items");
    }
}

/// Module giả giữ secret niêm phong theo khách, khai cột cho tách / gộp — và nhờ đó cho việc niêm phong lại.
struct Vault;

impl Module for Vault {
    fn manifest(&self) -> Manifest {
        Manifest::new("vault", "").migrations(|| vec![Box::new(CreateVault)]).relocation(
            Relocation::new()
                .stay(&["vault_items"])
                .sealed("vault_items", "secret", PURPOSE, "id")
                .sealed_when("vault_items", "note", PURPOSE, "id", "private"),
        )
    }
}

struct Server {
    database: Database,
    key: SecretKey,
    registry: DatabaseRegistry,
    modules: Modules,
}

async fn start(test: &TestDatabase, pairs: &[(&str, &str)]) -> Server {
    let mut all = vec![("DATABASE_URL", test.url())];
    all.extend_from_slice(pairs);
    let source = ConfigSource::from_pairs(all);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let mut modules = Modules::new(vec![Box::new(Vault)]).unwrap();
    let configured = modules.configure(&mut reader);
    let (config, _) = reader.finish(config.and_then(|config| configured.map(|_| config))).unwrap();
    let database = Database::connect(&config.database).await.unwrap();
    modules.migrator().unwrap().up(&database).await.unwrap();
    modules.start(&database).unwrap();
    Server {
        database,
        key: (*modules.api::<SecretKey>().unwrap()).clone(),
        registry: modules.tenancy().unwrap(),
        modules,
    }
}

async fn insert(database: &Database, id: Uuid, tenant: TenantId, secret: &str, note: (&str, bool)) {
    let insert = Query::insert()
        .into_table(Alias::new("vault_items"))
        .columns(["id", "tenant_id", "secret", "note", "private"].map(Alias::new))
        .values_panic([
            id.into(),
            tenant.as_uuid().into(),
            secret.into(),
            note.0.into(),
            note.1.into(),
        ])
        .to_owned();
    database.write().execute(&insert).await.unwrap();
}

async fn column(database: &Database, id: Uuid, name: &str) -> String {
    let select = Query::select()
        .column(Alias::new(name))
        .from(Alias::new("vault_items"))
        .and_where(Expr::col(Alias::new("id")).eq(id))
        .to_owned();
    database.write().query_one(&select).await.unwrap().unwrap().try_get("", name).unwrap()
}

/// Purpose của cài đặt secret của khách (`kernel.tenant_setting`), dòng là tên cài đặt.
const SETTING_PURPOSE: &str = "kernel.tenant_setting";

async fn setting(database: &Database, tenant: TenantId, name: &str, value: &str, secret: bool) {
    let insert = Query::insert()
        .into_table(Alias::new("kernel_tenant_settings"))
        .columns(["tenant_id", "name", "value", "secret", "updated_at"].map(Alias::new))
        .values_panic([
            tenant.as_uuid().into(),
            name.into(),
            value.into(),
            secret.into(),
            autoxide_kernel::time::Timestamp::now().into(),
        ])
        .to_owned();
    database.write().execute(&insert).await.unwrap();
}

async fn setting_value(database: &Database, tenant: TenantId, name: &str) -> String {
    let select = Query::select()
        .column(Alias::new("value"))
        .from(Alias::new("kernel_tenant_settings"))
        .and_where(Expr::col(Alias::new("tenant_id")).eq(tenant.as_uuid()))
        .and_where(Expr::col(Alias::new("name")).eq(name))
        .to_owned();
    database.write().query_one(&select).await.unwrap().unwrap().try_get("", "value").unwrap()
}

/// Placement trỏ lại chính database thử, URL niêm phong bằng `sealer` (như `Placements::add` ghi).
async fn placement(server: &Server, url: &str, key: &SecretKey) -> Uuid {
    let id = Uuid::now_v7();
    let sealed = key
        .sealer()
        .await
        .unwrap()
        .seal(NO_TENANT, PLACEMENT_URL, &id.to_string(), url.as_bytes())
        .unwrap();
    let now = autoxide_kernel::time::Timestamp::now();
    let insert = Query::insert()
        .into_table(Alias::new("kernel_placements"))
        .columns(
            [
                "id",
                "name",
                "kind",
                "backend",
                "url_sealed",
                "schema_state",
                "created_at",
                "updated_at",
            ]
            .map(Alias::new),
        )
        .values_panic([
            id.into(),
            "second".into(),
            "dedicated".into(),
            server.database.write().get_database_backend().as_str().into(),
            sealed.into(),
            "ready".into(),
            now.into(),
            now.into(),
        ])
        .to_owned();
    server.database.write().execute(&insert).await.unwrap();
    id
}

#[tokio::test]
async fn xoay_khoa_goc_niem_phong_lai_moi_cot_da_khai_roi_bao_khoa_cu_het_can() {
    TestDatabase::run(async |test| {
        let old = start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await;
        let sealer = old.key.sealer().await.unwrap();
        let other = TenantId::from_uuid(Uuid::now_v7());
        // Hơn một lô (200 dòng), hai khách; một nửa có ghi chú riêng tư niêm phong, nửa kia ghi chú trơn.
        let mut rows = Vec::new();
        for index in 0..250 {
            let (id, tenant) =
                (Uuid::now_v7(), if index % 2 == 0 { DEFAULT_TENANT } else { other });
            let row = id.to_string();
            let secret =
                sealer.seal(tenant, PURPOSE, &row, format!("s{index}").as_bytes()).unwrap();
            let private = index % 5 == 0;
            let note = if private {
                sealer.seal(tenant, PURPOSE, &row, b"private").unwrap()
            } else {
                "sealed:plain text that is not a secret".to_owned()
            };
            insert(&old.database, id, tenant, &secret, (&note, private)).await;
            rows.push((id, tenant, index, private));
        }
        let placement_id = placement(&old, test.url(), &old.key).await;
        // Cài đặt secret của khách (cột của kernel, khoá dòng là tên, cùng tên ở hai khách); cài đặt thường mang chữ
        // `sealed:` thì không đụng.
        // `vault.a` chỉ ở một khách: 203 dòng, ranh giới lô (200) rơi giữa hai khách của cùng một tên.
        let mut names = vec![("vault.a".to_owned(), vec![DEFAULT_TENANT])];
        names.push(("vault.api_key".to_owned(), vec![DEFAULT_TENANT, other]));
        names.extend(
            (0..100).map(|index| (format!("vault.k{index:03}"), vec![DEFAULT_TENANT, other])),
        );
        for (name, tenants) in &names {
            for tenant in tenants {
                let value = sealer.seal(*tenant, SETTING_PURPOSE, name, b"key").unwrap();
                setting(&old.database, *tenant, name, &value, true).await;
            }
        }
        setting(&old.database, DEFAULT_TENANT, "vault.label", "sealed:not a secret", false).await;
        // `SEALED:` viết hoa không phải giá trị niêm phong (SQLite `LIKE` không phân biệt hoa thường): bỏ qua, con trỏ
        // vẫn đi tiếp.
        let upper_id = Uuid::now_v7();
        insert(&old.database, upper_id, DEFAULT_TENANT, "SEALED:v1:not ours", ("", false)).await;

        let server = start(
            test,
            &[("AUTOXIDE_SECRET_KEY", NEW_KEY), ("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD_KEY)],
        )
        .await;
        // Trước khi niêm phong lại: khoá cũ còn được cần, nêu bảng.cột.
        let uses = server.key.previous_key_uses(&server.registry, None).await.unwrap();
        assert_eq!(uses.len(), 1);
        let places: Vec<&str> = uses[0].iter().map(|(place, _)| place.as_str()).collect();
        assert!(places.contains(&"main: vault_items.secret"), "{places:?}");
        assert!(places.contains(&"main: kernel_placements.url_sealed"), "{places:?}");

        let columns = server.modules.sealed_columns().unwrap();
        // Hai lượt cùng lúc (hai người vận hành, hay chạy lại khi lượt trước chưa xong): mỗi giá trị ghi đúng một lần.
        let second = start(
            test,
            &[("AUTOXIDE_SECRET_KEY", NEW_KEY), ("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD_KEY)],
        )
        .await;
        let (a, b) = futures_util::future::join(
            server.key.reseal_stored(&server.registry, &columns),
            second.key.reseal_stored(&second.registry, &columns),
        )
        .await;
        let (a, b) = (a.unwrap(), b.unwrap());
        // Placement `second` trỏ lại chính database này: lượt này có thể gặp ở đó dòng lượt kia chưa làm tới.
        let sum = |place: &str| {
            [a.resealed.clone(), b.resealed.clone()]
                .iter()
                .flat_map(|report| {
                    [format!("main: {place}"), format!("second: {place}")]
                        .map(|key| report.get(&key).copied().unwrap_or(0))
                })
                .sum::<u64>()
        };
        assert_eq!(sum("vault_items.secret"), 250, "{a:?} {b:?}");
        assert_eq!(sum("vault_items.note"), 50, "{a:?} {b:?}");
        assert_eq!(sum("kernel_placements.url_sealed"), 1, "{a:?} {b:?}");
        assert_eq!(sum("kernel_tenant_settings.value"), 203, "{a:?} {b:?}");
        // Chạy lại: không còn gì.
        let again = server.key.reseal_stored(&server.registry, &columns).await.unwrap();
        assert_eq!(again.total(), 0, "{again:?}");
        let uses = server.key.previous_key_uses(&server.registry, None).await.unwrap();
        assert_eq!(uses, vec![Vec::new()]);

        // Chỉ còn khoá mới: mọi giá trị mở được, đúng khách và dòng; ghi chú trơn giữ nguyên.
        let only_new = start(test, &[("AUTOXIDE_SECRET_KEY", NEW_KEY)]).await;
        let sealer = only_new.key.sealer().await.unwrap();
        for (id, tenant, index, private) in &rows {
            let row = id.to_string();
            let secret = column(&only_new.database, *id, "secret").await;
            let opened = sealer.open(*tenant, PURPOSE, &row, &secret).unwrap();
            assert_eq!(opened.as_bytes(), format!("s{index}").as_bytes());
            let note = column(&only_new.database, *id, "note").await;
            if *private {
                assert_eq!(
                    sealer.open(*tenant, PURPOSE, &row, &note).unwrap().as_bytes(),
                    b"private"
                );
            } else {
                assert_eq!(note, "sealed:plain text that is not a secret");
            }
        }
        for (name, tenants) in &names {
            for tenant in tenants {
                let value = setting_value(&only_new.database, *tenant, name).await;
                let opened = sealer.open(*tenant, SETTING_PURPOSE, name, &value).unwrap();
                assert_eq!(opened.as_bytes(), b"key");
            }
        }
        assert_eq!(
            setting_value(&only_new.database, DEFAULT_TENANT, "vault.label").await,
            "sealed:not a secret"
        );
        assert_eq!(column(&only_new.database, upper_id, "secret").await, "SEALED:v1:not ours");
        let registry = &only_new.registry;
        let placement = autoxide_kernel::unstable::tenancy::PlacementId::from_uuid(placement_id);
        registry.placement_database(placement).await.unwrap();

        // Giá trị khoá cũ niêm phong cho dòng khác, chép sang dòng này (kẻ ghi được database): không mở được, dừng với
        // `kernel.reseal_unreadable` nêu dòng; không bao giờ niêm phong lại thành giá trị hợp lệ của dòng này.
        let copied_id = Uuid::now_v7();
        let foreign =
            old.key.sealer().await.unwrap().seal(DEFAULT_TENANT, PURPOSE, "another-row", b"x");
        insert(&only_new.database, copied_id, DEFAULT_TENANT, &foreign.unwrap(), ("", false)).await;
        let error = server.key.reseal_stored(&server.registry, &columns).await.unwrap_err();
        assert_eq!(error.code(), "kernel.reseal_unreadable", "{error}");
        assert!(error.message().contains(&copied_id.to_string()), "{error}");
        let delete = Query::delete()
            .from_table(Alias::new("vault_items"))
            .and_where(Expr::col(Alias::new("id")).eq(copied_id))
            .to_owned();
        only_new.database.write().execute(&delete).await.unwrap();

        // Giá trị niêm phong bằng khoá không còn ai giữ: dừng, nêu bảng và cột; giá trị khác không đổi.
        let lost = start(test, &[("AUTOXIDE_SECRET_KEY", LOST_KEY)]).await;
        let lost_id = Uuid::now_v7();
        let stray = lost.key.sealer().await.unwrap().seal(
            DEFAULT_TENANT,
            PURPOSE,
            &lost_id.to_string(),
            b"x",
        );
        insert(&lost.database, lost_id, DEFAULT_TENANT, &stray.unwrap(), ("", false)).await;
        let error = only_new
            .key
            .reseal_stored(&only_new.registry, &only_new.modules.sealed_columns().unwrap())
            .await
            .unwrap_err();
        assert_eq!(error.code(), "kernel.reseal_unknown_key", "{error}");
        assert!(error.message().contains("`vault_items.secret` (row `"), "{error}");
        assert!(error.message().contains(&lost_id.to_string()), "{error}");
    })
    .await
    .unwrap();
}

/// Mã lỗi khoá gốc đã nghỉ.
fn assert_retired<T: std::fmt::Debug>(result: Result<T, autoxide_kernel::error::Error>) {
    let error = result.unwrap_err();
    assert_eq!(error.code(), "kernel.secret_key_retired", "{error}");
    assert!(error.message().contains("autoxide secrets reinstate-key"), "{error}");
}

/// Một giá trị niêm phong bằng khoá hiện tại của `server` (dòng mới của `vault_items`).
async fn seal_one(server: &Server) -> Uuid {
    let id = Uuid::now_v7();
    let sealed =
        server.key.sealer().await.unwrap().seal(DEFAULT_TENANT, PURPOSE, &id.to_string(), b"x");
    insert(&server.database, id, DEFAULT_TENANT, &sealed.unwrap(), ("", false)).await;
    id
}

/// Sau `reseal` thành công, khoá cũ bị đánh dấu nghỉ (cả khoá tự sinh trong database): tiến trình mới dùng nó làm khoá
/// hiện tại từ chối mọi việc cần khoá; khoá cũ vẫn mở được giá trị cũ từ `_PREVIOUS`. Tiến trình đã kiểm khoá trước
/// lúc đánh dấu chạy tiếp (mọi `SecretKey` của nó dùng chung kết quả kiểm, cả sổ database mở placement). Khoá hiện tại
/// có trong `_PREVIOUS` (chép nhầm) không tự khoá mình.
#[tokio::test]
async fn khoa_cu_bi_danh_dau_nghi_sau_reseal_may_chu_dung_no_tu_choi() {
    TestDatabase::run(async |test| {
        // Bản cài chạy với khoá tự sinh trước khi đặt biến môi trường, rồi với khoá OLD.
        let generated = start(test, &[]).await;
        generated.key.sealer().await.unwrap();
        // Máy chủ đang chạy với OLD (NEW ở `_PREVIOUS` để còn mở được URL placement sau khi niêm phong lại).
        let running = start(
            test,
            &[("AUTOXIDE_SECRET_KEY", OLD_KEY), ("AUTOXIDE_SECRET_KEY_PREVIOUS", NEW_KEY)],
        )
        .await;
        let placement_id = placement(&running, test.url(), &running.key).await;
        running.key.check_current().await.unwrap();
        let old_value = seal_one(&running).await;

        let new = start(
            test,
            &[("AUTOXIDE_SECRET_KEY", NEW_KEY), ("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD_KEY)],
        )
        .await;
        let columns = new.modules.sealed_columns().unwrap();
        let report = new.key.reseal_stored(&new.registry, &columns).await.unwrap();
        assert!(report.total() >= 2, "{report:?}");
        new.key.sealer().await.unwrap();
        new.key.check_current().await.unwrap();

        // Máy chủ OLD đang chạy từ trước: vẫn dùng khoá của nó tới khi khởi động lại, cả khi mở placement.
        running.key.sealer().await.unwrap();
        let placement = autoxide_kernel::unstable::tenancy::PlacementId::from_uuid(placement_id);
        running.registry.placement_database(placement).await.unwrap();

        // Khởi động lại bằng OLD: mọi việc cần khoá đều từ chối, nói cách sửa.
        let old = start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await;
        assert_retired(old.key.check_current().await);
        assert_retired(old.key.sealer().await);
        assert_retired(old.key.derive(PURPOSE).await);
        assert_retired(old.key.derive_for(DEFAULT_TENANT, PURPOSE).await);
        assert_retired(old.key.verification_keys(PURPOSE).await);
        assert_retired(old.registry.placement_database(placement).await.map(|_| ()));
        // Khoá tự sinh cũng nghỉ: bỏ biến môi trường thì từ chối, không quay về khoá trong database.
        let unset = start(test, &[]).await;
        assert_retired(unset.key.check_current().await);
        assert_retired(unset.key.sealer().await);
        // OLD ở `_PREVIOUS` vẫn mở giá trị nó niêm phong (dòng ngoài cột đã khai thì còn mang khoá cũ).
        let only_new = start(
            test,
            &[("AUTOXIDE_SECRET_KEY", NEW_KEY), ("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD_KEY)],
        )
        .await;
        let sealer = only_new.key.sealer().await.unwrap();
        let value = column(&only_new.database, old_value, "secret").await;
        sealer.open(DEFAULT_TENANT, PURPOSE, &old_value.to_string(), &value).unwrap();

        // Khoá hiện tại có trong `_PREVIOUS` (chép nhầm): không tự đánh dấu mình.
        let doubled = start(
            test,
            &[
                ("AUTOXIDE_SECRET_KEY", NEW_KEY),
                ("AUTOXIDE_SECRET_KEY_PREVIOUS", &format!("{OLD_KEY},{NEW_KEY}")),
            ],
        )
        .await;
        doubled.key.reseal_stored(&doubled.registry, &columns).await.unwrap();
        start(test, &[("AUTOXIDE_SECRET_KEY", NEW_KEY)]).await.key.check_current().await.unwrap();
    })
    .await
    .unwrap();
}

/// Dấu chỉ đặt khi lượt quét trọn và thành công: lượt dừng vì giá trị không mở được, hay vì một lượt dời khách đang
/// chạy, không đánh dấu khoá cũ nào.
#[tokio::test]
async fn reseal_hong_khong_danh_dau_khoa_cu() {
    TestDatabase::run(async |test| {
        let old = start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await;
        seal_one(&old).await;
        let lost = start(test, &[("AUTOXIDE_SECRET_KEY", LOST_KEY)]).await;
        let lost_id = seal_one(&lost).await;
        let new = start(
            test,
            &[("AUTOXIDE_SECRET_KEY", NEW_KEY), ("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD_KEY)],
        )
        .await;
        let columns = new.modules.sealed_columns().unwrap();
        let error = new.key.reseal_stored(&new.registry, &columns).await.unwrap_err();
        assert_eq!(error.code(), "kernel.reseal_unknown_key", "{error}");
        start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await.key.check_current().await.unwrap();

        // Lượt dời khách đang chạy: từ chối, không dấu.
        let delete = Query::delete()
            .from_table(Alias::new("vault_items"))
            .and_where(Expr::col(Alias::new("id")).eq(lost_id))
            .to_owned();
        new.database.write().execute(&delete).await.unwrap();
        let now = autoxide_kernel::time::Timestamp::now();
        let moving = Query::insert()
            .into_table(Alias::new("kernel_tenant_moves"))
            .columns(
                [
                    "id",
                    "tenant_id",
                    "from_placement_id",
                    "to_placement_id",
                    "keep_source",
                    "state",
                    "tables",
                    "moving_since",
                    "created_at",
                    "updated_at",
                ]
                .map(Alias::new),
            )
            .values_panic([
                Uuid::now_v7().into(),
                Uuid::now_v7().into(),
                Uuid::now_v7().into(),
                Uuid::now_v7().into(),
                false.into(),
                "copying".into(),
                "[]".into(),
                now.into(),
                now.into(),
                now.into(),
            ])
            .to_owned();
        new.database.write().execute(&moving).await.unwrap();
        let error = new.key.reseal_stored(&new.registry, &columns).await.unwrap_err();
        assert_eq!(error.code(), "kernel.stored_root_key_busy", "{error}");
        start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await.key.check_current().await.unwrap();

        // Hết lượt dời khách: lượt chạy thành công mới đánh dấu.
        let done = Query::delete().from_table(Alias::new("kernel_tenant_moves")).to_owned();
        new.database.write().execute(&done).await.unwrap();
        new.key.reseal_stored(&new.registry, &columns).await.unwrap();
        assert_retired(
            start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await.key.check_current().await,
        );
    })
    .await
    .unwrap();
}

/// `reseal` với khoá đã nghỉ làm khoá hiện tại (shell còn biến cũ) bị từ chối trước khi ghi gì. Quay lại khoá cũ có
/// chủ đích: `reinstate_current` gỡ dấu (lần hai: không còn gì), rồi `reseal` niêm phong mọi giá trị — cả URL
/// placement — bằng nó và cho khoá mới hơn nghỉ.
#[tokio::test]
async fn quay_lai_khoa_da_nghi_phai_go_dau_truoc_roi_reseal() {
    TestDatabase::run(async |test| {
        let old = start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await;
        let placement_id = placement(&old, test.url(), &old.key).await;
        let id = seal_one(&old).await;
        let new = start(
            test,
            &[("AUTOXIDE_SECRET_KEY", NEW_KEY), ("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD_KEY)],
        )
        .await;
        let columns = new.modules.sealed_columns().unwrap();
        new.key.reseal_stored(&new.registry, &columns).await.unwrap();
        let sealed_new = column(&new.database, id, "secret").await;

        let back = || {
            start(
                test,
                &[("AUTOXIDE_SECRET_KEY", OLD_KEY), ("AUTOXIDE_SECRET_KEY_PREVIOUS", NEW_KEY)],
            )
        };
        let stale = back().await;
        assert_retired(stale.key.reseal_stored(&stale.registry, &columns).await);
        assert_eq!(column(&new.database, id, "secret").await, sealed_new);
        assert!(new.key.reinstate_current().await.is_ok_and(|removed| !removed));

        let rollback = back().await;
        assert!(rollback.key.reinstate_current().await.unwrap());
        assert!(!rollback.key.reinstate_current().await.unwrap());
        let report = rollback.key.reseal_stored(&rollback.registry, &columns).await.unwrap();
        assert_eq!(report.resealed.get("main: vault_items.secret"), Some(&1), "{report:?}");
        assert!(report.resealed.contains_key("main: kernel_placements.url_sealed"), "{report:?}");
        let only_old = start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await;
        let value = column(&only_old.database, id, "secret").await;
        only_old
            .key
            .sealer()
            .await
            .unwrap()
            .open(DEFAULT_TENANT, PURPOSE, &id.to_string(), &value)
            .unwrap();
        let placement = autoxide_kernel::unstable::tenancy::PlacementId::from_uuid(placement_id);
        only_old.registry.placement_database(placement).await.unwrap();
        assert_retired(
            start(test, &[("AUTOXIDE_SECRET_KEY", NEW_KEY)]).await.key.check_current().await,
        );
    })
    .await
    .unwrap();
}

/// Hai lượt `reseal` với khoá đổi chỗ cho nhau: không bao giờ cả hai khoá cùng nghỉ (bản cài không còn khoá nào khởi
/// động được). Lượt bắt đầu sau khi lượt kia đã đánh dấu bị từ chối ngay, không ghi gì; hai lượt cùng lúc thì một lượt
/// thắng.
#[tokio::test]
async fn hai_luot_reseal_doi_cho_khoa_khong_cho_ca_hai_nghi() {
    TestDatabase::run(async |test| {
        let old = start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await;
        let id = seal_one(&old).await;
        let pairs_new =
            [("AUTOXIDE_SECRET_KEY", NEW_KEY), ("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD_KEY)];
        let pairs_old =
            [("AUTOXIDE_SECRET_KEY", OLD_KEY), ("AUTOXIDE_SECRET_KEY_PREVIOUS", NEW_KEY)];
        let columns = old.modules.sealed_columns().unwrap();

        // Lượt sau: tiến trình đã kiểm khoá (chưa nghỉ) trước khi lượt kia đánh dấu.
        let a = start(test, &pairs_new).await;
        let b = start(test, &pairs_old).await;
        b.key.check_current().await.unwrap();
        a.key.reseal_stored(&a.registry, &columns).await.unwrap();
        let sealed_new = column(&a.database, id, "secret").await;
        assert_retired(b.key.reseal_stored(&b.registry, &columns).await);
        assert_eq!(column(&a.database, id, "secret").await, sealed_new);
        start(test, &[("AUTOXIDE_SECRET_KEY", NEW_KEY)]).await.key.check_current().await.unwrap();

        // Cùng lúc (sau khi quay lại để cả hai khoá chưa nghỉ): đúng một khoá nghỉ.
        let rollback = start(test, &pairs_old).await;
        rollback.key.reinstate_current().await.unwrap();
        let (a, b) = (start(test, &pairs_new).await, start(test, &pairs_old).await);
        let (first, second) = futures_util::future::join(
            a.key.reseal_stored(&a.registry, &columns),
            b.key.reseal_stored(&b.registry, &columns),
        )
        .await;
        assert!(first.is_ok() || second.is_ok(), "{first:?} {second:?}");
        let new_ok =
            start(test, &[("AUTOXIDE_SECRET_KEY", NEW_KEY)]).await.key.check_current().await;
        let old_ok =
            start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await.key.check_current().await;
        assert!(new_ok.is_ok() != old_ok.is_ok(), "{new_ok:?} {old_ok:?}");
    })
    .await
    .unwrap();
}

/// Dấu đọc từ kết nối thấy bản commit mới nhất: bản sao đọc còn trễ (chưa có dấu) không cho khoá đã nghỉ chạy tiếp.
#[tokio::test]
async fn dau_nghi_khong_doc_tu_ban_sao_tre() {
    TestDatabase::run(async |test| {
        let old = start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await;
        seal_one(&old).await;
        let restarted = start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await;
        test.freeze_reads(&restarted.database).await.unwrap();
        let new = start(
            test,
            &[("AUTOXIDE_SECRET_KEY", NEW_KEY), ("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD_KEY)],
        )
        .await;
        new.key.reseal_stored(&new.registry, &new.modules.sealed_columns().unwrap()).await.unwrap();
        assert_retired(restarted.key.check_current().await);
        assert_retired(restarted.key.sealer().await);
    })
    .await
    .unwrap();
}

/// Khoá đã nghỉ không gỡ được khoá tự sinh (`remove-generated-key` từ shell còn biến cũ): từ chối, khoá tự sinh còn
/// nguyên. Khoá tự sinh đã gỡ rồi mà bỏ biến môi trường: `check_current` (bước kiểm của `serve`) báo
/// `kernel.secret_key_required`, không cho khởi động. Trên cả hai database.
#[tokio::test]
async fn khoa_da_nghi_khong_go_duoc_khoa_tu_sinh() {
    TestDatabase::run(async |test| {
        // Bản cài chạy khoá tự sinh, OLD ở `_PREVIOUS` (khoá cũ): `reseal` cho OLD nghỉ.
        let generated = start(test, &[("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD_KEY)]).await;
        let report = generated
            .key
            .reseal_stored(&generated.registry, &generated.modules.sealed_columns().unwrap())
            .await
            .unwrap();
        assert_eq!(report.retired, vec!["old key 1 of AUTOXIDE_SECRET_KEY_PREVIOUS".to_owned()]);
        let stale = start(test, &[("AUTOXIDE_SECRET_KEY", OLD_KEY)]).await;
        assert_retired(stale.key.retire_stored_key(&stale.registry, None).await);
        assert!(stale.key.has_stored_key().await.unwrap());
        start(test, &[]).await.key.check_current().await.unwrap();

        // Khoá mới gỡ khoá tự sinh; rồi bỏ biến môi trường thì bước kiểm khởi động báo thiếu khoá.
        let new = start(test, &[("AUTOXIDE_SECRET_KEY", NEW_KEY)]).await;
        assert!(new.key.retire_stored_key(&new.registry, None).await.unwrap());
        let error = start(test, &[]).await.key.check_current().await.unwrap_err();
        assert_eq!(error.code(), "kernel.secret_key_required", "{error}");
    })
    .await
    .unwrap();
}

/// Giá trị ở placement có database riêng cũng được mã hoá lại, dù lệnh chạy ở chế độ nào (`mode`; quên `AUTOXIDE_TENANCY_MODE` là một khách).
async fn reseal_far(test: &TestDatabase, mode: &[(&'static str, &'static str)]) {
    let with = |more: &[(&'static str, &'static str)]| [mode, more].concat();
    let old = start(test, &with(&[("AUTOXIDE_SECRET_KEY", OLD_KEY)])).await;
    let url = test.extra_database().await.unwrap();
    placement(&old, &url, &old.key).await;
    let source = ConfigSource::from_pairs([("DATABASE_URL", url.as_str())]);
    let mut reader = ConfigReader::new(&source);
    let config = Config::read(&mut reader);
    let (config, _) = reader.finish(config).unwrap();
    let far = Database::connect(&config.database).await.unwrap();
    old.modules.migrator().unwrap().up(&far).await.unwrap();
    let id = Uuid::now_v7();
    let tenant = TenantId::from_uuid(Uuid::now_v7());
    let secret =
        old.key.sealer().await.unwrap().seal(tenant, PURPOSE, &id.to_string(), b"far").unwrap();
    insert(&far, id, tenant, &secret, ("", false)).await;
    let server = start(
        test,
        &with(&[("AUTOXIDE_SECRET_KEY", NEW_KEY), ("AUTOXIDE_SECRET_KEY_PREVIOUS", OLD_KEY)]),
    )
    .await;
    let columns = server.modules.sealed_columns().unwrap();
    let report = server.key.reseal_stored(&server.registry, &columns).await.unwrap();
    let only_new = start(test, &with(&[("AUTOXIDE_SECRET_KEY", NEW_KEY)])).await;
    let stored = column(&far, id, "secret").await;
    let opened =
        only_new.key.sealer().await.unwrap().open(tenant, PURPOSE, &id.to_string(), &stored);
    assert!(opened.is_ok(), "{report:?}");
}

#[tokio::test]
async fn xoay_khoa_quet_placement_rieng_o_che_do_mot_khach() {
    TestDatabase::run(async |test| reseal_far(test, &[]).await).await.unwrap();
}

#[tokio::test]
async fn xoay_khoa_quet_placement_rieng_o_che_do_nhieu_khach() {
    TestDatabase::run(async |test| reseal_far(test, &[("AUTOXIDE_TENANCY_MODE", "multi")]).await)
        .await
        .unwrap();
}
