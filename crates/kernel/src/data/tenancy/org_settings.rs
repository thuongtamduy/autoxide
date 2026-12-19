//! Settings inherited down the organization tree: time zone, currency, language, tax
//! profile, policy... A module declares its settings with [`OrgSetting`] (`Manifest::org_settings`); when a
//! node sets a value, every node below it uses that value unless it sets a different one itself (chain of
//! settings, a store overrides). If no node on the chain sets it, the setting's default value applies.
//!
//! The kernel holds only the **catalog** (name, description, default, validator); values are stored and
//! served by the `organizations` module. A module with its own inherited data (e.g. per-store prices in its
//! own table) uses the same pattern: read the ancestor chain with
//! [`OrgTree::ancestors`](super::OrgTree::ancestors) then take the nearest value with
//! [`nearest`](super::nearest).

use std::sync::Arc;

use serde_json::Value;

/// Value validator: takes the JSON value the caller sent, returns the normalized value or an English
/// sentence saying clearly what to fix.
pub type OrgSettingCheck = fn(&Value) -> Result<Value, String>;

/// Converter from the value stored under a setting's old key to the new key's value ([`OrgSetting::renamed_from`]);
/// `None` when the old value cannot be converted.
pub type OrgSettingConvert = fn(&Value) -> Option<Value>;

/// A per-node setting declared by a module.
#[derive(Clone, Copy)]
pub struct OrgSetting {
    key: &'static str,
    description: &'static str,
    /// Default value, written as JSON (e.g. `"\"UTC\""`).
    default: Option<&'static str>,
    check: Option<OrgSettingCheck>,
    /// Shape of the value, written as JSON Schema (e.g. `{"type":"boolean"}`): the UI builds the right kind of
    /// input. The validator remains the place that decides which values are valid.
    schema: Option<&'static str>,
    /// Changing it needs the session's recent authentication ([`OrgSetting::needs_step_up`]).
    step_up: bool,
    /// Changing it also needs this permission at the node ([`OrgSetting::guarded_by`]).
    guard: Option<&'static crate::access::Permission>,
    /// The key it had before, and how to convert a value stored under it ([`OrgSetting::renamed_from`]).
    renamed: Option<(&'static str, OrgSettingConvert)>,
}

impl std::fmt::Debug for OrgSetting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrgSetting").field("key", &self.key).finish_non_exhaustive()
    }
}

impl OrgSetting {
    /// Setting `key` (`<module>.<name>`), with an English description for the administrator.
    pub const fn new(key: &'static str, description: &'static str) -> Self {
        OrgSetting {
            key,
            description,
            default: None,
            check: None,
            schema: None,
            step_up: false,
            guard: None,
            renamed: None,
        }
    }

    /// Default value when no node sets it, written as JSON: `.with_default("\"UTC\"")`.
    pub const fn with_default(mut self, json: &'static str) -> Self {
        self.default = Some(json);
        self
    }

    /// Validator (and normalizer) of the value.
    pub const fn checked(mut self, check: OrgSettingCheck) -> Self {
        self.check = Some(check);
        self
    }

    /// Shape of the value written as JSON Schema, for the UI to build an input:
    /// `.with_schema(r#"{"type":"boolean"}"#)`. Must be an object with a `type`; the default must match `type`.
    pub const fn with_schema(mut self, json: &'static str) -> Self {
        self.schema = Some(json);
        self
    }

    /// Changing (or deleting) the setting needs the session's recent authentication, whatever the
    /// permission of the service that stores it: for a setting that loosens a control (e.g. turns off "a second
    /// person approves"). An automation rule cannot change it (`step_up_not_automatable`).
    pub const fn needs_step_up(mut self) -> Self {
        self.step_up = true;
        self
    }

    /// Changing (or deleting) the setting — directly, or by moving a unit so it inherits another value — also needs
    /// `permission` at the node, besides the permission of the service that stores settings: for a setting that is
    /// part of a control the module guards with its own permission (e.g. a limit that decides when a review is needed
    /// needs the reviewer's permission, not merely the right to edit settings). Startup fails when no module declares `permission` (`Manifest::permissions`).
    pub const fn guarded_by(mut self, permission: &'static crate::access::Permission) -> Self {
        self.guard = Some(permission);
        self
    }

    /// The setting was called `old` (same module) and its value is now `convert(old value)`: the store of setting
    /// values (module `organizations`) moves every value saved under `old` to this key, converted, so a value a tenant
    /// set (a security limit) is never lost to the default. A stored value that does not convert ([`convert_old`]
    /// gives `None`) stays under `old` and the store reports it, so nothing silently falls back to the default.
    /// Startup fails when `old` is not `<module>.<name>` or is the key of a declared setting.
    /// `.renamed_from("auth.session_days", |days| Some((days.as_i64()? * 1440).into()))`.
    ///
    /// [`convert_old`]: Self::convert_old
    pub const fn renamed_from(mut self, old: &'static str, convert: OrgSettingConvert) -> Self {
        self.renamed = Some((old, convert));
        self
    }

    /// The key it had before ([`renamed_from`](Self::renamed_from)).
    pub fn old_key(&self) -> Option<&'static str> {
        self.renamed.map(|(old, _)| old)
    }

    /// The value to store under this key for `old`, a value stored under [`old_key`](Self::old_key): converted, then
    /// checked and normalized like a new value ([`check`](Self::check)). `None` when the setting was not renamed, the
    /// value does not convert, or the converted value is invalid.
    pub fn convert_old(&self, old: &Value) -> Option<Value> {
        let (_, convert) = self.renamed?;
        self.check(&convert(old)?).ok()
    }

    /// The module's permission changing it also needs ([`guarded_by`](Self::guarded_by)).
    pub fn guard(&self) -> Option<&'static crate::access::Permission> {
        self.guard
    }

    /// Whether changing it needs the session's recent authentication ([`needs_step_up`](Self::needs_step_up)).
    pub fn requires_step_up(&self) -> bool {
        self.step_up
    }

    /// JSON Schema of the value; `None` when the module does not declare one.
    pub fn schema(&self) -> Option<Value> {
        self.schema.and_then(|json| serde_json::from_str(json).ok())
    }

    pub fn key(&self) -> &'static str {
        self.key
    }

    pub fn description(&self) -> &'static str {
        self.description
    }

    /// Default value; `None` when there is none (or the JSON was declared wrongly, which
    /// `declaration_problems` reports).
    pub fn default_value(&self) -> Option<Value> {
        self.default.and_then(|json| serde_json::from_str(json).ok())
    }

    /// Validates `value`; returns the normalized value. With no validator: accepts every value except `null`.
    pub fn check(&self, value: &Value) -> Result<Value, String> {
        if value.is_null() {
            return Err("must not be null; delete the setting to inherit it instead".to_owned());
        }
        match self.check {
            Some(check) => check(value),
            None => Ok(value.clone()),
        }
    }
}

/// Every per-node setting of the registered modules, in name order. Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct OrgSettingCatalog(Arc<Vec<OrgSetting>>);

impl OrgSettingCatalog {
    pub(crate) fn new(mut settings: Vec<OrgSetting>) -> Self {
        settings.sort_by_key(|setting| setting.key);
        OrgSettingCatalog(Arc::new(settings))
    }

    /// A prebuilt catalog (tests, modules that build their own).
    pub fn of(settings: Vec<OrgSetting>) -> Self {
        OrgSettingCatalog::new(settings)
    }

    pub fn get(&self, key: &str) -> Option<&OrgSetting> {
        self.0.iter().find(|setting| setting.key == key)
    }

    pub fn iter(&self) -> impl Iterator<Item = &OrgSetting> {
        self.0.iter()
    }

    /// Every renamed setting, with its old key ([`OrgSetting::renamed_from`]): what the store moves.
    pub fn renamed(&self) -> impl Iterator<Item = (&'static str, &OrgSetting)> {
        self.0.iter().filter_map(|setting| setting.old_key().map(|old| (old, setting)))
    }
}

/// Declaration problem of module `module`: the name must be `<module>.<name>` (lowercase, digits, `_`), not
/// duplicated, with a description, and the default must be valid JSON that passes the validator.
pub(crate) fn declaration_problems(
    module: &str,
    declared: &[OrgSetting],
    seen: &mut Vec<&'static str>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for setting in declared {
        let key = setting.key;
        let valid =
            key.strip_prefix(module).and_then(|rest| rest.strip_prefix('.')).is_some_and(|name| {
                !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            });
        if !valid {
            problems.push(format!(
                "organization setting `{key}` of module `{module}` must be named `{module}.<name>` \
                 (lower-case letters, digits, `_`)"
            ));
        }
        if seen.contains(&key) {
            problems.push(format!("organization setting `{key}` is declared twice (as a per-node setting, or as a per-tenant setting: a key lives in one scope only)"));
        }
        seen.push(key);
        if setting.description.trim().is_empty() {
            problems.push(format!("organization setting `{key}` has no description"));
        }
        if let Some(json) = setting.default {
            match serde_json::from_str::<Value>(json) {
                Ok(value) => {
                    if let Err(reason) = setting.check(&value) {
                        problems.push(format!(
                            "the default of organization setting `{key}` is invalid: {reason}"
                        ));
                    }
                }
                Err(_) => problems.push(format!(
                    "the default of organization setting `{key}` is not JSON: {json}"
                )),
            }
        }
        if let Some(json) = setting.schema {
            problems.extend(schema_problem(key, json, setting.default_value()));
        }
    }
    // Tên cũ: cùng module, không trùng tên đang khai (của mình hay module khác đã xét), không hai cài đặt cùng tên cũ.
    for setting in declared {
        let Some(old) = setting.old_key() else { continue };
        let key = setting.key;
        if !old.strip_prefix(module).is_some_and(|rest| rest.starts_with('.') && rest.len() > 1) {
            problems.push(format!(
                "organization setting `{key}` is renamed from `{old}`, which is not a key of module `{module}`"
            ));
        }
        if seen.contains(&old) {
            problems.push(format!(
                "organization setting `{key}` is renamed from `{old}`, which is still declared or is the old key of \
                 another setting"
            ));
        }
        seen.push(old);
    }
    problems
}

/// The permission guarding a setting ([`OrgSetting::guarded_by`]) must be one some module declares
/// (`Manifest::permissions`, or the kernel's own): otherwise nobody could ever be granted it, and the setting
/// could never be changed.
pub(crate) fn guard_problems(
    module: &str,
    declared: &[OrgSetting],
    permissions: &crate::access::PermissionCatalog,
) -> Vec<String> {
    declared
        .iter()
        .filter_map(|setting| Some((setting.key, setting.guard?.name())))
        .filter(|(_, permission)| !permissions.contains(permission))
        .map(|(key, permission)| {
            format!(
                "organization setting `{key}` of module `{module}` is guarded by permission \
                 `{permission}`, which no module declares; declare it in `Manifest::permissions` \
                 of the module that owns it, or remove `guarded_by`"
            )
        })
        .collect()
}

/// The schema must be a JSON object with a `type` among the JSON Schema types; the default (if any) matches
/// `type`.
fn schema_problem(key: &str, json: &str, default: Option<Value>) -> Option<String> {
    let schema = serde_json::from_str::<Value>(json).ok();
    let kind = schema.as_ref().and_then(|schema| schema.get("type")).and_then(Value::as_str);
    let Some(kind) = kind else {
        return Some(format!(
            "the schema of organization setting `{key}` must be a JSON object with a `type`: {json}"
        ));
    };
    let matches = |value: &Value| match kind {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        _ => false,
    };
    if !["string", "boolean", "integer", "number", "array", "object"].contains(&kind) {
        return Some(format!(
            "the schema of organization setting `{key}` has an unknown type `{kind}`"
        ));
    }
    match default {
        Some(value) if !matches(&value) => Some(format!(
            "the default of organization setting `{key}` is not of the schema's type `{kind}`"
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upper(value: &Value) -> Result<Value, String> {
        value
            .as_str()
            .map(|text| Value::from(text.to_uppercase()))
            .ok_or_else(|| "must be text".to_owned())
    }

    fn days_to_minutes(days: &Value) -> Option<Value> {
        Some(Value::from(days.as_i64()?.checked_mul(1440)?))
    }

    fn positive(value: &Value) -> Result<Value, String> {
        match value.as_i64() {
            Some(minutes) if minutes > 0 => Ok(value.clone()),
            _ => Err("must be a positive whole number".to_owned()),
        }
    }

    // Đổi tên cài đặt: giá trị dưới tên cũ chuyển đổi rồi kiểm như giá trị mới; không đổi được thì `None` (bên lưu giữ
    // nguyên dòng cũ); tên cũ phải thuộc module và không trùng tên đang khai.
    #[test]
    fn doi_ten_cai_dat_chuyen_gia_tri_cu() {
        let renamed = OrgSetting::new("auth.session_idle_minutes", "Minutes.")
            .checked(positive)
            .renamed_from("auth.session_days", days_to_minutes);
        assert_eq!(renamed.old_key(), Some("auth.session_days"));
        assert_eq!(renamed.convert_old(&Value::from(2)), Some(Value::from(2880)));
        assert_eq!(renamed.convert_old(&Value::from("x")), None);
        assert_eq!(renamed.convert_old(&Value::from(0)), None, "the converted value is checked");
        assert_eq!(OrgSetting::new("auth.x", "X.").convert_old(&Value::from(1)), None);
        let mut seen = Vec::new();
        assert!(declaration_problems("auth", &[renamed], &mut seen).is_empty());
        let catalog = OrgSettingCatalog::of(vec![renamed, OrgSetting::new("auth.y", "Y.")]);
        let moved: Vec<_> = catalog.renamed().map(|(old, setting)| (old, setting.key())).collect();
        assert_eq!(moved, [("auth.session_days", "auth.session_idle_minutes")]);

        let bad = [
            OrgSetting::new("auth.a", "A.").renamed_from("shop.a", days_to_minutes),
            OrgSetting::new("auth.b", "B.").renamed_from("auth.c", days_to_minutes),
            OrgSetting::new("auth.c", "C."),
            OrgSetting::new("auth.d", "D.").renamed_from("auth.session_days", days_to_minutes),
        ];
        let problems = declaration_problems("auth", &bad, &mut seen);
        assert_eq!(problems.len(), 3, "{problems:#?}");
    }

    #[test]
    fn khai_bao_sai_bao_cung_luc_va_kiem_gia_tri() {
        let good = OrgSetting::new("shop.code", "Code.").with_default("\"ab\"").checked(upper);
        let mut seen = Vec::new();
        assert!(declaration_problems("shop", &[good], &mut seen).is_empty());
        assert_eq!(good.default_value(), Some(Value::from("ab")));
        assert_eq!(good.check(&Value::from("x")).unwrap(), Value::from("X"));
        assert!(good.check(&Value::Null).is_err());
        let bad = [
            OrgSetting::new("other.code", "Wrong module."),
            OrgSetting::new("shop.code", "Twice."),
            OrgSetting::new("shop.empty", " "),
            OrgSetting::new("shop.json", "Bad JSON.").with_default("{"),
            OrgSetting::new("shop.check", "Bad default.").with_default("1").checked(upper),
            OrgSetting::new("shop.schema", "Schema without type.").with_schema("{}"),
            OrgSetting::new("shop.kind", "Default of another type.")
                .with_default("1")
                .with_schema(r#"{"type":"boolean"}"#),
        ];
        let problems = declaration_problems("shop", &bad, &mut seen);
        assert_eq!(problems.len(), 7, "{problems:#?}");
        let typed = OrgSetting::new("shop.flag", "Flag.")
            .with_default("true")
            .with_schema(r#"{"type":"boolean"}"#);
        assert!(declaration_problems("shop", &[typed], &mut Vec::new()).is_empty());
        assert_eq!(typed.schema(), Some(serde_json::json!({"type": "boolean"})));
        let catalog = OrgSettingCatalog::new(vec![bad[4], good]);
        let keys: Vec<&str> = catalog.iter().map(OrgSetting::key).collect();
        assert_eq!(keys, ["shop.check", "shop.code"]);
        assert!(catalog.get("shop.code").is_some());
    }

    const GUARD: crate::access::Permission =
        crate::access::Permission::new("shop.cash.approve", "Approve a large cash difference.");

    /// A module whose setting is guarded by `GUARD`, declaring that permission or not.
    struct Guarded {
        declares: bool,
    }

    impl crate::module::Module for Guarded {
        fn manifest(&self) -> crate::module::Manifest {
            let manifest =
                crate::module::Manifest::new("shop", "").org_settings([OrgSetting::new(
                    "shop.cash_limit",
                    "Cash difference above which a second person approves.",
                )
                .with_default("100")
                .guarded_by(&GUARD)]);
            if self.declares { manifest.permissions([GUARD]) } else { manifest }
        }
    }

    // Permission canh cài đặt mà không module nào khai thì không ai được cấp: cài đặt không bao giờ sửa được.
    // Khởi động phải dừng, nói rõ cài đặt nào, permission nào, sửa ra sao.
    #[test]
    fn permission_canh_cai_dat_phai_duoc_khai_luc_khoi_dong() {
        use crate::module::Modules;
        let error = Modules::new(vec![Box::new(Guarded { declares: false })]).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("`shop.cash_limit`"), "{message}");
        assert!(message.contains("`shop.cash.approve`, which no module declares"), "{message}");
        assert!(message.contains("Manifest::permissions"), "{message}");
        let modules = Modules::new(vec![Box::new(Guarded { declares: true })]).unwrap();
        assert!(modules.permissions().contains("shop.cash.approve"));
    }
}
