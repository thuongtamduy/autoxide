//! Cấu hình của cả chương trình: kernel cộng từng module đã đăng ký.
//!
//! Mọi lệnh của CLI đi qua [`load`], nên cấu hình sai bị chặn như nhau ở mọi lệnh,
//! và lỗi của kernel lẫn của mọi module hiện chung trong một thông báo.

use std::path::Path;

use autoxide_host::module::{MODULES, Selection, SelectionError};
use autoxide_kernel::config::{ConfigReader, Invalid, Setting};
use autoxide_kernel::module::Module;
use autoxide_kernel::unstable::config::{
    Config, ConfigError, ConfigErrors, ConfigSource, SettingValue,
};
use autoxide_kernel::unstable::module::Modules;
use autoxide_kernel::unstable::tenancy::WorkerPlacements;

use crate::registry;
use crate::startup::StartupConfig;

/// Tên file cấu hình cục bộ, tìm trong thư mục đang đứng.
pub const DOTENV_FILE: &str = ".env";

/// Chương trình đã đọc xong cấu hình: cấu hình của kernel, các module đã nhận cấu
/// hình của mình, và danh sách mọi biến đã đọc (để in ra).
#[derive(Debug)]
pub struct Settings {
    pub config: Config,
    pub modules: Modules,
    /// Việc `serve` làm lúc khởi động (migrate, quản trị viên đầu tiên, task) — `startup.rs`.
    pub startup: StartupConfig,
    pub values: Vec<SettingValue>,
    /// Biến bắt buộc không đặt mà lệnh in tài liệu đọc bằng giá trị thế chỗ ([`load_for_documents`]); luôn rỗng ở lệnh khác.
    /// Khác rỗng thì `runtime::start` không chạy thật.
    pub stand_ins: Vec<&'static str>,
}

/// Lấy tập module nào khi đọc cấu hình.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    /// Theo `AUTOXIDE_MODULES`; không đặt thì module chính thức. Mọi lệnh của bản cài dùng cái này.
    Configured,
    /// Theo `AUTOXIDE_MODULES`; không đặt thì MỌI module. Cho test của crate này: chúng thử cả
    /// module thử nghiệm mà không phải nêu biến ở từng bài.
    #[cfg(test)]
    AllUnlessConfigured,
    /// Mọi module, bỏ qua `AUTOXIDE_MODULES`: hợp đồng đầy đủ (`docs/openapi.json`,
    /// `docs/mcp-tools.json`, `.env.example`) không phụ thuộc bản cài đang bật gì.
    Everything,
}

/// Kết quả một lượt đọc: thứ đã đọc được, hoặc `Invalid` khi lỗi đã ghi vào reader.
type Read = Result<(Config, StartupConfig, Modules), Invalid>;

/// Đọc toàn bộ cấu hình từ `reader`, đăng ký những module của `modules` mà `choice` bật.
///
/// Thứ tự đọc cũng là thứ tự trong `.env.example`: kernel, việc lúc khởi động, `AUTOXIDE_MODULES`,
/// rồi từng module đang bật. `Err(ConfigErrors)`: module khai sai (tên, phụ thuộc) — lỗi của
/// người viết module, không đọc tiếp được.
fn read_selected(
    reader: &mut ConfigReader<'_>,
    source: &ConfigSource,
    modules: Vec<Box<dyn Module>>,
    choice: Choice,
) -> Result<Read, ConfigErrors> {
    let config = Config::read(reader);
    let startup = StartupConfig::read(reader);
    // Luôn đọc qua `reader` để biến hiện ở `autoxide config` và `.env.example`.
    let configured = reader.get_with(&MODULES, Selection::parse);
    // Tên cũ của biến (nếu sau này đổi tên) cũng tính là đã đặt.
    let unset = source.get_setting(&MODULES).is_none();
    let selection = match choice {
        Choice::Everything => Ok(Selection::all()),
        #[cfg(test)]
        Choice::AllUnlessConfigured if unset => Ok(Selection::all()),
        _ if unset => Ok(Selection::official()),
        _ => configured,
    };
    let registered = match selection.map(|selection| Modules::select(modules, &selection)) {
        Ok(Ok(modules)) => Ok(modules),
        // Người cài viết sai biến: báo cùng lượt với mọi lỗi cấu hình khác.
        Ok(Err(SelectionError::Setting(problem))) => reader.reject(&MODULES, problem),
        Ok(Err(SelectionError::Modules(error))) => {
            return Err(ConfigErrors::from(ConfigError::new("modules", error.message())));
        }
        // `SelectionError` là `#[non_exhaustive]`: loại lỗi thêm sau này báo nguyên văn.
        Ok(Err(other)) => {
            return Err(ConfigErrors::from(ConfigError::new("modules", other.to_string())));
        }
        Err(Invalid) => Err(Invalid),
    };
    let Ok(mut modules) = registered else {
        return Ok(Err(Invalid));
    };
    // Đọc hết rồi mới `?`: lỗi của kernel và của mọi module hiện cùng lúc.
    let configured = modules.configure(reader);
    Ok((|| {
        configured?;
        Ok((config?, startup?, modules))
    })())
}

fn settings(
    source: &ConfigSource,
    modules: Vec<Box<dyn Module>>,
    choice: Choice,
) -> Result<Settings, ConfigErrors> {
    settings_from(ConfigReader::new(source), source, modules, choice)
}

fn settings_from(
    mut reader: ConfigReader<'_>,
    source: &ConfigSource,
    modules: Vec<Box<dyn Module>>,
    choice: Choice,
) -> Result<Settings, ConfigErrors> {
    let read = read_selected(&mut reader, source, modules, choice)?;
    let stand_ins = reader.stand_ins().to_vec();
    let ((config, startup, modules), values) = reader.finish(read)?;
    Ok(Settings { config, modules, startup, values, stand_ins })
}

/// Đọc và kiểm toàn bộ cấu hình từ `source` cho các module `modules` — của repo này hay viết ngoài
/// repo. `AUTOXIDE_MODULES` chọn module nào trong đó chạy (mặc định: module chính thức).
pub fn read_with(
    source: &ConfigSource,
    modules: Vec<Box<dyn Module>>,
) -> Result<Settings, ConfigErrors> {
    settings(source, modules, Choice::Configured)
}

/// Như [`read_with`] với các module của chương trình, cho test: không đặt `AUTOXIDE_MODULES` thì
/// MỌI module chạy (kể cả thử nghiệm), để bài test không phải nêu biến.
#[cfg(test)]
pub fn read(source: &ConfigSource) -> Result<Settings, ConfigErrors> {
    settings(source, registry::all(), Choice::AllUnlessConfigured)
}

/// Đọc cấu hình từ môi trường của tiến trình và file `.env` trong thư mục hiện tại, cho một lệnh ([`Settings::for_command`]).
pub fn load() -> Result<Settings, ConfigErrors> {
    load_for_server().map(Settings::for_command)
}

/// Như [`load`], cho máy chủ và worker.
pub fn load_for_server() -> Result<Settings, ConfigErrors> {
    read_with(&ConfigSource::load(Path::new(DOTENV_FILE))?, registry::all())
}

impl Settings {
    /// `AUTOXIDE_WORKER_PLACEMENTS` chia job giữa các máy chủ. Một lệnh (`doctor`, `keys rotate-kek`, `task`…) làm việc cho cả bản cài: chạy trên máy
    /// chỉ nhận vài placement thì vẫn phải thấy mọi placement, không bỏ qua im lặng.
    pub(crate) fn for_command(mut self) -> Self {
        self.config.tenancy.worker_placements = WorkerPlacements::All;
        self
    }
}

/// Nguồn cấu hình (biến môi trường và `.env`) để một lệnh nhỏ đọc đúng vài biến của nó qua `ConfigReader`, không dựng cả
/// [`Settings`] (database, secret…): `autoxide healthcheck`, `autoxide initial-password`.
pub fn source() -> Result<ConfigSource, ConfigErrors> {
    ConfigSource::load(Path::new(DOTENV_FILE))
}

/// Đọc đúng một biến: `read` nhận reader và trả giá trị đã đọc.
pub fn read_one<T>(
    source: &ConfigSource,
    read: impl FnOnce(&mut ConfigReader<'_>) -> Result<T, autoxide_kernel::config::Invalid>,
) -> Result<T, ConfigErrors> {
    let mut reader = ConfigReader::new(source);
    let value = read(&mut reader);
    reader.finish(value).map(|(value, _)| value)
}

/// Như [`load`] nhưng với MỌI module, bỏ qua `AUTOXIDE_MODULES`, và không đòi biến bắt buộc của module phải có giá trị: cho lệnh in
/// hợp đồng đầy đủ (`autoxide openapi`, `autoxide mcp-manifest`…). Chỉ biến KHÔNG đặt được thế chỗ; biến đặt sai vẫn là lỗi.
pub fn load_for_documents() -> Result<Settings, ConfigErrors> {
    read_for_documents(&ConfigSource::load(Path::new(DOTENV_FILE))?, registry::all())
}

fn read_for_documents(
    source: &ConfigSource,
    modules: Vec<Box<dyn Module>>,
) -> Result<Settings, ConfigErrors> {
    settings_from(ConfigReader::for_documents(source), source, modules, Choice::Everything)
}

/// Biến `AUTOXIDE_…` có trong môi trường hay `.env` mà chương trình không đọc (thường là gõ sai tên), kèm tên gần
/// giống nhất nếu có. Chương trình bỏ qua biến lạ lặng lẽ (người dùng đặt `AUTOXIDE_PORT` rồi thấy máy chủ vẫn nghe
/// cổng mặc định), nên `config` và `serve` nói ra.
pub fn unknown_variables() -> Vec<(String, Option<String>)> {
    let Ok(source) = ConfigSource::load(Path::new(DOTENV_FILE)) else { return Vec::new() };
    let settings: Vec<Setting> = describe().iter().map(|value| value.setting).collect();
    unknown_in_settings(&source, &settings)
}

/// [`unknown_in`] cho danh sách biến `settings`: tên cũ của biến đã đổi tên (`Setting::renamed_from`) không lạ — cảnh
/// báo riêng của nó nói tên mới — nhưng cũng không dùng để gợi ý "ý bạn là…" (gợi ý tên cũ là dẫn người dùng đi lùi).
fn unknown_in_settings(
    source: &ConfigSource,
    settings: &[Setting],
) -> Vec<(String, Option<String>)> {
    // `<TÊN>_FILE` của secret (`ConfigSource::file_variable`) là biến đọc được, không phải gõ sai.
    let file_variables: Vec<String> =
        settings.iter().filter_map(ConfigSource::file_variable).collect();
    let current: Vec<&str> = settings
        .iter()
        .map(|setting| setting.name)
        .chain(file_variables.iter().map(String::as_str))
        .collect();
    let old: Vec<&'static str> =
        settings.iter().flat_map(|setting| setting.old_names.iter().copied()).collect();
    unknown_in(source, &current)
        .into_iter()
        .filter(|(name, _)| !old.contains(&name.as_str()))
        .collect()
}

/// Mọi cảnh báo về biến đặt bằng tên cũ (`Setting::renamed_from`) trong `values`: tên cũ → tên mới, không bao giờ kèm
/// giá trị. `serve` ghi vào log, `config` và `doctor` in ra.
pub fn rename_warnings(values: &[SettingValue]) -> Vec<(&'static str, &'static str, String)> {
    values
        .iter()
        .filter_map(|value| {
            let renamed = value.renamed?;
            Some((renamed.old_name(), value.setting.name, value.rename_warning()?))
        })
        .collect()
}

/// Biến của `compose` hay công cụ khác dùng chung tiền tố `AUTOXIDE_`, không phải cấu hình của chương trình.
const NOT_SETTINGS: &[&str] = &["AUTOXIDE_IMAGE"];

/// Tên người mới hay đoán cho cổng / địa chỉ nghe. Quá xa `AUTOXIDE_HTTP_ADDRESS` nên khoảng cách sửa chữ không bắt
/// được; chỉ gợi ý khi biến đúng có trong danh sách đã biết.
const COMMON_GUESSES: &[(&str, &str)] = &[
    ("AUTOXIDE_PORT", "AUTOXIDE_HTTP_ADDRESS"),
    ("AUTOXIDE_HTTP_PORT", "AUTOXIDE_HTTP_ADDRESS"),
    ("AUTOXIDE_HOST", "AUTOXIDE_HTTP_ADDRESS"),
    ("AUTOXIDE_ADDRESS", "AUTOXIDE_HTTP_ADDRESS"),
    ("AUTOXIDE_LISTEN", "AUTOXIDE_HTTP_ADDRESS"),
    ("AUTOXIDE_BIND", "AUTOXIDE_HTTP_ADDRESS"),
];

fn unknown_in(source: &ConfigSource, known: &[&str]) -> Vec<(String, Option<String>)> {
    source
        .names()
        .filter(|name| {
            name.starts_with("AUTOXIDE_") && !known.contains(name) && !NOT_SETTINGS.contains(name)
        })
        .map(|name| {
            let guessed = COMMON_GUESSES
                .iter()
                .find(|(wrong, right)| *wrong == name && known.contains(right))
                .map(|(_, right)| (*right).to_owned());
            let nearest = guessed.or_else(|| {
                known
                    .iter()
                    .map(|candidate| (edit_distance(name, candidate), *candidate))
                    .filter(|(distance, _)| *distance <= 3)
                    .min()
                    .map(|(_, candidate)| candidate.to_owned())
            });
            (name.to_owned(), nearest)
        })
        .collect()
}

/// Khoảng cách Levenshtein, đủ cho gợi ý "ý bạn là…" (tên biến ngắn, vài trăm ứng viên).
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let current = row[j + 1];
            row[j + 1] = (previous + usize::from(ca != *cb)).min(row[j] + 1).min(current + 1);
            previous = current;
        }
    }
    row[b.len()]
}

/// Danh sách mọi biến chương trình đọc (kernel và mọi module), với giá trị mặc định
/// — không phụ thuộc cấu hình hiện tại, kể cả khi nó đang sai. Dùng để sinh
/// `.env.example`.
pub fn describe() -> Vec<SettingValue> {
    let source = ConfigSource::default();
    let mut reader = ConfigReader::new(&source);
    // Bỏ qua kết quả: biến bắt buộc đương nhiên "thiếu" ở đây; chỉ cần danh sách.
    let _ = read_selected(&mut reader, &source, registry::all(), Choice::Everything);
    reader.values().to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use autoxide_kernel::module::Manifest;

    #[test]
    fn bien_la_duoc_bao_kem_goi_y() {
        let source = ConfigSource::from_pairs([
            ("AUTOXIDE_HTTP_ADRESS", "0.0.0.0:80"),
            ("AUTOXIDE_PORT", "9000"),
            ("AUTOXIDE_HTTP_ADDRESS", "0.0.0.0:8080"),
            ("AUTOXIDE_IMAGE", "x"),
            ("PATH", "/bin"),
        ]);
        let known = ["AUTOXIDE_HTTP_ADDRESS", "AUTOXIDE_LOG_LEVEL"];
        let mut unknown = unknown_in(&source, &known);
        unknown.sort();
        assert_eq!(
            unknown,
            vec![
                ("AUTOXIDE_HTTP_ADRESS".to_owned(), Some("AUTOXIDE_HTTP_ADDRESS".to_owned())),
                ("AUTOXIDE_PORT".to_owned(), Some("AUTOXIDE_HTTP_ADDRESS".to_owned())),
            ]
        );
        // Biến đúng không có trong danh sách đã biết thì không gợi ý bừa.
        let source = ConfigSource::from_pairs([("AUTOXIDE_PORT", "9000")]);
        assert_eq!(
            unknown_in(&source, &["AUTOXIDE_LOG_LEVEL"]),
            vec![("AUTOXIDE_PORT".to_owned(), None)]
        );
    }

    #[test]
    fn ten_cu_cua_bien_khong_trung_ten_dang_dung() {
        let values = describe();
        let names: Vec<&str> = values.iter().map(|value| value.setting.name).collect();
        let mut old_names = std::collections::BTreeSet::new();
        for value in &values {
            for old in value.setting.old_names {
                assert_ne!(*old, value.setting.name);
                assert!(!names.contains(old), "{old} is still the name of a setting");
                assert!(old_names.insert(*old), "{old} is the old name of two settings");
            }
        }
    }

    const RENAMED: Setting = Setting::new("AUTOXIDE_HELLO_LIMIT", "Limit.")
        .with_default("5")
        .renamed_from(&["AUTOXIDE_HELLO_MAX"]);

    #[test]
    fn ten_cu_khong_bi_bao_la_va_khong_duoc_goi_y() {
        let settings = [RENAMED, GREETING];
        let source = ConfigSource::from_pairs([
            ("AUTOXIDE_HELLO_MAX", "3"),
            ("AUTOXIDE_HELLO_MAZ", "3"),
            ("AUTOXIDE_HELLO_GREETING", "hi"),
        ]);
        // Tên cũ đã khai không lạ; tên gõ sai gần tên cũ được gợi ý tên hiện tại gần nhất, không phải tên cũ.
        let unknown = unknown_in_settings(&source, &settings);
        assert_eq!(unknown.len(), 1, "{unknown:?}");
        assert_eq!(unknown[0].0, "AUTOXIDE_HELLO_MAZ");
        assert_ne!(unknown[0].1.as_deref(), Some("AUTOXIDE_HELLO_MAX"));
    }

    #[test]
    fn canh_bao_ten_cu_neu_ten_cu_va_ten_moi_khong_neu_gia_tri() {
        let source = ConfigSource::from_pairs([("AUTOXIDE_HELLO_MAX", "31337")]);
        let mut reader = ConfigReader::new(&source);
        let value: u32 = reader.get(&RENAMED).unwrap();
        assert_eq!(value, 31337);

        let warnings = rename_warnings(reader.values());

        assert_eq!(warnings.len(), 1);
        let (old, new, message) = &warnings[0];
        assert_eq!((*old, *new), ("AUTOXIDE_HELLO_MAX", "AUTOXIDE_HELLO_LIMIT"));
        assert!(!message.contains(char::is_numeric), "{message}");
        // Không đặt tên cũ thì không cảnh báo.
        let source = ConfigSource::from_pairs([("AUTOXIDE_HELLO_LIMIT", "1")]);
        let mut reader = ConfigReader::new(&source);
        let _: u32 = reader.get(&RENAMED).unwrap();
        assert!(rename_warnings(reader.values()).is_empty());
    }

    #[test]
    fn moi_bien_cua_env_example_la_bien_da_biet() {
        // Không có biến nào trong danh sách đã biết bị coi là lạ (tên trong `.env.example` đều được đọc).
        let known: Vec<&str> = describe().iter().map(|value| value.setting.name).collect();
        let source = ConfigSource::from_pairs(known.iter().map(|name| (*name, "x")));
        assert!(unknown_in(&source, &known).is_empty());
    }

    const GREETING: Setting =
        Setting::new("AUTOXIDE_HELLO_GREETING", "Greeting.").with_default("hi");
    const TOKEN: Setting = Setting::new("AUTOXIDE_HELLO_TOKEN", "Token.").secret();

    #[derive(Default)]
    struct Hello {
        require_token: bool,
    }

    impl Module for Hello {
        fn manifest(&self) -> Manifest {
            Manifest::new("hello", "")
        }

        fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
            let greeting = reader.get::<String>(&GREETING);
            let token =
                if self.require_token { reader.get::<String>(&TOKEN).map(Some) } else { Ok(None) };
            let (_, _) = (greeting?, token?);
            Ok(())
        }
    }

    fn hello(require_token: bool) -> Vec<Box<dyn Module>> {
        vec![Box::new(Hello { require_token })]
    }

    #[test]
    fn bien_cua_module_duoc_doc_cung_bien_cua_kernel() {
        let source = ConfigSource::from_pairs([("AUTOXIDE_HELLO_GREETING", "xin chào")]);

        let settings = read_with(&source, hello(false)).unwrap();

        assert_eq!(settings.modules.names(), ["kernel", "antispam", "hello"]);
        let names: Vec<&str> = settings.values.iter().map(|value| value.setting.name).collect();
        assert_eq!(names.first(), Some(&"DATABASE_URL"));
        assert_eq!(names.last(), Some(&"AUTOXIDE_HELLO_GREETING"));
    }

    #[test]
    fn loi_cua_kernel_va_module_hien_chung_mot_thong_bao() {
        let source = ConfigSource::from_pairs([("DATABASE_URL", "mysql://x")]);

        let message = read_with(&source, hello(true)).unwrap_err().to_string();

        assert!(message.contains("invalid configuration (2 problems):"), "{message}");
        assert!(message.contains("DATABASE_URL:"), "{message}");
        assert!(message.contains("AUTOXIDE_HELLO_TOKEN: is required but not set"), "{message}");
    }

    const SITE: Setting = Setting::new("ACME_SITE_URL", "Address of the site.")
        .with_example("https://www.example.com");
    const PREVIEW_KEY: Setting =
        Setting::new("ACME_PREVIEW_KEY", "Key that signs preview links.").secret();
    const REGION: Setting = Setting::new("ACME_REGION", "Region.");

    /// Module ở repo riêng có cài đặt bắt buộc: khoá ký dài ít nhất 32 ký tự, địa chỉ `https`; `region`: thêm một biến bắt buộc không khai
    /// ví dụ. `start` cần cả hai giá trị rồi mới khai route.
    #[derive(Default)]
    struct Site {
        region: bool,
        read: Option<(String, String)>,
    }

    /// Whether the site is reachable.
    #[autoxide_kernel::http::endpoint(
        get,
        path = "/status",
        public,
        responses((status = 200, description = "It is.", body = autoxide_kernel::response::Data<bool>))
    )]
    async fn site_status() -> autoxide_kernel::response::Data<bool> {
        autoxide_kernel::response::Data { data: true }
    }

    impl Module for Site {
        fn manifest(&self) -> Manifest {
            Manifest::new("site", "")
        }

        fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
            let key = reader.get_with(&PREVIEW_KEY, |raw| {
                (raw.len() >= 32).then(|| raw.to_owned()).ok_or("must be 32 characters".to_owned())
            });
            let site = reader.get_with(&SITE, |raw| {
                raw.starts_with("https://")
                    .then(|| raw.to_owned())
                    .ok_or("must be https".to_owned())
            });
            let region =
                if self.region { reader.get::<String>(&REGION) } else { Ok(String::new()) };
            region?;
            self.read = Some((key?, site?));
            Ok(())
        }

        fn start(
            &mut self,
            context: &mut autoxide_kernel::module::StartContext<'_>,
        ) -> Result<(), autoxide_kernel::error::Error> {
            assert!(self.read.is_some());
            context.routes(autoxide_kernel::routes![site_status])
        }
    }

    /// In tài liệu không đòi cài đặt bắt buộc của module; chạy thật thì vẫn đòi, và cấu hình đọc để in tài liệu không chạy thật được.
    #[tokio::test]
    async fn in_tai_lieu_khong_doi_cai_dat_bat_buoc_cua_module() {
        autoxide_testkit::TestDatabase::run(async |test| {
            let source = ConfigSource::from_pairs([("DATABASE_URL", test.url())]);
            let modules = || -> Vec<Box<dyn Module>> { vec![Box::new(Site::default())] };

            let settings = read_for_documents(&source, modules()).unwrap();
            assert_eq!(settings.stand_ins, ["ACME_PREVIEW_KEY", "ACME_SITE_URL"]);
            // Giá trị thế chỗ không hiện như giá trị người cài đã đặt.
            let shown =
                settings.values.iter().filter(|value| value.setting.name.starts_with("ACME"));
            assert!(
                shown.clone().count() == 2
                    && shown.into_iter().all(|v| v.display_value() == "(not set)")
            );
            let document = crate::commands::openapi::render(settings).await.unwrap();
            assert!(document.contains("/api/v1/site/status"));

            let errors = read_with(&source, modules()).unwrap_err().to_string();
            assert!(errors.contains("ACME_PREVIEW_KEY: is required but not set"), "{errors}");
            assert!(errors.contains("ACME_SITE_URL: is required but not set"), "{errors}");
            let settings = read_for_documents(&source, modules()).unwrap();
            let refused =
                crate::runtime::start(settings, crate::runtime::Migrations::RequireApplied).await;
            let refused = refused.err().unwrap();
            assert!(refused.contains("ACME_PREVIEW_KEY, ACME_SITE_URL"), "{refused}");
        })
        .await
        .unwrap();
    }

    #[test]
    fn in_tai_lieu_van_bao_bien_dat_sai_va_bien_khong_co_vi_du() {
        let source = ConfigSource::from_pairs([
            ("ACME_SITE_URL", "http://x"),
            ("ACME_PREVIEW_KEY", "short-one"),
        ]);
        let site = Site { region: true, ..Site::default() };
        let errors = read_for_documents(&source, vec![Box::new(site)]).unwrap_err().to_string();
        assert!(errors.contains("(3 problems)"), "{errors}");
        assert!(errors.contains("ACME_SITE_URL: must be https"), "{errors}");
        assert!(errors.contains("ACME_PREVIEW_KEY: must be 32"), "{errors}");
        assert!(!errors.contains("short-one"), "{errors}");
        assert!(errors.contains("ACME_REGION: is required and has no example"), "{errors}");
        assert!(errors.contains("with_example"), "{errors}");
    }

    #[test]
    fn ten_module_sai_la_loi_cau_hinh() {
        struct Bad;
        impl Module for Bad {
            fn manifest(&self) -> Manifest {
                Manifest::new("Not Valid", "")
            }
        }

        let message =
            read_with(&ConfigSource::default(), vec![Box::new(Bad)]).unwrap_err().to_string();

        assert!(message.contains("- modules: module name `Not Valid` must be"), "{message}");
    }
}
