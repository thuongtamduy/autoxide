//! Where configuration values come from: the process environment variables and the `.env` file.

use std::collections::BTreeMap;
use std::path::Path;

use super::{ConfigError, ConfigErrors};

/// Names (never values) of the variables whose line in `content` carries `fragment`. `dotenvy` reports a bad VALUE
/// (spaces outside quotes, an unclosed quote) with the value text only, not the line, so the name has to be found
/// again in the file. Usually exactly one name; more when the same value is repeated on several lines.
fn names_of_lines_with(content: &str, fragment: &str) -> Vec<String> {
    let mut names = Vec::new();
    if fragment.is_empty() {
        return names;
    }
    for (position, _) in content.match_indices(fragment) {
        let line_start = content[..position].rfind('\n').map_or(0, |index| index + 1);
        let prefix = content[line_start..position].trim_end();
        // Chỉ khi phần đứng trước giá trị kết thúc bằng `=` (và tên hợp lệ) thì mới là một dòng `NAME=giá trị`.
        let Some(name) = prefix.trim_end_matches(['"', '\'']).strip_suffix('=') else { continue };
        let name = name.trim().trim_start_matches("export ").trim();
        let valid = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if valid && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// What is wrong in the `.env` file, WITHOUT echoing the line: it often holds a password. Names the variable so the
/// reader knows which line to fix; `dotenvy` alone only gives a character index. `content` is the file's text.
fn dotenv_error_text(error: &dotenvy::Error, content: &str) -> String {
    match error {
        dotenvy::Error::LineParse(text, index) => {
            // `text` là cả dòng (lỗi ở tên) hoặc chỉ phần giá trị (lỗi ở giá trị). Dòng trần không có `=` (một mật
            // khẩu lỡ xuống dòng, kết quả của `openssl rand …`) có thể chính là bí mật nên không bao giờ in.
            let mut names: Vec<String> = text
                .split_once('=')
                .map(|(name, _)| name.trim().trim_start_matches("export ").trim())
                .filter(|name| {
                    name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                })
                .map(str::to_owned)
                .into_iter()
                .collect();
            if names.is_empty() {
                names = names_of_lines_with(content, text);
            }
            match names.as_slice() {
                [name] => format!(
                    "the line of `{name}` cannot be read (problem near character {index} of its value); a value \
                     with spaces or special characters must be in double quotes, for example {name}=\"my value\""
                ),
                [] => format!(
                    "a line cannot be read (problem near character {index}); every line is NAME=value, and a \
                     value with spaces or special characters must be in double quotes"
                ),
                several => format!(
                    "a line cannot be read (problem near character {index}); it is the line of one of {}; a \
                     value with spaces or special characters must be in double quotes",
                    several.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ")
                ),
            }
        }
        other => other.to_string(),
    }
}

/// The set of raw configuration values (name to string), merged from every source.
///
/// Configuration-reading code does not call `std::env::var` directly but goes through this type, so tests
/// can pass values in with [`from_pairs`](Self::from_pairs) without modifying the process environment
/// (which is `unsafe` since Rust 2024 because other threads may be reading it).
#[derive(Debug, Clone, Default)]
pub struct ConfigSource {
    values: BTreeMap<String, String>,
}

impl ConfigSource {
    /// Builds from the given (name, value) pairs.
    pub fn from_pairs<I, K, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        ConfigSource {
            values: pairs.into_iter().map(|(name, value)| (name.into(), value.into())).collect(),
        }
    }

    /// The process environment variables, plus the `.env` file at `dotenv_path` if the file exists. Real
    /// environment variables WIN over the `.env` file, so Docker, systemd or CI can override without
    /// editing the file. Only the binary reads the process environment (feature `host`).
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub fn load(dotenv_path: &Path) -> Result<Self, ConfigErrors> {
        let mut values = BTreeMap::new();

        if dotenv_path.exists() {
            let content = std::fs::read_to_string(dotenv_path).map_err(|error| {
                ConfigErrors::single(ConfigError::file(dotenv_path, error.to_string()))
            })?;
            for pair in dotenvy::from_read_iter(content.as_bytes()) {
                let (name, value) = pair.map_err(|error| {
                    ConfigErrors::single(ConfigError::file(
                        dotenv_path,
                        dotenv_error_text(&error, &content),
                    ))
                })?;
                values.insert(name, value);
            }
        }

        // `vars_os` thay cho `vars`: `vars` panic khi gặp biến không phải UTF-8.
        // Biến như vậy không thể là cấu hình của Autoxide nên bỏ qua.
        for (name, value) in std::env::vars_os() {
            if let (Ok(name), Ok(value)) = (name.into_string(), value.into_string()) {
                values.insert(name, value);
            }
        }

        Ok(ConfigSource { values })
    }

    /// Sets `name` to `value` unless it already has a (non-empty) value. For commands that bring their own
    /// defaults, such as `autoxide demo`: whatever the user set in the environment or `.env` still wins.
    #[must_use]
    pub fn with_default(mut self, name: &str, value: impl Into<String>) -> Self {
        if self.get(name).is_none() {
            self.values.insert(name.to_owned(), value.into());
        }
        self
    }

    /// Sets `name` to `value`, replacing whatever the environment or `.env` said. For commands that must not
    /// inherit a setting, such as `autoxide demo` and its database.
    #[must_use]
    pub fn with_value(mut self, name: &str, value: impl Into<String>) -> Self {
        self.values.insert(name.to_owned(), value.into());
        self
    }

    /// Removes `name`, as if it had never been set.
    #[must_use]
    pub fn without(mut self, name: &str) -> Self {
        self.values.remove(name);
        self
    }

    /// Names of every variable that has a value (even an empty one), sorted by name. For checks such as "is this
    /// `AUTOXIDE_…` name one the program reads?".
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.values.keys().map(String::as_str)
    }

    /// The value of `name`, trimmed of surrounding whitespace. An empty string counts as unset: `VAR=` in a
    /// `.env` file or compose means "use the default". Only the binary and the test kit look up a variable by any
    /// name (feature `host`); a module reads its own declared [`Setting`](super::Setting)s through a
    /// [`ConfigReader`](super::ConfigReader).
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(|value| value.trim()).filter(|value| !value.is_empty())
    }

    /// The value of `setting` as configured (no default): its name, or else the first of its old names that is
    /// set ([`Setting::renamed_from`](super::Setting::renamed_from)). Use it instead of [`get`](Self::get) with
    /// `setting.name`, which misses a value set under an old name.
    pub fn get_setting(&self, setting: &super::Setting) -> Option<&str> {
        self.get(setting.name).or_else(|| self.old_name_set(setting).map(|(_, value)| value))
    }

    /// Name of the variable that points to a file holding the value of `setting`: `<NAME>_FILE`, for a secret only
    /// (`DATABASE_URL_FILE`, `AUTOXIDE_SECRET_KEY_FILE`, …). `None` for a setting that is not secret or opted out
    /// with [`Setting::without_file`](super::Setting::without_file).
    pub fn file_variable(setting: &super::Setting) -> Option<String> {
        (setting.secret && setting.file).then(|| Self::file_name(setting.name))
    }

    /// `<name>_FILE`: the one place that spells the variable that points to a file holding the value of `name`.
    /// For code that works with names, not [`Setting`](super::Setting)s (`autoxide demo` clears and defaults both).
    pub fn file_name(name: &str) -> String {
        format!("{name}_FILE")
    }

    /// The content of the file named by `<NAME>_FILE` (see [`file_variable`](Self::file_variable)), without
    /// surrounding whitespace (a trailing newline is normal in a secret file). `None` when that variable is not set;
    /// `Some(Err(…))` says what is wrong, without the content.
    pub(super) fn file_for(&self, setting: &super::Setting) -> Option<Result<String, String>> {
        let variable = Self::file_variable(setting)?;
        let path = self.get(&variable)?;
        // Đọc file ở đây (không ở chỗ khác): `ConfigSource` là nơi duy nhất chạm môi trường bên ngoài của cấu hình.
        Some(match std::fs::read_to_string(path) {
            Ok(content) if content.trim().is_empty() => {
                Err(format!("`{path}` is empty: put the value of {} in it", setting.name))
            }
            Ok(content) => Ok(content.trim_end().to_owned()),
            Err(error) => Err(format!("cannot read `{path}`: {error}")),
        })
    }

    /// The first old name of `setting` that is set, with its value.
    pub(super) fn old_name_set(&self, setting: &super::Setting) -> Option<(&'static str, &str)> {
        setting.old_names.iter().find_map(|old| self.get(old).map(|value| (*old, value)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chuoi_rong_va_khoang_trang_coi_nhu_khong_dat() {
        let source = ConfigSource::from_pairs([("A", ""), ("B", "   "), ("C", " x ")]);
        assert_eq!(source.get("A"), None);
        assert_eq!(source.get("B"), None);
        assert_eq!(source.get("C"), Some("x"));
        assert_eq!(source.get("MISSING"), None);
    }

    #[test]
    fn dong_tran_khong_co_dau_bang_khong_bi_in_ra() {
        for line in [
            "0123abcdef",
            "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
            "openssl",
        ] {
            let text = dotenv_error_text(&dotenvy::Error::LineParse(line.to_owned(), 10), line);
            assert!(!text.contains(line), "{text}");
        }
        // Có `=` nhưng tên không hợp lệ: cũng không in.
        let text =
            dotenv_error_text(&dotenvy::Error::LineParse("1ST=value".to_owned(), 3), "1ST=value");
        assert!(!text.contains("1ST"), "{text}");
    }

    #[test]
    fn loi_dotenv_nem_ten_bien_khong_lo_mat_khau() {
        let error = dotenvy::Error::LineParse("ADMIN_PASSWORD=pass word secret".to_owned(), 18);
        let text = dotenv_error_text(&error, "ADMIN_PASSWORD=pass word secret");
        assert!(text.contains("ADMIN_PASSWORD"), "{text}");
        assert!(!text.contains("secret"), "{text}");
        let nameless = dotenvy::Error::LineParse("???".to_owned(), 1);
        assert!(!dotenv_error_text(&nameless, "???").contains("???"));
    }

    #[test]
    fn loi_o_gia_tri_van_nem_ten_bien_that_su_doc_tu_file() {
        // `dotenvy` 0.15 chỉ trả phần giá trị khi lỗi nằm ở giá trị: tên phải tìm lại trong file.
        let directory = TempDir::new("value-error");
        let dotenv = directory.0.join(".env");
        std::fs::write(
            &dotenv,
            "AUTOXIDE_OK=1\nADMIN_PASSWORD=pass word hunter2\nexport OTHER=\"unclosed hunter3\n",
        )
        .unwrap();
        let message = ConfigSource::load(&dotenv).unwrap_err().to_string();
        assert!(message.contains("ADMIN_PASSWORD"), "{message}");
        assert!(!message.contains("hunter2"), "{message}");

        std::fs::write(&dotenv, "OTHER=\"unclosed hunter3\n").unwrap();
        let message = ConfigSource::load(&dotenv).unwrap_err().to_string();
        assert!(message.contains("OTHER"), "{message}");
        assert!(!message.contains("hunter3"), "{message}");
    }

    #[test]
    fn bien_file_chi_cho_secret_va_doc_noi_dung_bo_khoang_trang_cuoi() {
        use crate::config::Setting;
        const SECRET: Setting = Setting::new("MY_SECRET", "s.").secret();
        const OWN: Setting = Setting::new("MY_OWN", "o.").secret().without_file();
        const PLAIN: Setting = Setting::new("MY_PLAIN", "p.");
        assert_eq!(ConfigSource::file_variable(&SECRET).as_deref(), Some("MY_SECRET_FILE"));
        assert_eq!(ConfigSource::file_variable(&OWN), None);
        assert_eq!(ConfigSource::file_variable(&PLAIN), None);

        let directory = TempDir::new("secret-file");
        let file = directory.0.join("secret");
        std::fs::write(&file, "hunter2  \n\n").unwrap();
        let path = file.display().to_string();
        let source = ConfigSource::from_pairs([("MY_SECRET_FILE", path.as_str())]);
        assert_eq!(source.file_for(&SECRET), Some(Ok("hunter2".to_owned())));
        assert_eq!(source.file_for(&PLAIN), None);

        std::fs::write(&file, "\n").unwrap();
        let empty = source.file_for(&SECRET).unwrap().unwrap_err();
        assert!(empty.contains("is empty"), "{empty}");
        let missing = ConfigSource::from_pairs([("MY_SECRET_FILE", "/nonexistent/secret")]);
        let error = missing.file_for(&SECRET).unwrap().unwrap_err();
        assert!(error.contains("cannot read"), "{error}");
    }

    #[test]
    fn mac_dinh_khong_de_len_gia_tri_da_dat_nhung_with_value_thi_co() {
        let source =
            ConfigSource::from_pairs([("A", "user")]).with_default("A", "d").with_default("B", "d");
        assert_eq!((source.get("A"), source.get("B")), (Some("user"), Some("d")));
        let source = source.with_value("A", "forced").without("B");
        assert_eq!((source.get("A"), source.get("B")), (Some("forced"), None));
    }

    /// A temporary directory private to one test, removed automatically when done.
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("autoxide-config-{label}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn doc_file_dotenv_va_bien_moi_truong_that_thang() {
        let directory = TempDir::new("dotenv");
        let dotenv = directory.0.join(".env");
        // PATH luôn có trong môi trường của tiến trình test: dùng nó để kiểm thứ
        // tự ưu tiên mà không phải sửa môi trường.
        std::fs::write(
            &dotenv,
            "# chú thích\nAUTOXIDE_TEST_ONLY_IN_FILE=from-file\nQUOTED=\"a b\"\nPATH=from-file\n",
        )
        .unwrap();

        let source = ConfigSource::load(&dotenv).unwrap();

        assert_eq!(source.get("AUTOXIDE_TEST_ONLY_IN_FILE"), Some("from-file"));
        assert_eq!(source.get("QUOTED"), Some("a b"));
        assert_ne!(source.get("PATH"), Some("from-file"));
        assert!(source.get("PATH").is_some());
    }

    #[test]
    fn khong_co_file_dotenv_thi_chi_dung_moi_truong() {
        let directory = TempDir::new("missing");
        let source = ConfigSource::load(&directory.0.join(".env")).unwrap();
        assert!(source.get("PATH").is_some());
    }

    #[test]
    fn file_dotenv_sai_cu_phap_la_loi_co_ten_file() {
        let directory = TempDir::new("broken");
        let dotenv = directory.0.join(".env");
        std::fs::write(&dotenv, "THIS LINE IS NOT VALID\n").unwrap();

        let message = ConfigSource::load(&dotenv).unwrap_err().to_string();

        assert!(message.contains(".env"), "{message}");
    }
}
