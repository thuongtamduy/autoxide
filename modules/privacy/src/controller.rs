//! Hồ sơ pháp nhân của khách cho mục đích bảo vệ dữ liệu cá nhân ("bên kiểm soát" trong Mẫu số 09 / 10 của Nghị định
//! 356/2025/NĐ-CP): tên tổ chức, địa chỉ trụ sở, mã số doanh nghiệp, người đại diện, liên lạc, bộ phận / nhân sự phụ
//! trách bảo vệ dữ liệu cá nhân. MỘT bản ghi cho mỗi khách; kernel chưa có chỗ lưu thông tin này (cài đặt khách chỉ là
//! cặp khoá / giá trị của từng module), nên module giữ bảng riêng.
//!
//! Hồ sơ theo luật chỉ ĐỌC từ đây lúc điền sẵn (`prefill`): nội dung chép vào hồ sơ ngay lúc đó, nên bản đã lập giữ
//! nguyên bản chụp, không đổi theo khi hồ sơ pháp nhân sửa sau này.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::entity::Controller;
use crate::events::{self, ControllerSnapshot};
use crate::permissions::{DOSSIERS_MANAGE, DOSSIERS_READ};
use crate::service::{PrivacyService, invalid, staff, text};

/// Giá trị mới của hồ sơ pháp nhân: thay TOÀN BỘ (trường bỏ trống là chưa khai).
#[derive(Debug, Clone, Default)]
pub(crate) struct ControllerInput {
    pub name: String,
    pub tax_code: String,
    pub address: String,
    pub representative: String,
    pub contact: String,
    pub protection_unit: String,
    pub protection_contact: String,
}

impl PrivacyService {
    /// Hồ sơ pháp nhân của khách; chưa khai thì `privacy.controller_not_set`. Cần `privacy.dossiers.read` ở nút gốc.
    pub(crate) async fn get_controller(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<Controller, Error> {
        staff(principal, &DOSSIERS_READ)?;
        tenant.db().read().find::<Controller>().one().await?.ok_or_else(not_set)
    }

    /// Khai hay sửa (thay toàn bộ) hồ sơ pháp nhân. `expected` là phiên bản (`ETag`) người gọi đã đọc: khác bản đang
    /// lưu thì 412; chưa có bản nào mà đòi phiên bản cũng 412. Gửi lại đúng giá trị đang lưu là không làm gì (không
    /// đổi phiên bản, không event). Cần `privacy.dossiers.manage` ở nút gốc.
    pub(crate) async fn set_controller(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: ControllerInput,
        expected: Option<Timestamp>,
    ) -> Result<Controller, Error> {
        staff(principal, &DOSSIERS_MANAGE)?;
        let mut problems = Vec::new();
        let name = text(&mut problems, "name", &input.name, 1, 200);
        let tax_code = text(&mut problems, "tax_code", &input.tax_code, 0, 50);
        let address = text(&mut problems, "address", &input.address, 0, 500);
        let representative = text(&mut problems, "representative", &input.representative, 0, 200);
        let contact = text(&mut problems, "contact", &input.contact, 0, 500);
        let protection_unit =
            text(&mut problems, "protection_unit", &input.protection_unit, 0, 500);
        let protection_contact =
            text(&mut problems, "protection_contact", &input.protection_contact, 0, 500);
        invalid(problems)?;
        let at = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        let before = transaction.find::<Controller>().for_update().all().await?.into_iter().next();
        let after = match before {
            None => {
                if expected.is_some() {
                    return Err(autoxide_kernel::version::changed());
                }
                let created = Controller {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    name,
                    tax_code,
                    address,
                    representative,
                    contact,
                    protection_unit,
                    protection_contact,
                    updated_by: Some(principal.user_id()),
                    created_at: at,
                    updated_at: at,
                };
                // Hai lần khai đầu tiên cùng lúc: bên thua đụng chỉ mục duy nhất, đọc lại rồi sửa.
                transaction.insert(created.clone()).exec().await.map_err(|error| {
                    if is_unique_violation(&error) {
                        autoxide_kernel::version::changed()
                    } else {
                        error
                    }
                })?;
                let event =
                    events::ControllerUpdated(Change::created(ControllerSnapshot::from(&created)));
                self.record_controller(&transaction, tenant, principal, created.id, &event).await?;
                created
            }
            Some(before) => {
                if expected.is_some_and(|version| version != before.updated_at) {
                    return Err(changed(&before));
                }
                let mut after = before.clone();
                after.name = name;
                after.tax_code = tax_code;
                after.address = address;
                after.representative = representative;
                after.contact = contact;
                after.protection_unit = protection_unit;
                after.protection_contact = protection_contact;
                if after == before {
                    return Ok(before);
                }
                after.updated_by = Some(principal.user_id());
                after.updated_at = at;
                transaction
                    .update::<Controller>()
                    .set(Controller::NAME, after.name.clone())
                    .set(Controller::TAX_CODE, after.tax_code.clone())
                    .set(Controller::ADDRESS, after.address.clone())
                    .set(Controller::REPRESENTATIVE, after.representative.clone())
                    .set(Controller::CONTACT, after.contact.clone())
                    .set(Controller::PROTECTION_UNIT, after.protection_unit.clone())
                    .set(Controller::PROTECTION_CONTACT, after.protection_contact.clone())
                    .set(Controller::UPDATED_BY, after.updated_by)
                    .set(Controller::UPDATED_AT, after.updated_at)
                    .filter(Controller::ID.eq(after.id))
                    .exec()
                    .await?;
                // Đổi bộ phận / nhân sự bảo vệ dữ liệu: hồ sơ đánh giá tác động đã nộp phải cập nhật trong hạn ngắn.
                if before.protection_unit != after.protection_unit
                    || before.protection_contact != after.protection_contact
                {
                    let reason = crate::dossier_updates::UpdateReason::ProtectionContact;
                    let actor = autoxide_kernel::event::Actor::from(principal);
                    self.dossiers_need_update(&transaction, tenant, actor, reason, at).await?;
                }
                let change = Change::updated(
                    ControllerSnapshot::from(&before),
                    ControllerSnapshot::from(&after),
                );
                let event = events::ControllerUpdated(change);
                self.record_controller(&transaction, tenant, principal, after.id, &event).await?;
                after
            }
        };
        transaction.commit().await?;
        Ok(after)
    }

    async fn record_controller(
        &self,
        transaction: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        event: &events::ControllerUpdated,
    ) -> Result<(), Error> {
        let subject = events::controller_subject(id);
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, event).await
    }
}

/// Hồ sơ pháp nhân để điền sẵn hồ sơ theo luật. Dữ liệu dẫn tới một lần ghi (nội dung hồ sơ): đọc bản vừa commit.
pub(crate) async fn profile(tenant: &TenantContext) -> Result<Option<Controller>, Error> {
    tenant.db().read_latest().find::<Controller>().one().await
}

/// Dòng "bên kiểm soát" của trường `parties`: tên, vai trò, mã số, địa chỉ, người đại diện, liên lạc (bỏ phần chưa khai).
pub(crate) fn party_line(controller: &Controller) -> String {
    let mut line = format!("{} — controller", controller.name);
    for (label, value) in [
        ("tax code", &controller.tax_code),
        ("address", &controller.address),
        ("representative", &controller.representative),
        ("contact", &controller.contact),
    ] {
        if !value.is_empty() {
            line.push_str(&format!("; {label}: {value}"));
        }
    }
    line
}

/// Các dòng của trường `protection_contacts`: bộ phận / nhân sự phụ trách và liên lạc; rỗng khi chưa khai cả hai.
pub(crate) fn protection_lines(controller: &Controller) -> Vec<String> {
    match (controller.protection_unit.as_str(), controller.protection_contact.as_str()) {
        ("", "") => Vec::new(),
        (unit, "") => vec![unit.to_owned()],
        ("", contact) => vec![contact.to_owned()],
        (unit, contact) => vec![format!("{unit} — {contact}")],
    }
}

fn not_set() -> Error {
    Error::not_found(
        "privacy.controller_not_set",
        "The tenant has not set its legal-entity profile yet (`PUT /privacy/controller`).",
    )
}

/// 412 kèm bản hiện tại: người gọi gộp thay đổi của mình rồi gửi lại với `ETag` mới.
fn changed(current: &Controller) -> Error {
    autoxide_kernel::version::changed_with(
        &crate::http::ControllerResponse::from(current.clone()),
        current.updated_at,
    )
}
