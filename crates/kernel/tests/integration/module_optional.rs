//! Dịch vụ tuỳ chọn giữa module (`Manifest::provides` / `Manifest::optional` / `StartContext::optional`): bên cung
//! cấp start trước bên dùng dù đăng ký sau; không có bên cung cấp thì bên dùng vẫn chạy; khai thiếu thì báo rõ.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use autoxide_kernel::config::ConfigReader;
use autoxide_kernel::database::Database;
use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::config::{ConfigSource, DatabaseConfig};
use autoxide_kernel::unstable::module::Modules;
use autoxide_testkit::TestDatabase;

/// Hợp đồng tuỳ chọn (trong module thật nằm ở `api` của module dùng nó).
trait Scanner: Send + Sync {
    fn name(&self) -> String;
}

struct Fake;

impl Scanner for Fake {
    fn name(&self) -> String {
        "fake".to_owned()
    }
}

/// Thứ tự start và thứ module dùng thấy.
type Log = Arc<Mutex<Vec<String>>>;

/// Module dùng `dyn Scanner` nếu có.
struct User {
    log: Log,
    declares: bool,
}

impl Module for User {
    fn manifest(&self) -> Manifest {
        let manifest = Manifest::new("user", "");
        if self.declares { manifest.optional::<dyn Scanner>() } else { manifest }
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let found = context.optional::<dyn Scanner>()?;
        let seen = found.map_or_else(|| "none".to_owned(), |scanner| scanner.name());
        self.log.lock().unwrap().push(format!("user:{seen}"));
        Ok(())
    }
}

/// Module công bố `dyn Scanner`.
struct Provider {
    log: Log,
    declares: bool,
    publishes: bool,
}

impl Module for Provider {
    fn manifest(&self) -> Manifest {
        let manifest = Manifest::new("provider", "");
        if self.declares { manifest.provides::<dyn Scanner>() } else { manifest }
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        self.log.lock().unwrap().push("provider".to_owned());
        if self.publishes {
            context.provide::<dyn Scanner>(Arc::new(Fake))?;
        }
        Ok(())
    }
}

/// Module không liên quan, đăng ký giữa hai bên: giữ đúng chỗ của nó.
struct Bystander(Log);

impl Module for Bystander {
    fn manifest(&self) -> Manifest {
        Manifest::new("bystander", "")
    }

    fn start(&mut self, _context: &mut StartContext<'_>) -> Result<(), Error> {
        self.0.lock().unwrap().push("bystander".to_owned());
        Ok(())
    }
}

fn user(log: &Log) -> Box<dyn Module> {
    Box::new(User { log: log.clone(), declares: true })
}

fn provider(log: &Log) -> Box<dyn Module> {
    Box::new(Provider { log: log.clone(), declares: true, publishes: true })
}

async fn connect(database: &TestDatabase) -> Database {
    let source = ConfigSource::from_pairs([("DATABASE_URL", database.url())]);
    let mut reader = ConfigReader::new(&source);
    let config = DatabaseConfig::read(&mut reader);
    Database::connect(&reader.finish(config).unwrap().0).await.unwrap()
}

#[tokio::test]
async fn ben_cung_cap_dang_ky_sau_van_start_truoc_ben_dung() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let log = Log::default();
        let modules = vec![user(&log), Box::new(Bystander(log.clone())), provider(&log)];
        let mut modules = Modules::new(modules).unwrap();
        modules.start(&db).unwrap();
        assert_eq!(*log.lock().unwrap(), ["provider", "user:fake", "bystander"]);
        // Thứ tự đăng ký (tên, tài liệu) không đổi.
        assert!(modules.names().ends_with(&["user", "bystander", "provider"]));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khong_co_ben_cung_cap_thi_ben_dung_van_chay() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let log = Log::default();
        let mut modules = Modules::new(vec![user(&log)]).unwrap();
        modules.start(&db).unwrap();
        assert_eq!(*log.lock().unwrap(), ["user:none"]);
        assert!(modules.api::<dyn Scanner>().is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn dung_ma_khong_khai_optional_la_loi() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let log = Log::default();
        let modules =
            vec![provider(&log), Box::new(User { log: log.clone(), declares: false }) as _];
        let error = Modules::new(modules).unwrap().start(&db).unwrap_err().to_string();
        assert!(error.contains("module `user` failed to start"), "{error}");
        assert!(error.contains("Manifest::optional::<dyn "), "{error}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn ben_cung_cap_khong_khai_provides_ma_start_sau_la_loi() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let log = Log::default();
        let late = Provider { log: log.clone(), declares: false, publishes: true };
        let error = Modules::new(vec![user(&log), Box::new(late)])
            .unwrap()
            .start(&db)
            .unwrap_err()
            .to_string();
        assert!(error.contains("module `provider` failed to start"), "{error}");
        assert!(error.contains("module `user` uses if present"), "{error}");
        assert!(error.contains("Manifest::provides::<dyn "), "{error}");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn khai_provides_ma_khong_cong_bo_la_loi() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let log = Log::default();
        let silent = Provider { log: log.clone(), declares: true, publishes: false };
        let error = Modules::new(vec![user(&log), Box::new(silent)])
            .unwrap()
            .start(&db)
            .unwrap_err()
            .to_string();
        assert!(error.contains("module `provider` declares `Manifest::provides::<dyn "), "{error}");
        // Bên dùng chưa start: không chạy thiếu mà không ai biết.
        assert_eq!(*log.lock().unwrap(), ["provider"]);
    })
    .await
    .unwrap();
}

/// Hợp đồng do một module đăng ký giữa hai bên công bố (như `OrgDirectory` của `organizations`).
trait Directory: Send + Sync {}

struct Dir;

impl Directory for Dir {}

/// Công bố `dyn Directory`, không khai `provides` (cách `require` thường dùng).
struct Organizations;

impl Module for Organizations {
    fn manifest(&self) -> Manifest {
        Manifest::new("organizations", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn Directory>(Arc::new(Dir))
    }
}

/// Hỏi `dyn Directory` bằng `require(…).ok()` (như `auth` hỏi `organizations`).
struct Auth(Log);

impl Module for Auth {
    fn manifest(&self) -> Manifest {
        Manifest::new("auth", "")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        let found = context.require::<dyn Directory>().ok().is_some();
        self.0.lock().unwrap().push(format!("auth:{found}"));
        Ok(())
    }
}

/// Bên cung cấp `dyn Scanner` cần `auth`: được kéo lên trước bên dùng, kéo cả `auth` theo.
struct NeedsAuth(Log);

impl Module for NeedsAuth {
    fn manifest(&self) -> Manifest {
        Manifest::new("scanner", "").depends_on(["auth"]).provides::<dyn Scanner>()
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        self.0.lock().unwrap().push("scanner".to_owned());
        context.provide::<dyn Scanner>(Arc::new(Fake))
    }
}

/// Kéo bên cung cấp lên trước làm `auth` start trước `organizations` (đăng ký trước nó): `auth` hỏi hụt rồi
/// `organizations` mới công bố. Không được chạy thiếu im lặng: lỗi khởi động nêu cả hai module và cách sửa.
#[tokio::test]
async fn require_hut_roi_moi_co_ben_cung_cap_la_loi_khoi_dong() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let log = Log::default();
        let modules: Vec<Box<dyn Module>> = vec![
            user(&log),
            Box::new(Organizations),
            Box::new(Auth(log.clone())),
            Box::new(NeedsAuth(log.clone())),
        ];
        let error = Modules::new(modules).unwrap().start(&db).unwrap_err().to_string();
        assert!(error.contains("module `organizations` failed to start"), "{error}");
        assert!(error.contains("module `auth` asked for with `require`"), "{error}");
        assert!(error.contains("`Manifest::depends_on` of `auth`"), "{error}");
        assert_eq!(*log.lock().unwrap(), ["auth:false", "scanner", "user:fake"]);
    })
    .await
    .unwrap();
}

/// Cùng các module, bên cung cấp không cần `auth`: thứ tự đăng ký giữ nguyên, `auth` thấy `organizations`.
#[tokio::test]
async fn require_ok_khong_doi_khi_thu_tu_dang_ky_dung() {
    TestDatabase::run(async |database| {
        let db = connect(database).await;
        let log = Log::default();
        let modules: Vec<Box<dyn Module>> =
            vec![Box::new(Organizations), Box::new(Auth(log.clone())), user(&log), provider(&log)];
        Modules::new(modules).unwrap().start(&db).unwrap();
        assert_eq!(*log.lock().unwrap(), ["auth:true", "provider", "user:fake"]);
        // Không ai công bố thì `require(…).ok()` vẫn là `None`, không lỗi.
        let log = Log::default();
        Modules::new(vec![Box::new(Auth(log.clone())) as _]).unwrap().start(&db).unwrap();
        assert_eq!(*log.lock().unwrap(), ["auth:false"]);
    })
    .await
    .unwrap();
}
