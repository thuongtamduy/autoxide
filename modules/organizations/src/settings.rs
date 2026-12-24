//! Cài đặt kế thừa theo cây: ba cài đặt chung do module khai (múi giờ, tiền tệ,
//! ngôn ngữ), và service lưu / đọc giá trị theo nút cho MỌI cài đặt module khác khai
//! (`Manifest::org_settings`). Giá trị hiệu lực của một nút = giá trị của nút gần nhất trên chuỗi
//! tổ tiên (gồm chính nó) có đặt; không nút nào đặt → mặc định của cài đặt.

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Queries, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::{TimeZone, Timestamp};
use autoxide_kernel::unstable::tenancy::{
    OrgSetting, OrgSettingStore, SettingSystem, StoredOrgSetting,
};
use serde_json::Value;
use uuid::Uuid;

use crate::api::EffectiveSetting;
use crate::entity::Setting;
use crate::events::{self, SettingValue};
use crate::permissions::{SETTINGS_WRITE, UNITS_READ};
use crate::service::OrgService;

/// Múi giờ IANA của nút (giờ mở cửa, báo cáo theo ngày, nhắc lịch).
pub(crate) const TIMEZONE: OrgSetting = OrgSetting::new(
    "organizations.timezone",
    "IANA time zone of the unit, e.g. `Asia/Ho_Chi_Minh`: opening hours, daily reports and \
     reminders use it.",
)
.with_default("\"UTC\"")
.with_schema(r#"{"type":"string","format":"iana-time-zone","examples":["Asia/Ho_Chi_Minh"]}"#)
.checked(time_zone);

/// Tiền tệ của nút (ISO 4217).
pub(crate) const CURRENCY: OrgSetting = OrgSetting::new(
    "organizations.currency",
    "Currency of the unit (ISO 4217 code, e.g. `VND`): prices and amounts are in it.",
)
.with_schema(r#"{"type":"string","pattern":"^[A-Z]{3}$","examples":["VND"]}"#)
.checked(currency);

/// Ngôn ngữ của nút (thư gửi khách, giao diện mặc định).
pub(crate) const LANGUAGE: OrgSetting = OrgSetting::new(
    "organizations.language",
    "Language of the unit (`en` or `vi`): mails to its users and its default interface \
     language.",
)
.with_default("\"en\"")
.with_schema(r#"{"type":"string","enum":["en","vi"]}"#)
.checked(language);

pub(crate) fn all() -> Vec<OrgSetting> {
    vec![TIMEZONE, CURRENCY, LANGUAGE]
}

fn text(value: &Value) -> Result<&str, String> {
    value.as_str().map(str::trim).ok_or_else(|| "must be a string".to_owned())
}

fn time_zone(value: &Value) -> Result<Value, String> {
    let raw = text(value)?;
    TimeZone::get(raw).map(|_| Value::from(raw)).ok_or_else(|| {
        "must be an IANA time zone name, e.g. `Asia/Ho_Chi_Minh` or `UTC`".to_owned()
    })
}

fn currency(value: &Value) -> Result<Value, String> {
    let raw = text(value)?;
    autoxide_kernel::currency::Currency::parse(raw)
        .map(|currency| Value::from(currency.code()))
        .map_err(|_| "must be an ISO 4217 currency code, e.g. `VND` or `USD`".to_owned())
}

fn language(value: &Value) -> Result<Value, String> {
    let raw = text(value)?.to_ascii_lowercase();
    let known = [autoxide_kernel::i18n::Language::En, autoxide_kernel::i18n::Language::Vi];
    known
        .iter()
        .find(|language| language.tag() == raw)
        .map(|language| Value::from(language.tag()))
        .ok_or_else(|| "must be `en` or `vi`".to_owned())
}

impl OrgService {
    /// Giá trị hiệu lực của mọi cài đặt ở nút `unit_id` (cần `organizations.units.read` phủ nút).
    pub(crate) async fn effective_settings(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        unit_id: Uuid,
    ) -> Result<Vec<EffectiveSetting>, Error> {
        principal.may_attempt(&UNITS_READ)?;
        self.get(tenant, principal, unit_id).await?;
        self.resolve_settings(tenant, OrgId::from_uuid(unit_id), None).await
    }

    /// Giá trị hiệu lực (một cài đặt `only`, hay mọi cài đặt) ở nút `org`, qua hệ cài đặt của kernel (cache theo
    /// khách: lần đọc trúng cache không chạy câu nào).
    pub(crate) async fn resolve_settings(
        &self,
        tenant: &TenantContext,
        org: OrgId,
        only: Option<&str>,
    ) -> Result<Vec<EffectiveSetting>, Error> {
        let settings = self.setting_system()?;
        let found = match only {
            Some(key) => settings.effective(tenant, org, key).await?.into_iter().collect(),
            None => settings.effective_all(tenant, org).await?,
        };
        Ok(found
            .into_iter()
            .map(|effective| EffectiveSetting {
                key: effective.key,
                value: effective.value,
                source_unit_id: effective.source,
                inherited: effective.inherited,
            })
            .collect())
    }

    /// Khoá cài đặt theo nút của khách tới hết `transaction` rồi đọc mọi giá trị trong đó — cho quyết định một lần ghi
    /// dựa vào (dời nút): không cache, không bản sao trễ, lần lưu cài đặt đồng thời phải chờ.
    pub(crate) async fn locked_values(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
    ) -> Result<Vec<StoredOrgSetting>, Error> {
        self.setting_system()?.lock(transaction, tenant).await?;
        stored(transaction, &self.catalog).await
    }

    /// Dời nút `unit` từ dưới `old_parent` sang dưới `new_parent` có đổi giá trị hiệu lực của cài đặt `key` ở nút (và
    /// phần nhánh kế thừa từ nút) không: không khi nút tự đặt giá trị, hay hai nút cha cùng giá trị hiệu lực. Đọc trong
    /// `transaction` (`values` từ `locked_values`), trước khi dời.
    pub(crate) async fn inherited_changes(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        values: &[StoredOrgSetting],
        (unit, old_parent, new_parent): (Uuid, Option<Uuid>, Uuid),
        key: &str,
    ) -> Result<bool, Error> {
        let system = self.setting_system()?;
        let value_at = async |org: Option<Uuid>| -> Result<_, Error> {
            match org {
                Some(org) => {
                    system
                        .effective_in(transaction, tenant, OrgId::from_uuid(org), key, values)
                        .await
                }
                None => Ok(None),
            }
        };
        let here = value_at(Some(unit)).await?;
        if here.as_ref().is_some_and(|here| !here.inherited) {
            return Ok(false);
        }
        let before = value_at(old_parent).await?.and_then(|found| found.value);
        let after = value_at(Some(new_parent)).await?.and_then(|found| found.value);
        Ok(before != after)
    }

    /// Có cài đặt theo nút nào mang luật chéo (vd "lý do cần ảnh ⊆ lý do được phép") không: dời nút khi đó cũng
    /// khoá cài đặt và chạy luật (`check_moved`).
    pub(crate) fn has_cross_rules(&self) -> bool {
        self.settings.as_ref().is_some_and(|system| {
            self.catalog.iter().any(|setting| system.has_rules(setting.key()))
        })
    }

    /// Sau khi dời nhánh của `unit` trong `transaction` (`values` từ `locked_values`, đọc trước khi dời): chạy luật chéo
    /// của cài đặt theo nút như khi lưu thẳng — dời đổi giá trị kế thừa của cả nhánh, có thể làm nhánh trái luật mà lần
    /// lưu sẽ từ chối. Xét nút dời và mọi nút trong nhánh tự đặt giá trị của khoá có luật: nút khác thấy y như nút cha
    /// của nó, nên cha qua luật thì nó cũng qua. Tổ tiên đọc trong `transaction` (cây đã dời). Lỗi 422 như khi lưu.
    pub(crate) async fn check_moved(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        values: &[StoredOrgSetting],
        unit: Uuid,
    ) -> Result<(), Error> {
        let Some(system) = self.settings.as_ref() else { return Ok(()) };
        let ruled: Vec<&str> = self
            .catalog
            .iter()
            .map(|setting| setting.key())
            .filter(|key| system.has_rules(key))
            .collect();
        if ruled.is_empty() {
            return Ok(());
        }
        let unit = OrgId::from_uuid(unit);
        let mut nodes = vec![unit];
        for row in values {
            if ruled.contains(&row.key.as_str())
                && !nodes.contains(&row.org)
                && OrgTree::is_within(transaction, tenant.id(), row.org, &[unit]).await?
            {
                nodes.push(row.org);
            }
        }
        for node in nodes {
            for key in &ruled {
                let own = values.iter().find(|row| row.org == node && row.key == *key);
                let own = own.map(|row| row.value.clone());
                system
                    .check_org_change(transaction, tenant, node, key, own.as_ref(), values.to_vec())
                    .await?;
            }
        }
        Ok(())
    }

    fn setting_system(&self) -> Result<&SettingSystem, Error> {
        self.settings.as_ref().ok_or_else(|| {
            Error::internal("module `organizations` needs the kernel's settings system")
        })
    }

    /// Đặt cài đặt `key` của nút `unit_id` thành `value` (cần `organizations.settings.write` phủ
    /// nút, cộng permission module canh cài đặt đó nếu có — `OrgSetting::guarded_by`; nút phải hoạt động). Trả giá
    /// trị hiệu lực mới.
    pub(crate) async fn set_setting(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        unit_id: Uuid,
        key: &str,
        value: Option<Value>,
    ) -> Result<EffectiveSetting, Error> {
        principal.may_attempt(&SETTINGS_WRITE)?;
        let declared = self.catalog.get(key).copied().ok_or_else(|| setting_unknown(key))?;
        // Cài đặt nới một kiểm soát (vd bỏ "người thứ hai duyệt"): phiên vừa xác nhận lại (step-up), luật tự động không
        // đổi được.
        if declared.requires_step_up() {
            principal.require_fresh(&SETTINGS_WRITE)?;
        }
        // Cài đặt thuộc một kiểm soát module tự canh bằng permission riêng (vd ngưỡng chênh lệch tiền két → quyền của
        // người thứ hai duyệt): quyền sửa cài đặt chung không đủ.
        if let Some(guard) = declared.guard() {
            principal.require(guard)?;
        }
        let checked = match &value {
            Some(value) => {
                Some(declared.check(value).map_err(|reason| setting_invalid(key, &reason))?)
            }
            None => None,
        };
        self.get(tenant, principal, unit_id).await?;
        let org = OrgId::from_uuid(unit_id);
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &SETTINGS_WRITE, OrgTarget::unowned(org)).await?;
        if let Some(guard) = declared.guard() {
            principal.require_write_at(&transaction, guard, OrgTarget::unowned(org)).await?;
        }
        // Khoá theo khách trước khi ghi: luật chéo của kernel (vd lý do cần ảnh ⊆ lý do được phép) đọc giá trị trong
        // transaction, nên hai lần lưu đồng thời không cùng lọt luật; dời nút đọc giá trị kế thừa dưới cùng khoá, nên
        // không quyết theo giá trị cũ khi một lần lưu đang dở.
        let system = self.setting_system()?;
        system.lock(&transaction, tenant).await?;
        // Bộ kiểm của module khai cài đặt (đọc dữ liệu của khách), như cài đặt cấp khách.
        system.check_org_guards(&transaction, tenant, org, key, checked.as_ref()).await?;
        if system.has_rules(key) {
            let stored = stored(&transaction, &self.catalog).await?;
            system
                .check_org_change(&transaction, tenant, org, key, checked.as_ref(), stored)
                .await?;
        }
        let before = transaction
            .find::<Setting>()
            .filter(Setting::ORG_ID.eq(unit_id))
            .filter(Setting::KEY.eq(key.to_owned()))
            .one()
            .await?;
        // Cài đặt đổi tên: giá trị còn nằm dưới khoá cũ ở nút này (job chưa chuyển) là giá trị đang hiệu lực. Đặt hay xoá
        // giá trị mới thì bỏ luôn dòng cũ, kẻo nó hiện lại (và job ghi hẳn lại) sau khi người dùng đã đổi / xoá.
        let mut old_value = None;
        if let Some(old_key) = declared.old_key() {
            let old = transaction
                .find::<Setting>()
                .filter(Setting::ORG_ID.eq(unit_id))
                .filter(Setting::KEY.eq(old_key.to_owned()))
                .one()
                .await?;
            old_value = old
                .and_then(|row| serde_json::from_str::<Value>(&row.value).ok())
                .and_then(|value| declared.convert_old(&value));
            transaction
                .delete::<Setting>()
                .filter(Setting::ORG_ID.eq(unit_id))
                .filter(Setting::KEY.eq(old_key.to_owned()))
                .exec()
                .await?;
        }
        match &checked {
            Some(value) => {
                let row = Setting {
                    tenant_id: TenantKey::new(tenant.id()),
                    org_id: unit_id,
                    key: key.to_owned(),
                    value: value.to_string(),
                    updated_by: Some(principal.user_id()),
                    updated_at: Timestamp::now(),
                };
                transaction
                    .insert(row)
                    .on_conflict_update(
                        [Setting::TENANT_ID.key(), Setting::ORG_ID.key(), Setting::KEY.key()],
                        [
                            Setting::VALUE.updated(),
                            Setting::UPDATED_BY.updated(),
                            Setting::UPDATED_AT.updated(),
                        ],
                    )
                    .exec()
                    .await?;
            }
            None => {
                transaction
                    .delete::<Setting>()
                    .filter(Setting::ORG_ID.eq(unit_id))
                    .filter(Setting::KEY.eq(key.to_owned()))
                    .exec()
                    .await?;
            }
        }
        let old =
            before.and_then(|row| serde_json::from_str::<Value>(&row.value).ok()).or(old_value);
        let change = Change::updated(
            SettingValue { org_id: unit_id, key: key.to_owned(), value: old },
            SettingValue { org_id: unit_id, key: key.to_owned(), value: checked },
        );
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::unit_subject(unit_id),
                &events::SettingChanged(change),
            )
            .await?;
        transaction.commit().await?;
        system.changed(tenant.id());
        let effective = self.resolve_settings(tenant, org, Some(key)).await?;
        effective.into_iter().next().ok_or_else(|| setting_unknown(key))
    }
}

/// Kho giá trị theo nút cắm vào hệ cài đặt của kernel: mọi giá trị của một khách trong một câu.
/// Mang danh mục cài đặt để trình bày giá trị của cài đặt đổi tên dưới khoá mới (`settings_rename`).
pub(crate) struct Store(pub autoxide_kernel::unstable::tenancy::OrgSettingCatalog);

#[autoxide_kernel::async_trait]
impl OrgSettingStore for Store {
    async fn stored(&self, tenant: &TenantContext) -> Result<Vec<StoredOrgSetting>, Error> {
        stored(&tenant.db().read(), &self.0).await
    }
}

// Mọi giá trị đã đặt của khách, đọc qua `handle` (handle đọc, hay transaction của lần lưu) — handle tự lọc theo khách.
// Dòng của cài đặt đổi tên trình bày dưới khoá mới (`settings_rename::effective`).
async fn stored<H: Queries>(
    handle: &H,
    catalog: &autoxide_kernel::unstable::tenancy::OrgSettingCatalog,
) -> Result<Vec<StoredOrgSetting>, Error>
where
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<H::Access>,
{
    let rows = handle.find::<Setting>().all().await?;
    Ok(crate::settings_rename::effective(rows, catalog))
}

pub(crate) fn setting_unknown(key: &str) -> Error {
    Error::not_found(
        "organizations.setting_unknown",
        "There is no setting `{key}`; see `GET /api/v1/organizations/settings`.",
    )
    .with_param("key", key)
}

fn setting_invalid(key: &str, reason: &str) -> Error {
    Error::new(
        ErrorKind::Validation,
        "organizations.setting_invalid",
        "The value of `{key}` is invalid: {reason}",
    )
    .with_param("key", key)
    .with_param("reason", reason)
}
