//! The event of a changed per-tenant setting.

use super::*;

/// Event: a tenant setting was just set or removed. Needs the settings permission to be received outside the server:
/// the values are what `GET /api/v1/kernel/settings` shows only to its holders.
pub(crate) const SETTING_CHANGED: EventInfo = EventInfo::of::<SettingChanged>(
    "A setting of the tenant was set or removed; carries the old and new value, never those of a secret setting.",
)
.personal(SETTINGS_MANAGE);

/// Payload of `kernel.setting_changed`: which per-tenant setting changed, from what to what. Never carries a value of a
/// secret setting (`secret`), old or new.
///
/// A module that keeps something derived from its setting subscribes to the event and reads the payload with
/// `serde_json::from_value::<SettingChanged>(event.payload.clone())`. Events may arrive twice and out of order: treat
/// `after` as a hint of what changed, and read the value in force with [`TenantSettings::get`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[non_exhaustive]
pub struct SettingChanged {
    /// Name of the setting, `<module>.<key>`.
    pub name: String,
    /// `true` when set, `false` when removed.
    pub set: bool,
    /// The setting is secret, or its earlier value was stored as one: neither value is given.
    #[serde(default)]
    pub secret: bool,
    /// The value before the change; absent when the tenant had not set it, or for a secret setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// The value now; absent when removed, or for a secret setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

impl Event for SettingChanged {
    const NAME: &'static str = "kernel.setting_changed";
}

impl SettingChanged {
    /// The change of `setting` from the stored row `before` to the value `after` (`None`: removed).
    //
    // Bí mật khi MỘT trong hai bên bí mật: khai báo hiện tại, hay dòng cũ đã niêm phong (setting từng khai secret). Dòng cũ lưu
    // chữ trơn của setting nay khai secret cũng không đi ra. Chỗ duy nhất đưa giá trị vào event là hàm này.
    pub(super) fn of(
        setting: &TenantSetting,
        before: Option<&SettingRow>,
        after: Option<&str>,
    ) -> Self {
        let secret = setting.secret || before.is_some_and(|row| row.secret);
        SettingChanged {
            name: setting.name.to_owned(),
            set: after.is_some(),
            secret,
            before: before.filter(|_| !secret).map(|row| row.value.clone()),
            after: after.filter(|_| !secret).map(str::to_owned),
        }
    }

    /// The removal of the stored row `row` of a setting no module declares any more. Its value is never given: nobody can
    /// say whether it was a secret.
    pub(super) fn pruned(row: &str, secret: bool) -> Self {
        SettingChanged { name: row.to_owned(), set: false, secret, before: None, after: None }
    }
}
