//! Describes a configuration variable.

/// A configuration variable, declared with `const` next to the code that uses it.
///
/// Declare it ONCE and it serves four purposes: reading the value, reporting errors, printing it in the
/// `autoxide config` command, and generating the `.env.example` file. This way the configuration
/// documentation cannot drift from the code.
///
/// ```
/// use autoxide_kernel::config::Setting;
///
/// const HTTP_BIND: Setting =
///     Setting::new("AUTOXIDE_HTTP_BIND", "Address the HTTP server listens on.")
///         .with_default("127.0.0.1:8080");
/// assert_eq!(HTTP_BIND.default, Some("127.0.0.1:8080"));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Setting {
    /// Environment variable name. The industry-standard name if there is one (`DATABASE_URL`), otherwise
    /// prefixed with `AUTOXIDE_`.
    pub name: &'static str,
    /// Description for the installer, in English, one or two sentences.
    pub description: &'static str,
    /// Value used when the variable is not set. `None` means it must be set
    /// (or it is an optional variable - see [`ConfigReader::optional`](super::ConfigReader::optional)).
    pub default: Option<&'static str>,
    /// The value is a secret: never printed in error messages or by the
    /// `autoxide config` command.
    pub secret: bool,
    /// For a secret: also read from the file named by `<NAME>_FILE` (Docker / Kubernetes secrets). `true` by default;
    /// [`Setting::without_file`] turns it off for a setting that declares its own `_FILE` variable.
    pub file: bool,
    /// Illustrative value for `.env.example` when there is no default. It must be a value the setting accepts:
    /// commands that only print what the program declares (`autoxide openapi`, `autoxide mcp-manifest`…) read it when a
    /// required setting is not set. The server never does.
    pub example: Option<&'static str>,
    /// Names this variable had before it was renamed, newest first. Each is still read when the current name is
    /// not set, with a warning naming the current one ([`SettingValue::rename_warning`](super::SettingValue::rename_warning)),
    /// for at least one minor release and six months (`docs/COMPATIBILITY.md`). Set them with
    /// [`Setting::renamed_from`].
    pub old_names: &'static [&'static str],
    /// The variable is part of the stable configuration (`docs/COMPATIBILITY.md`): from the first stable major version (`1.x`) its name, meaning and
    /// default change only in a major release. `false` means an **advanced** setting that may change in a minor
    /// release. Set it with [`Setting::stable`].
    pub stable: bool,
}

impl Setting {
    // `const fn`: gọi được lúc biên dịch, nên `Setting` khai được bằng `const`.
    pub const fn new(name: &'static str, description: &'static str) -> Self {
        Setting {
            name,
            description,
            default: None,
            secret: false,
            file: true,
            example: None,
            old_names: &[],
            stable: false,
        }
    }

    pub const fn with_default(mut self, default: &'static str) -> Self {
        self.default = Some(default);
        self
    }

    pub const fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    /// A secret that declares its own `<NAME>_FILE` setting: no generic `_FILE` variable for it (see
    /// `ConfigSource::file_for`).
    pub const fn without_file(mut self) -> Self {
        self.file = false;
        self
    }

    pub const fn with_example(mut self, example: &'static str) -> Self {
        self.example = Some(example);
        self
    }

    /// Marks the variable as stable (see [`Setting::stable`](#structfield.stable)). The default is advanced, so a
    /// new setting promises nothing until someone adds this call and lists it in `docs/COMPATIBILITY.md`.
    ///
    /// ```
    /// use autoxide_kernel::config::Setting;
    ///
    /// const PORT: Setting = Setting::new("PORT", "Port.").with_default("8080").stable();
    /// assert!(PORT.stable);
    /// assert!(!Setting::new("OTHER", "Other.").stable);
    /// ```
    pub const fn stable(mut self) -> Self {
        self.stable = true;
        self
    }

    /// The variable used to be called by each name in `old` (newest first): keep reading them when the current
    /// name is not set, and warn without printing the value (`autoxide serve` logs it, `autoxide config` and
    /// `autoxide doctor` show it, `.env.example` lists the old names). The way to rename a setting without
    /// breaking an existing `.env`.
    ///
    /// ```
    /// use autoxide_kernel::config::Setting;
    ///
    /// const LIMIT: Setting = Setting::new("AUTOXIDE_UPLOAD_LIMIT", "Largest upload, in bytes.")
    ///     .with_default("1048576")
    ///     .renamed_from(&["AUTOXIDE_MAX_UPLOAD"]);
    /// assert_eq!(LIMIT.old_names, ["AUTOXIDE_MAX_UPLOAD"]);
    /// ```
    pub const fn renamed_from(mut self, old: &'static [&'static str]) -> Self {
        self.old_names = old;
        self
    }
}
