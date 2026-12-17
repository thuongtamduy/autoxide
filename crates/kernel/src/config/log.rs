//! Log configuration.

use super::{ConfigReader, Invalid, Setting};

pub const LEVEL: Setting = Setting::new(
    "AUTOXIDE_LOG_LEVEL",
    "What to log, as comma-separated directives: a bare level (`trace`, `debug`, `info`, `warn`, `error` or \
     `off`) for everything, and `target=level` for the event targets starting with that crate or module path, \
     the longest match winning. Example: `info,autoxide_notes=debug,hyper=warn` logs module `notes` in detail \
     without the debug output of the HTTP libraries.",
)
.stable()
.with_default("info");

pub const FORMAT: Setting = Setting::new(
    "AUTOXIDE_LOG_FORMAT",
    "Log format: `text` for people reading a terminal, `json` (one object per line) for log \
     collectors.",
)
.stable()
.with_default("text");

/// Log level, from most detailed to most severe; `Off` logs nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    Off,
}

impl LogLevel {
    fn parse(raw: &str) -> Option<Self> {
        Some(match raw.to_ascii_lowercase().as_str() {
            "trace" => LogLevel::Trace,
            "debug" => LogLevel::Debug,
            "info" => LogLevel::Info,
            "warn" => LogLevel::Warn,
            "error" => LogLevel::Error,
            "off" => LogLevel::Off,
            _ => return None,
        })
    }
}

/// Which events are logged (`AUTOXIDE_LOG_LEVEL`): a default level and levels for chosen targets (a crate or module
/// path such as `autoxide_notes` or `hyper`, matching every event target that starts with it, as `RUST_LOG` does).
/// The longest matching target wins; events of no listed target use `default`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LogFilter {
    pub default: LogLevel,
    /// `(target, level)` in the order written.
    pub targets: Vec<(String, LogLevel)>,
}

impl LogFilter {
    /// Logs at `level` and above, whatever the target.
    pub const fn level(level: LogLevel) -> Self {
        LogFilter { default: level, targets: Vec::new() }
    }

    /// Also logs target `target` (and the paths below it) at `level` and above.
    #[must_use]
    pub fn with_target(mut self, target: impl Into<String>, level: LogLevel) -> Self {
        self.targets.push((target.into(), level));
        self
    }

    // Cú pháp là phần chung của `RUST_LOG` / `EnvFilter` mà `Targets` của `tracing-subscriber` hiểu: `mức` hay
    // `đích=mức`, cách nhau bằng dấu phẩy. Kiểm ở đây (không ở host) để chuỗi sai bị báo cùng mọi lỗi cấu hình khác lúc
    // khởi động và ở `autoxide config check`.
    fn parse(raw: &str) -> Result<Self, String> {
        let mut filter = LogFilter::level(LogLevel::Info);
        let mut default_seen = false;
        for directive in raw.split(',').map(str::trim).filter(|part| !part.is_empty()) {
            match directive.split_once('=') {
                None => {
                    let level = LogLevel::parse(directive).ok_or_else(|| {
                        format!(
                            "`{directive}` is neither a level (`trace`, `debug`, `info`, `warn`, `error`, `off`) \
                             nor `target=level`"
                        )
                    })?;
                    if default_seen {
                        return Err("has two bare levels; give the default level once".to_owned());
                    }
                    default_seen = true;
                    filter.default = level;
                }
                Some((target, level)) => {
                    let target = target.trim();
                    let valid = !target.is_empty()
                        && target.bytes().all(|b| b.is_ascii_alphanumeric() || b"_:-".contains(&b));
                    if !valid {
                        return Err(format!(
                            "`{directive}`: the target must be a crate or module path such as \
                             `autoxide_notes` or `hyper::client` (letters, digits, `_`, `-`, `::`)"
                        ));
                    }
                    let level = LogLevel::parse(level.trim()).ok_or_else(|| {
                        format!(
                            "`{directive}`: the level must be `trace`, `debug`, `info`, `warn`, `error` or `off`"
                        )
                    })?;
                    filter.targets.push((target.to_owned(), level));
                }
            }
        }
        Ok(filter)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LogFormat {
    /// Human-readable text lines.
    Text,
    /// One JSON object per line, for machine log collectors.
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LogConfig {
    pub filter: LogFilter,
    pub format: LogFormat,
}

impl LogConfig {
    /// Logs what `filter` lets through, written as `format`.
    pub const fn new(filter: LogFilter, format: LogFormat) -> Self {
        LogConfig { filter, format }
    }

    pub fn read(reader: &mut ConfigReader) -> Result<Self, Invalid> {
        let filter = reader.get_with(&LEVEL, LogFilter::parse);
        let format = reader.get_with(&FORMAT, |raw| match raw {
            "text" => Ok(LogFormat::Text),
            "json" => Ok(LogFormat::Json),
            _ => Err("must be `text` or `json`".to_owned()),
        });
        Ok(LogConfig { filter: filter?, format: format? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigSource;

    fn read(pairs: &[(&str, &str)]) -> Result<LogConfig, String> {
        let source = ConfigSource::from_pairs(pairs.iter().copied());
        let mut reader = ConfigReader::new(&source);
        let config = LogConfig::read(&mut reader);
        reader.finish(config).map(|(config, _)| config).map_err(|errors| errors.to_string())
    }

    #[test]
    fn mac_dinh_la_info_dang_chu() {
        assert_eq!(
            read(&[]).unwrap(),
            LogConfig { filter: LogFilter::level(LogLevel::Info), format: LogFormat::Text }
        );
    }

    #[test]
    fn nhan_moi_muc_va_dinh_dang() {
        for (raw, level) in [
            ("trace", LogLevel::Trace),
            ("debug", LogLevel::Debug),
            ("INFO", LogLevel::Info),
            ("warn", LogLevel::Warn),
            ("error", LogLevel::Error),
            ("off", LogLevel::Off),
        ] {
            assert_eq!(
                read(&[("AUTOXIDE_LOG_LEVEL", raw)]).unwrap().filter,
                LogFilter::level(level)
            );
        }
        assert_eq!(read(&[("AUTOXIDE_LOG_FORMAT", "json")]).unwrap().format, LogFormat::Json);
    }

    #[test]
    fn loc_theo_tung_module() {
        let filter =
            read(&[("AUTOXIDE_LOG_LEVEL", "warn, autoxide_notes=debug,hyper::client=error")])
                .unwrap()
                .filter;
        assert_eq!(
            filter,
            LogFilter::level(LogLevel::Warn)
                .with_target("autoxide_notes", LogLevel::Debug)
                .with_target("hyper::client", LogLevel::Error)
        );
        // Không có mức chung: mặc định `info`.
        let filter = read(&[("AUTOXIDE_LOG_LEVEL", "autoxide_notes=trace")]).unwrap().filter;
        assert_eq!(
            filter,
            LogFilter::level(LogLevel::Info).with_target("autoxide_notes", LogLevel::Trace)
        );
    }

    #[test]
    fn gia_tri_la_bi_tu_choi() {
        let message =
            read(&[("AUTOXIDE_LOG_LEVEL", "verbose"), ("AUTOXIDE_LOG_FORMAT", "xml")]).unwrap_err();
        assert!(message.contains("AUTOXIDE_LOG_LEVEL: `verbose` is neither a level"), "{message}");
        assert!(message.contains("AUTOXIDE_LOG_FORMAT: must be `text` or `json`"), "{message}");
        for (raw, expected) in [
            ("info,hyper=loud", "the level must be"),
            ("info,=debug", "the target must be"),
            ("info,a b=debug", "the target must be"),
            ("info,warn", "two bare levels"),
            ("autoxide_notes[span]=debug", "the target must be"),
        ] {
            let message = read(&[("AUTOXIDE_LOG_LEVEL", raw)]).unwrap_err();
            assert!(message.contains(expected), "{raw}: {message}");
        }
    }
}
