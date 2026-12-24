//! `MigrationDb::update_by_key`: bước dữ liệu của migration đọc theo lô bằng record khai ngay trong migration rồi ghi
//! lại theo khoá chính — nhiều lô (cả lô của người gọi lẫn lô câu lệnh kernel tự chia), nhiều kiểu cột, chạy lại cho
//! cùng kết quả, lỗi rõ trước khi gửi câu nào. Cả SQLite và Postgres.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::db::{MigrationDb, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::migration::{
    DataStep, Index, Migration, ModuleMigrations, Plan, Table, schema,
};
use autoxide_kernel::tenancy::TenantId;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::migration::Migrator;
use autoxide_testkit::TestDatabase;
use autoxide_testkit::all_tenants;
use uuid::Uuid;

/// Số dòng có sẵn: hơn hai lô của người gọi (`CALLER_BATCH`), và lô 700 dòng vượt 500 dòng một câu của kernel.
const ROWS: usize = 1203;
const CALLER_BATCH: u64 = 700;

/// Dòng đầy đủ của bảng thử, để ghi dữ liệu mẫu và đọc lại.
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_fill_item", scope = tenant)]
struct Item {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    title: String,
    title_folded: String,
    rank: i64,
    small: i32,
    flag: bool,
    note: Option<String>,
    ref_id: Option<Uuid>,
    seen_at: Option<Timestamp>,
}

/// Record khai "trong migration": chỉ các cột bước dữ liệu cần.
#[derive(Record, Debug, Clone)]
#[record(table = "kernel_fill_item", scope = tenant)]
struct Fill {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    title: String,
    title_folded: String,
    rank: i64,
    small: i32,
    flag: bool,
    note: Option<String>,
    ref_id: Option<Uuid>,
    seen_at: Option<Timestamp>,
}

/// Record không khai khoá chính: `update_by_key` từ chối.
#[derive(Record, Debug, Clone)]
#[record(table = "kernel_fill_item", scope = tenant)]
struct NoKey {
    id: Uuid,
    tenant_id: TenantKey,
    title_folded: String,
}

fn seen() -> Timestamp {
    Timestamp::from_unix_seconds(1_766_275_200).unwrap()
}

struct CreateItems;

impl Migration for CreateItems {
    fn name(&self) -> &'static str {
        "m0001_create_items"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("kernel_fill_item")
                .column(schema::pk_uuid("id"))
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("title", 50))
                .column(schema::string("title_folded").default(""))
                .column(schema::big_integer("rank"))
                .column(schema::integer("small"))
                .column(schema::boolean("flag"))
                .column(schema::text_null("note"))
                .column(schema::uuid_null("ref_id"))
                .column(schema::timestamp_with_time_zone_null("seen_at")),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("kernel_fill_item");
    }
}

/// Bước dữ liệu mẫu: điền mọi cột trừ `title` từ chính dòng (nên chạy lại cho cùng kết quả), đọc theo lô `id`.
struct FillStep {
    changed: Arc<AtomicU64>,
}

#[autoxide_kernel::async_trait]
impl DataStep for FillStep {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let mut after = Uuid::nil();
        loop {
            let batch = db
                .find::<Fill>()
                .filter(Fill::ID.gt(after))
                .order_asc(Fill::ID)
                .limit(CALLER_BATCH)
                .all()
                .await?;
            let Some(last) = batch.last() else { return Ok(()) };
            after = last.id;
            let mut filled: Vec<Fill> = batch
                .into_iter()
                .map(|row| Fill {
                    title_folded: row.title.to_lowercase(),
                    rank: i64::from(row.small) * 1_000_000_000_000,
                    flag: row.title.len() % 2 == 0,
                    note: (row.small % 3 != 0).then(|| format!("note {}", row.small)),
                    ref_id: (row.small % 2 == 0).then_some(row.id),
                    seen_at: (row.small % 5 == 0).then(seen),
                    ..row
                })
                .collect();
            // Khoá không có trong bảng: bỏ qua, không tính vào số dòng đổi.
            filled.push(Fill {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(TenantId::from_uuid(Uuid::now_v7())),
                title: String::new(),
                title_folded: "ghost".to_owned(),
                rank: 0,
                small: 0,
                flag: false,
                note: None,
                ref_id: None,
                seen_at: None,
            });
            let changed = db
                .update_by_key(
                    filled,
                    [
                        Fill::TITLE_FOLDED.updated(),
                        Fill::RANK.updated(),
                        Fill::SMALL.updated(),
                        Fill::FLAG.updated(),
                        Fill::NOTE.updated(),
                        Fill::REF_ID.updated(),
                        Fill::SEEN_AT.updated(),
                    ],
                )
                .await?;
            self.changed.fetch_add(changed, Ordering::SeqCst);
        }
    }
}

/// Migration chỉ có bước dữ liệu, tên tuỳ chọn (chạy bước hai lần bằng hai migration).
struct FillMigration {
    name: &'static str,
    changed: Arc<AtomicU64>,
}

impl Migration for FillMigration {
    fn name(&self) -> &'static str {
        self.name
    }

    fn up(&self, plan: &mut Plan) {
        plan.data(FillStep { changed: Arc::clone(&self.changed) });
    }

    // Bước dữ liệu không lùi được về giá trị cũ, và không cần: cột vẫn còn, giá trị đã điền đúng.
    fn down(&self, _plan: &mut Plan) {}
}

async fn connect(database: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
}

fn migrator(migrations: Vec<Box<dyn Migration>>) -> Migrator {
    Migrator::new(vec![ModuleMigrations::new("fill", migrations)]).unwrap()
}

/// `ROWS` dòng của hai khách, ghi theo dạng của `m0001` (cột điền sau còn mặc định).
async fn seed(db: &Database) -> Vec<Item> {
    let tenants = [Uuid::now_v7(), Uuid::now_v7()];
    let rows: Vec<Item> = (0..ROWS)
        .map(|index| {
            let small = i32::try_from(index).unwrap();
            Item {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(TenantId::from_uuid(tenants[index % 2])),
                title: format!("Tiêu ĐỀ {index}"),
                title_folded: String::new(),
                rank: -1,
                small,
                flag: true,
                note: Some("old".to_owned()),
                ref_id: None,
                seen_at: None,
            }
        })
        .collect();
    let tx = all_tenants(db).begin_write().await.unwrap();
    tx.insert_many(rows.clone()).exec().await.unwrap();
    tx.commit().await.unwrap();
    rows
}

async fn stored(db: &Database) -> Vec<Item> {
    all_tenants(db).read().find::<Item>().order_asc(Item::ID).all().await.unwrap()
}

#[tokio::test]
async fn buoc_du_lieu_ghi_theo_khoa_nhieu_lo_va_chay_lai_cho_cung_ket_qua() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        migrator(vec![Box::new(CreateItems)]).up(&db).await.unwrap();
        let mut seeded = seed(&db).await;
        seeded.sort_by_key(|item| item.id);

        let first = Arc::new(AtomicU64::new(0));
        let second = Arc::new(AtomicU64::new(0));
        migrator(vec![
            Box::new(CreateItems),
            Box::new(FillMigration { name: "m0002_fill", changed: Arc::clone(&first) }),
        ])
        .up(&db)
        .await
        .unwrap();
        // Mọi dòng của mọi khách, không tính khoá ma của mỗi lô.
        assert_eq!(first.load(Ordering::SeqCst), u64::try_from(ROWS).unwrap());

        let after = stored(&db).await;
        assert_eq!(after.len(), ROWS);
        for (old, new) in seeded.iter().zip(&after) {
            let expected = Item {
                title_folded: old.title.to_lowercase(),
                rank: i64::from(old.small) * 1_000_000_000_000,
                flag: old.title.len() % 2 == 0,
                note: (old.small % 3 != 0).then(|| format!("note {}", old.small)),
                ref_id: (old.small % 2 == 0).then_some(old.id),
                seen_at: (old.small % 5 == 0).then(seen),
                ..old.clone()
            };
            assert_eq!(*new, expected);
        }

        // Chạy lại cùng bước trên dữ liệu đã điền: không đổi gì.
        migrator(vec![
            Box::new(CreateItems),
            Box::new(FillMigration { name: "m0002_fill", changed: Arc::new(AtomicU64::new(0)) }),
            Box::new(FillMigration { name: "m0003_fill_again", changed: Arc::clone(&second) }),
        ])
        .up(&db)
        .await
        .unwrap();
        assert_eq!(stored(&db).await, after);
        // Số dòng khớp `WHERE` (cả hai database đếm dòng khớp, kể cả khi giá trị không đổi).
        assert_eq!(second.load(Ordering::SeqCst), u64::try_from(ROWS).unwrap());
    })
    .await
    .unwrap();
}

/// Bước gọi `update_by_key` sai cách.
#[derive(Clone, Copy)]
enum Misuse {
    DuplicateKey,
    NoPrimaryKey,
    WritesKey,
    NoColumn,
}

#[autoxide_kernel::async_trait]
impl DataStep for Misuse {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let row = db.find::<Fill>().limit(1).one().await?.unwrap();
        match self {
            Misuse::DuplicateKey => {
                db.update_by_key([row.clone(), row], [Fill::TITLE_FOLDED.updated()]).await?
            }
            Misuse::NoPrimaryKey => {
                let row = NoKey { id: row.id, tenant_id: row.tenant_id, title_folded: row.title };
                db.update_by_key([row], [NoKey::TITLE_FOLDED.updated()]).await?
            }
            Misuse::WritesKey => db.update_by_key([row], [Fill::ID.updated()]).await?,
            Misuse::NoColumn => db.update_by_key([row], []).await?,
        };
        Ok(())
    }
}

struct MisuseMigration(Misuse);

impl Migration for MisuseMigration {
    fn name(&self) -> &'static str {
        "m0002_misuse"
    }

    fn up(&self, plan: &mut Plan) {
        plan.data(self.0);
    }

    fn down(&self, _plan: &mut Plan) {}
}

#[tokio::test]
async fn update_by_key_dung_sai_la_loi_ro_va_khong_ghi_gi() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        migrator(vec![Box::new(CreateItems)]).up(&db).await.unwrap();
        seed(&db).await;
        let before = stored(&db).await;
        for (misuse, expected) in [
            (Misuse::DuplicateKey, "two rows have the same `id`"),
            (Misuse::NoPrimaryKey, "declares no `#[record(primary_key)]`"),
            (Misuse::WritesKey, "`id` is the primary key"),
            (Misuse::NoColumn, "no column to write"),
        ] {
            let error = migrator(vec![Box::new(CreateItems), Box::new(MisuseMigration(misuse))])
                .up(&db)
                .await
                .unwrap_err();
            assert!(format!("{error:?}").contains(expected), "{expected}: {error:?}");
        }
        assert_eq!(stored(&db).await, before);
    })
    .await
    .unwrap();
}

/// Bảng có khoá chỉ duy nhất trong một khách (`(tenant_id, code)`), record khai `code` là khoá chính.
#[derive(Record, Debug, Clone, PartialEq)]
#[record(table = "kernel_fill_flag", scope = tenant)]
struct Flag {
    #[record(primary_key)]
    code: String,
    tenant_id: TenantKey,
    value: String,
}

fn tenant_a() -> TenantKey {
    TenantKey::new(TenantId::from_uuid(Uuid::from_u128(0xa)))
}

fn tenant_b() -> TenantKey {
    TenantKey::new(TenantId::from_uuid(Uuid::from_u128(0xb)))
}

struct CreateFlags;

impl Migration for CreateFlags {
    fn name(&self) -> &'static str {
        "m0001_create_flags"
    }

    fn up(&self, plan: &mut Plan) {
        plan.create_table(
            Table::new("kernel_fill_flag")
                .column(schema::uuid("tenant_id"))
                .column(schema::string_len("code", 20))
                .column(schema::string("value")),
        )
        .create_index(
            Index::unique("kernel_fill_flag_key").on("kernel_fill_flag", ["tenant_id", "code"]),
        );
    }

    fn down(&self, plan: &mut Plan) {
        plan.drop_table("kernel_fill_flag");
    }
}

/// Ghi `x` của khách A, và `y` của cả hai khách trong cùng một lời gọi (không phải khoá trùng).
struct WriteFlags {
    changed: Arc<AtomicU64>,
}

#[autoxide_kernel::async_trait]
impl DataStep for WriteFlags {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        let flag = |tenant: TenantKey, code: &str, value: &str| Flag {
            code: code.to_owned(),
            tenant_id: tenant,
            value: value.to_owned(),
        };
        let changed = db
            .update_by_key(
                [
                    flag(tenant_a(), "x", "a-x new"),
                    flag(tenant_a(), "y", "a-y new"),
                    flag(tenant_b(), "y", "b-y new"),
                ],
                [Flag::VALUE.updated()],
            )
            .await?;
        self.changed.store(changed, Ordering::SeqCst);
        Ok(())
    }
}

struct WriteFlagsMigration(Arc<AtomicU64>);

impl Migration for WriteFlagsMigration {
    fn name(&self) -> &'static str {
        "m0002_write_flags"
    }

    fn up(&self, plan: &mut Plan) {
        plan.data(WriteFlags { changed: Arc::clone(&self.0) });
    }

    fn down(&self, _plan: &mut Plan) {}
}

#[tokio::test]
async fn khoa_chi_duy_nhat_trong_mot_khach_khong_ghi_sang_khach_khac() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        Migrator::new(vec![ModuleMigrations::new("flags", vec![Box::new(CreateFlags)])])
            .unwrap()
            .up(&db)
            .await
            .unwrap();
        let tx = all_tenants(&db).begin_write().await.unwrap();
        let seeded = [(tenant_a(), "x"), (tenant_a(), "y"), (tenant_b(), "x"), (tenant_b(), "y")]
            .map(|(tenant, code)| Flag {
                code: code.to_owned(),
                tenant_id: tenant,
                value: "old".to_owned(),
            });
        tx.insert_many(seeded).exec().await.unwrap();
        tx.commit().await.unwrap();

        let changed = Arc::new(AtomicU64::new(0));
        Migrator::new(vec![ModuleMigrations::new(
            "flags",
            vec![Box::new(CreateFlags), Box::new(WriteFlagsMigration(Arc::clone(&changed)))],
        )])
        .unwrap()
        .up(&db)
        .await
        .unwrap();
        assert_eq!(changed.load(Ordering::SeqCst), 3);

        let mut rows: Vec<(Uuid, String, String)> = all_tenants(&db)
            .read()
            .find::<Flag>()
            .all()
            .await
            .unwrap()
            .into_iter()
            .map(|flag| (flag.tenant_id.as_uuid(), flag.code, flag.value))
            .collect();
        rows.sort();
        let (a, b) = (tenant_a().as_uuid(), tenant_b().as_uuid());
        assert_eq!(
            rows,
            vec![
                (a, "x".to_owned(), "a-x new".to_owned()),
                (a, "y".to_owned(), "a-y new".to_owned()),
                // `x` của khách B không nằm trong lời gọi: giữ nguyên dù cùng `code` với dòng của khách A.
                (b, "x".to_owned(), "old".to_owned()),
                (b, "y".to_owned(), "b-y new".to_owned()),
            ]
        );
    })
    .await
    .unwrap();
}

/// Dòng thêm mới, chỉ các cột bắt buộc.
#[derive(Record, Debug, Clone)]
#[record(table = "kernel_fill_item", scope = tenant)]
struct NewItem {
    #[record(primary_key)]
    id: Uuid,
    tenant_id: TenantKey,
    title: String,
    rank: i64,
    small: i32,
    flag: bool,
    note: Option<String>,
}

/// Thêm một dòng cho mỗi dòng có sẵn, giữ khách của dòng gốc (`title_folded` để database điền mặc định).
struct CopyItems {
    /// Thêm một dòng trùng khoá ở cuối: cả bước phải hỏng.
    clash: bool,
    added: Arc<AtomicU64>,
}

#[autoxide_kernel::async_trait]
impl DataStep for CopyItems {
    async fn run(&self, db: &MigrationDb<'_>) -> Result<(), Error> {
        assert_eq!(db.insert_many(Vec::<NewItem>::new()).await?, 0);
        let rows = db.find::<Fill>().order_asc(Fill::ID).all().await?;
        let copy = |row: &Fill, id: Uuid| NewItem {
            id,
            tenant_id: row.tenant_id,
            title: format!("{} bis", row.title),
            rank: -1,
            small: row.small,
            flag: true,
            note: None,
        };
        let mut copies: Vec<NewItem> = rows
            .iter()
            .map(|row| copy(row, Uuid::from_u128(row.id.as_u128() + (1 << 100))))
            .collect();
        if self.clash {
            copies.push(copy(&rows[0], rows[0].id));
        }
        self.added.store(db.insert_many(copies).await?, Ordering::SeqCst);
        Ok(())
    }
}

struct CopyMigration {
    clash: bool,
    added: Arc<AtomicU64>,
}

impl Migration for CopyMigration {
    fn name(&self) -> &'static str {
        "m0002_copy_items"
    }

    fn up(&self, plan: &mut Plan) {
        plan.data(CopyItems { clash: self.clash, added: Arc::clone(&self.added) });
    }

    fn down(&self, _plan: &mut Plan) {}
}

#[tokio::test]
async fn insert_many_them_dong_bang_record_giu_khach_va_go_het_khi_trung_khoa() {
    // Hơn 10 000 giá trị (7 cột × 1 700 dòng): kernel phải chia nhiều câu, và lỗi ở câu cuối gỡ cả câu trước.
    const SEEDED: u128 = 1_700;
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let up = async |clash: bool, added: &Arc<AtomicU64>| {
            let copy = CopyMigration { clash, added: Arc::clone(added) };
            Migrator::new(vec![ModuleMigrations::new(
                "fill",
                vec![Box::new(CreateItems), Box::new(copy)],
            )])
            .unwrap()
            .up(&db)
            .await
        };
        Migrator::new(vec![ModuleMigrations::new("fill", vec![Box::new(CreateItems)])])
            .unwrap()
            .up(&db)
            .await
            .unwrap();
        let tx = all_tenants(&db).begin_write().await.unwrap();
        let seeded = (1..=SEEDED).map(|n| Item {
            id: Uuid::from_u128(n),
            tenant_id: if n % 2 == 0 { tenant_a() } else { tenant_b() },
            title: format!("item {n}"),
            title_folded: "seeded".to_owned(),
            rank: 0,
            small: i32::try_from(n).unwrap(),
            flag: false,
            note: None,
            ref_id: None,
            seen_at: None,
        });
        tx.insert_many(seeded).exec().await.unwrap();
        tx.commit().await.unwrap();
        let count = async || all_tenants(&db).read().find::<Item>().count().await.unwrap();

        let added = Arc::new(AtomicU64::new(0));
        assert!(up(true, &added).await.is_err());
        assert_eq!(added.load(Ordering::SeqCst), 0);
        assert_eq!(count().await, 1_700, "không dòng nào ở lại sau lỗi");

        up(false, &added).await.unwrap();
        assert_eq!(added.load(Ordering::SeqCst), 1_700);
        assert_eq!(count().await, 3_400);
        for (tenant, parity) in [(tenant_a(), 0), (tenant_b(), 1)] {
            let read = all_tenants(&db).read();
            let copies = read.find::<Item>().filter(Item::RANK.eq(-1)).all().await.unwrap();
            let copies: Vec<Item> =
                copies.into_iter().filter(|row| row.tenant_id == tenant).collect();
            assert_eq!(copies.len(), 850);
            assert!(copies.iter().all(|row| row.small % 2 == parity
                && row.title == format!("item {} bis", row.small)
                && row.title_folded.is_empty()));
        }
    })
    .await
    .unwrap();
}
