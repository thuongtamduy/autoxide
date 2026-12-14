//! Shared helpers for the benchmark data generation commands: `autoxide task <module>.bench_seed`.
//!
//! Each module writes its own tables (architecture rule 1); this part keeps only what every command needs, so
//! they accept the same parameters and refuse in the same way:
//!
//! - the confirmation flag [`CONFIRM`]: without it the command refuses, since benchmark data must never be
//!   mixed into a real database;
//! - the ID file (`ids=<path>`, JSON `{ "<key>": ["<uuid>", ...] }`): a later command reads the IDs an earlier
//!   command wrote (e.g. `content` takes images from `media`, `comments` takes articles from `content`);
//! - batched writes with `insert_many`, split by column count so the SQL statement's parameter limit is not
//!   exceeded (SQLite 32,766, Postgres 65,535), one short transaction per batch.
//!
//! The commands are compiled only when the cargo feature `bench-seed` of the `autoxide` crate is enabled
//! (release builds do not have it): each module's own `bench-seed` feature turns on its optional dependency on
//! this crate. Nothing here touches a real database unless a command calls it.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use uuid::Uuid;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{CrossTenant, TenantContext};
use autoxide_kernel::unstable::task::{TaskArgs, TaskArgument};
use autoxide_kernel::unstable::tenancy::TenantDirectory;

/// Required value of the `confirm` parameter.
pub const CONFIRM: &str = "yes-this-is-a-benchmark-database";

/// Key in each command's ID file (a later command reads the earlier command's key).
pub const USERS_KEY: &str = "users";
pub const MEDIA_KEY: &str = "media";
pub const ENTRIES_KEY: &str = "entries";
/// Users that existed before `auth.bench_seed` ran (the administrator the load test signs in as): seed commands give
/// them a large share of per-person data (inbox, notes…) so the lists the load test reads are long.
pub const ADMINS_KEY: &str = "admins";

/// Maximum rows per transaction.
pub const ROWS_PER_TRANSACTION: usize = 1_000;

/// Maximum parameters of one `INSERT` statement (below SQLite's limit of 32,766).
const MAX_PARAMETERS: usize = 30_000;

/// Parameters every `bench_seed` command accepts.
pub fn arguments() -> Vec<TaskArgument> {
    vec![
        TaskArgument::required(
            "confirm",
            "Must be `yes-this-is-a-benchmark-database`: the task writes made-up data for load \
             tests and must never run on a database with real data.",
        ),
        TaskArgument::optional("count", "How many records to make (each task has its default)."),
        TaskArgument::optional(
            "ids",
            "Path of a JSON file shared by the seed tasks: earlier tasks write the ids they made, \
             later tasks read them (default `bench-ids.json`).",
        ),
        TaskArgument::optional("tenant", "Slug of the customer to fill (default `default`)."),
    ]
}

/// Validated parameters of a `bench_seed` command.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SeedArgs {
    pub count: u64,
    pub ids: PathBuf,
    pub tenant: String,
}

impl SeedArgs {
    /// Checks the confirmation flag and reads the parameters; `default_count` when `count` is not given.
    pub fn parse(args: &TaskArgs, default_count: u64) -> Result<Self, Error> {
        if args.get("confirm") != Some(CONFIRM) {
            return Err(refused(
                "pass `confirm=yes-this-is-a-benchmark-database`: this task writes made-up data",
            ));
        }
        let count = match args.get("count") {
            None => default_count,
            Some(raw) => raw
                .parse()
                .map_err(|_| refused(&format!("`count` must be a whole number, not `{raw}`")))?,
        };
        Ok(SeedArgs {
            count,
            ids: PathBuf::from(args.get("ids").unwrap_or("bench-ids.json")),
            tenant: args.get("tenant").unwrap_or("default").to_owned(),
        })
    }

    /// Tenant to fill, opened by slug through the module's door to other tenants with the module's declared
    /// cross-tenant `reason` (`<module>.bench_seed`, in `Manifest::cross_tenant`).
    pub async fn tenant(
        &self,
        tenants: &TenantDirectory,
        reason: &CrossTenant,
    ) -> Result<TenantContext, Error> {
        tenants.open_tenant_by_slug(&self.tenant, reason).await
    }
}

/// Error when a command refuses to run (missing flag, database already has data): the kernel's `task_refused`.
//
// Mã lỗi và bản dịch nằm ở kernel (`autoxide_kernel::unstable::task::refused`): bản dịch của testkit không được nạp lúc chạy
// (testkit không phải module), còn bản dịch của kernel luôn được nạp.
pub fn refused(reason: &str) -> Error {
    autoxide_kernel::unstable::task::refused(reason)
}

/// IDs written under key `key` of file `path`; when the file or key does not exist the error says which command
/// must run first.
pub fn read_ids(path: &Path, key: &str) -> Result<Vec<Uuid>, Error> {
    let all = read_file(path)?;
    let Some(Value::Array(values)) = all.get(key) else {
        return Err(refused(&format!(
            "`{}` has no `{key}` ids yet; run the task that makes them first",
            path.display()
        )));
    };
    values
        .iter()
        .map(|value| {
            value.as_str().and_then(|raw| Uuid::parse_str(raw).ok()).ok_or_else(|| {
                refused(&format!("`{key}` in `{}` is not a uuid list", path.display()))
            })
        })
        .collect()
}

/// Writes `ids` under key `key` of file `path` (keeping the other keys).
pub fn write_ids(path: &Path, key: &str, ids: &[Uuid]) -> Result<(), Error> {
    let mut all = if path.exists() { read_file(path)? } else { Map::new() };
    all.insert(key.to_owned(), ids.iter().map(|id| Value::String(id.to_string())).collect());
    let text = serde_json::to_string(&all).map_err(Error::internal)?;
    std::fs::write(path, text).map_err(Error::internal)
}

fn read_file(path: &Path) -> Result<Map<String, Value>, Error> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| refused(&format!("cannot read `{}`: {error}", path.display())))?;
    serde_json::from_str(&text)
        .map_err(|error| refused(&format!("`{}` is not a JSON object: {error}", path.display())))
}

/// Rows per `INSERT` statement for a table with `columns` columns.
fn rows_per_statement(columns: usize) -> usize {
    (MAX_PARAMETERS / columns.max(1)).clamp(1, ROWS_PER_TRANSACTION)
}

/// Writes `rows` (records of the `db` layer) in the tenant of `db`: batched inserts (as many rows per statement as
/// both databases allow for the record's columns, one transaction per [`ROWS_PER_TRANSACTION`] rows). Behaves the
/// same on SQLite and Postgres.
pub async fn insert_records<R>(
    db: &autoxide_kernel::db::TenantDb<'_>,
    rows: Vec<R>,
) -> Result<(), Error>
where
    R: autoxide_kernel::db::Record,
    R::Scope: autoxide_kernel::db::AcceptedBy<autoxide_kernel::db::InTenant>,
{
    let per_statement = rows_per_statement(R::COLUMNS.len());
    let mut rows = rows.into_iter().peekable();
    while rows.peek().is_some() {
        let transaction = db.begin_write().await?;
        let mut written = 0;
        while written < ROWS_PER_TRANSACTION && rows.peek().is_some() {
            let take = per_statement.min(ROWS_PER_TRANSACTION - written);
            let chunk: Vec<R> = rows.by_ref().take(take).collect();
            written += chunk.len();
            transaction.insert_many(chunk).exec().await?;
        }
        transaction.commit().await?;
    }
    Ok(())
}

/// Writes `count` rows made by `make(index)` for `index` in `0..count`, like [`insert_records`] but generating each
/// transaction's rows just before writing them: a seed of millions of rows never holds more than
/// [`ROWS_PER_TRANSACTION`] rows in memory. `make` runs in index order, so it may keep state (a hash chain, a counter).
pub async fn insert_generated<R, F>(
    db: &autoxide_kernel::db::TenantDb<'_>,
    count: u64,
    mut make: F,
) -> Result<(), Error>
where
    R: autoxide_kernel::db::Record,
    R::Scope: autoxide_kernel::db::AcceptedBy<autoxide_kernel::db::InTenant>,
    F: FnMut(u64) -> R,
{
    let per_transaction = ROWS_PER_TRANSACTION as u64;
    let mut next = 0;
    while next < count {
        let end = (next + per_transaction).min(count);
        let rows: Vec<R> = (next..end).map(&mut make).collect();
        insert_records(db, rows).await?;
        next = end;
    }
    Ok(())
}

/// A UUIDv7 whose time part is `at` (as if the row had been made then), with pseudo-random bits from `random`: rows
/// seeded "in the past" keep the same id-versus-time order as real rows, which keyset pages and indexes rely on.
pub fn id_at(at: autoxide_kernel::time::Timestamp, random: &mut Pseudo) -> Uuid {
    let millis = u64::try_from(at.as_unix_millis()).unwrap_or(0);
    let (high, low) = (random.next_u64().to_be_bytes(), random.next_u64().to_be_bytes());
    let mut bytes = [0_u8; 10];
    bytes[..8].copy_from_slice(&high);
    bytes[8..].copy_from_slice(&low[..2]);
    uuid::Builder::from_unix_timestamp_millis(millis, &bytes).into_uuid()
}

/// A moment in the `span` before `now`, uniformly spread (to the second).
pub fn moment_before(
    now: autoxide_kernel::time::Timestamp,
    span: autoxide_kernel::time::Duration,
    random: &mut Pseudo,
) -> autoxide_kernel::time::Timestamp {
    let seconds = u64::try_from(span.as_secs()).unwrap_or(0).max(1);
    let back = i64::try_from(random.below(seconds)).unwrap_or(0);
    now - autoxide_kernel::time::Duration::from_secs(back)
}

/// Error when the table a command fills already has `existing` rows: seeding twice would mix two datasets.
pub fn refuse_if_filled(existing: u64, what: &str) -> Result<(), Error> {
    if existing > 0 {
        return Err(refused(&format!(
            "the tenant already has {existing} {what}; seed only a fresh database"
        )));
    }
    Ok(())
}

/// Deterministic pseudo-random number generator (SplitMix64): the same seed gives the same dataset, so two
/// measurements can be compared. Not for anything that needs secrecy.
#[derive(Debug, Clone)]
pub struct Pseudo(u64);

impl Pseudo {
    pub fn new(seed: u64) -> Self {
        Pseudo(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number in `0..bound` (`bound` > 0).
    pub fn below(&mut self, bound: u64) -> u64 {
        self.next_u64() % bound.max(1)
    }

    /// An element of `items` (non-empty).
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        if items.is_empty() {
            return None;
        }
        let index = usize::try_from(self.below(items.len() as u64)).unwrap_or(0);
        items.get(index)
    }

    /// A fake sentence of `words` words.
    pub fn sentence(&mut self, words: usize) -> String {
        let mut text = Vec::with_capacity(words);
        for _ in 0..words {
            if let Some(word) = self.pick(WORDS) {
                text.push(*word);
            }
        }
        text.join(" ")
    }
}

/// Word bank for fake text: includes Vietnamese words with diacritics so the benchmark goes through the diacritic-stripping search path.
const WORDS: &[&str] = &[
    "autoxide",
    "backend",
    "rust",
    "server",
    "database",
    "sqlite",
    "postgres",
    "content",
    "media",
    "comment",
    "garden",
    "river",
    "mountain",
    "coffee",
    "market",
    "street",
    "morning",
    "evening",
    "travel",
    "recipe",
    "music",
    "history",
    "science",
    "design",
    "photo",
    "story",
    "guide",
    "review",
    "season",
    "festival",
    "Hà Nội",
    "Sài Gòn",
    "Đà Nẵng",
    "phở",
    "cà phê",
    "bánh mì",
    "mùa thu",
    "đường phố",
    "chợ",
    "sông",
    "núi",
    "biển",
    "trà",
    "sách",
    "nhạc",
    "ảnh",
    "người",
    "thành phố",
    "làng",
    "buổi sáng",
    "hướng dẫn",
    "đánh giá",
    "lịch sử",
    "khoa học",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chia_lo_theo_so_cot() {
        assert_eq!(rows_per_statement(10), 1_000);
        assert_eq!(rows_per_statement(45), 666);
        assert_eq!(rows_per_statement(0), 1_000);
    }

    #[test]
    fn thieu_co_xac_nhan_thi_tu_choi() {
        let task = arguments().into_iter().fold(
            autoxide_kernel::unstable::task::Task::new("x", "x", std::sync::Arc::new(Noop)),
            |task, argument| task.argument(argument),
        );
        let args = task.parse(&["confirm=yes".to_owned()]).unwrap();
        assert_eq!(SeedArgs::parse(&args, 5).unwrap_err().code(), "task_refused");
        let args = task.parse(&[format!("confirm={CONFIRM}"), "count=7".to_owned()]).unwrap();
        let parsed = SeedArgs::parse(&args, 5).unwrap();
        assert_eq!((parsed.count, parsed.tenant.as_str()), (7, "default"));
    }

    #[test]
    fn file_id_giu_khoa_khac() {
        let dir = std::env::temp_dir().join(format!("autoxide-bench-ids-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ids.json");
        let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
        write_ids(&path, "users", &[a]).unwrap();
        write_ids(&path, "media", &[b]).unwrap();
        assert_eq!(read_ids(&path, "users").unwrap(), vec![a]);
        assert_eq!(read_ids(&path, "media").unwrap(), vec![b]);
        assert_eq!(read_ids(&path, "entries").unwrap_err().code(), "task_refused");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn id_theo_thoi_diem_giu_thu_tu() {
        let mut random = Pseudo::new(1);
        let now = autoxide_kernel::time::Timestamp::now();
        let earlier = now - autoxide_kernel::time::Duration::from_secs(60);
        let (a, b) = (id_at(earlier, &mut random), id_at(now, &mut random));
        assert!(a < b);
        assert_eq!(a.get_version_num(), 7);
        let day = autoxide_kernel::time::Duration::from_secs(86_400);
        let moment = moment_before(now, day, &mut random);
        assert!(moment <= now && moment >= now - day);
        assert_eq!(refuse_if_filled(3, "notes").unwrap_err().code(), "task_refused");
        assert!(refuse_if_filled(0, "notes").is_ok());
    }

    #[test]
    fn so_gia_tat_dinh() {
        let (mut a, mut b) = (Pseudo::new(7), Pseudo::new(7));
        assert_eq!(a.next_u64(), b.next_u64());
        assert!(a.below(10) < 10);
        assert!(!a.sentence(5).is_empty());
    }

    struct Noop;

    #[async_trait::async_trait]
    impl autoxide_kernel::unstable::task::TaskRun for Noop {
        async fn run(&self, _: &TaskArgs) -> Result<String, Error> {
            Ok(String::new())
        }
    }
}
