//! Điền sẵn hồ sơ theo luật: bản nháp đầu tiên của các trường có nguồn (`prefill` trong `rules/vn.json`), từ dữ liệu
//! core. Chỉ di chuyển từ `dossiers.rs` để file đó gọn; không đổi cách làm.

use autoxide_kernel::time::Timestamp;
use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::privacy::{Keep, Processor};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::Value;
use uuid::Uuid;

use crate::controller;
use crate::dossiers::{LINE_MAX, LIST_MAX, TEXT_MAX};
use crate::entity::{Notice, Purpose};
use crate::rules::DossierRule;
use crate::service::PrivacyService;

/// Số mục đích đọc khi điền sẵn (khách khai vài chục; hơn thì phần còn lại tự điền).
const PREFILL_PURPOSES: u64 = 500;

impl PrivacyService {
    /// Bản nháp đầu tiên của các trường có nguồn (`prefill`), từ dữ liệu core: mục đích khách đã khai (bảng của chính
    /// module), hồ sơ pháp nhân của khách (cũng bảng của module), sổ bên xử lý và hạn lưu (công cụ kernel). Không đọc
    /// bảng của module khác.
    pub(crate) async fn prefilled(
        &self,
        tenant: &TenantContext,
        rule: &DossierRule,
    ) -> Result<Vec<(String, Value)>, Error> {
        let sources: BTreeSet<&str> =
            rule.fields.iter().filter_map(|field| field.prefill.as_deref()).collect();
        if sources.is_empty() {
            return Ok(Vec::new());
        }
        let purposes = declared_purposes(tenant).await?;
        let processors = self.processors.for_tenant(tenant).await?;
        // Hồ sơ pháp nhân CHÉP vào nội dung ngay đây: sửa hồ sơ pháp nhân sau này không đổi hồ sơ đã có.
        let controller = controller::profile(tenant).await?;
        let mut filled = Vec::new();
        for field in &rule.fields {
            let Some(source) = field.prefill.as_deref() else { continue };
            let lines = match source {
                "purposes" => purposes.iter().map(|(purpose, _)| purpose_line(purpose)).collect(),
                // Căn cứ xử lý của từng mục đích (đồng ý, hay trường hợp không cần đồng ý kèm chi tiết).
                "legal_bases" => purposes.iter().map(|pair| self.basis_line(pair)).collect(),
                "data_kinds" => {
                    let mut kinds = BTreeSet::new();
                    for (_, notice) in &purposes {
                        kinds.extend(crate::service::split_kinds(&notice.data_kinds));
                    }
                    for processor in &processors {
                        kinds.extend(processor.data.iter().cloned());
                    }
                    kinds.into_iter().collect()
                }
                "sensitive_data" => purposes
                    .iter()
                    .filter(|(_, notice)| notice.sensitive)
                    .map(|(purpose, notice)| {
                        format!("{}: {}", purpose.name, notice.data_kinds.replace(',', ", "))
                    })
                    .collect(),
                "recipients" => processors.iter().map(processor_line).collect(),
                "controller_and_recipients" => controller
                    .iter()
                    .map(controller::party_line)
                    .chain(processors.iter().map(processor_line))
                    .collect(),
                "controller_and_processors_abroad" => controller
                    .iter()
                    .map(controller::party_line)
                    .chain(
                        processors
                            .iter()
                            .filter(|processor| processor.outside(self.rules.country()))
                            .map(processor_line),
                    )
                    .collect(),
                "protection_contacts" => {
                    controller.iter().flat_map(controller::protection_lines).collect()
                }
                "processors_abroad" => processors
                    .iter()
                    .filter(|processor| processor.outside(self.rules.country()))
                    .map(processor_line)
                    .collect(),
                "destination_countries" => processors
                    .iter()
                    .filter(|processor| processor.outside(self.rules.country()))
                    .map(|processor| {
                        processor
                            .country
                            .clone()
                            .unwrap_or_else(|| format!("? ({})", processor.name))
                    })
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect(),
                "retention" => self
                    .retention
                    .all()
                    .iter()
                    .map(|(module, policy)| {
                        format!(
                            "{module} / {}: {} — {}",
                            policy.name,
                            policy.description,
                            keep_text(policy.keep)
                        )
                    })
                    .collect(),
                _ => continue,
            };
            let lines: Vec<String> = lines;
            if lines.is_empty() {
                continue;
            }
            // Dòng tự điền theo cùng giới hạn như dòng người gọi gửi (mô tả mục đích có thể dài hơn một dòng).
            let lines: Vec<String> = lines
                .into_iter()
                .take(LIST_MAX)
                .map(|line| line.chars().take(LINE_MAX).collect())
                .collect();
            let value = if field.list {
                Value::from(lines)
            } else {
                Value::from(lines.join("\n").chars().take(TEXT_MAX).collect::<String>())
            };
            filled.push((field.key.clone(), value));
        }
        Ok(filled)
    }
}

/// Mục đích đang bật của khách, với thông báo đang dùng.
async fn declared_purposes(tenant: &TenantContext) -> Result<Vec<(Purpose, Notice)>, Error> {
    // Dữ liệu này dẫn tới một lần ghi (nội dung hồ sơ): đọc bản vừa commit, không bản sao có thể trễ.
    let read = tenant.db().read_latest();
    let purposes = read
        .find::<Purpose>()
        .filter(Purpose::ACTIVE.eq(true))
        .order_asc(Purpose::ID)
        .limit(PREFILL_PURPOSES)
        .all()
        .await?;
    if purposes.is_empty() {
        return Ok(Vec::new());
    }
    let notices = read
        .find::<Notice>()
        .filter(Notice::PURPOSE_ID.is_in(purposes.iter().map(|purpose| purpose.id)))
        .all()
        .await?;
    let mut by_purpose: BTreeMap<(Uuid, i32), Notice> =
        notices.into_iter().map(|notice| ((notice.purpose_id, notice.version), notice)).collect();
    Ok(purposes
        .into_iter()
        .filter_map(|purpose| {
            let notice = by_purpose.remove(&(purpose.id, purpose.version))?;
            Some((purpose, notice))
        })
        .collect())
}

fn purpose_line(purpose: &Purpose) -> String {
    if purpose.description.trim().is_empty() {
        format!("{} ({})", purpose.name, purpose.key)
    } else {
        format!("{} ({}): {}", purpose.name, purpose.key, purpose.description)
    }
}

impl PrivacyService {
    /// "Tên (khoá): căn cứ (điều luật)" — đồng ý thì kèm phiên bản thông báo đang dùng; căn cứ khác thì kèm chi tiết.
    fn basis_line(&self, (purpose, notice): &(Purpose, Notice)) -> String {
        let rule = self.rules.legal_basis(Timestamp::now(), &notice.legal_basis, |_| true);
        let label = rule.map_or_else(
            || notice.legal_basis.clone(),
            |basis| format!("{} ({})", basis.label, basis.basis),
        );
        match &notice.basis_detail {
            Some(detail) => format!("{} ({}): {label} — {detail}", purpose.name, purpose.key),
            None => format!(
                "{} ({}): {label}; thông báo phiên bản {}",
                purpose.name, purpose.key, notice.version
            ),
        }
    }
}

fn processor_line(processor: &Processor) -> String {
    let mut line = format!("{} — {}", processor.name, processor.service.as_str());
    if let Some(purpose) = &processor.purpose {
        line.push_str(&format!("; {purpose}"));
    }
    if !processor.data.is_empty() {
        line.push_str(&format!("; data: {}", processor.data.join(", ")));
    }
    if !processor.subjects.is_empty() {
        line.push_str(&format!("; subjects: {}", processor.subjects.join(", ")));
    }
    line.push_str(&format!("; country: {}", processor.country.as_deref().unwrap_or("not known")));
    line
}

fn keep_text(keep: Keep) -> String {
    match keep {
        Keep::Days(days) => format!("{days} days"),
        Keep::UntilDeleted => "until deleted".to_owned(),
        Keep::Forever => "kept permanently".to_owned(),
        // `Keep` có thể thêm loại ở bản sau (`#[non_exhaustive]`): ghi chung, người lập hồ sơ xem sổ thời hạn lưu.
        _ => "see the retention register".to_owned(),
    }
}
