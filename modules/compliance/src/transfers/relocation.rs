//! Sổ bên xử lý khi tách / gộp khách (bước 38): ba bảng `compliance_processors`, `compliance_processor_sources`,
//! `compliance_processor_declarations` đi cùng nhau.
//!
//! - **Tách**: không chuyển gì. Khách mới tự dựng sổ ở lần chụp kế; mọi bên ở đó là `baseline` (lần chuyển đầu không
//!   biết — nhánh đã gửi dữ liệu từ khi còn ở khách nguồn), tức tính chặt.
//! - **Gộp**: bản chụp của khách bị gộp gộp vào khách nhận theo khoá — trùng khoá thì lấy lần thấy đầu sớm hơn,
//!   `baseline` của bên nào cũng tính, lần đầu ra nước ngoài sớm hơn (không bao giờ làm hạn muộn đi, không xoá cảnh
//!   báo); module đã khai thì hợp lại; khai báo không mất: khách nhận chưa khai khoá đó thì nhận khai báo của khách bị
//!   gộp, đã khai thì giữ khai báo của khách nhận, điền chỗ trống từ khai báo kia (khi cùng bên nhận) và ghi phần khác
//!   nhau vào `note` để khách xem lại. Bảng có khoá duy nhất (`tenant_id`, `key`), nên chính sách chuyển dòng chung của
//!   kernel không gộp được.

use std::collections::BTreeMap;

use autoxide_kernel::db::{AllTenantsTx, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::{
    RelocateTable, RelocationContext, RelocationKind, TableReport,
};

use crate::entity::{declaration, processor, source};

pub(crate) const PROCESSORS_TABLE: &str = "compliance_processors";

/// Chính sách `Custom` của `compliance_processors` (hai bảng kia `handled_by` nó).
pub(crate) struct ProcessorsRelocation;

/// Dòng của khách bị gộp ở database nguồn.
struct Source {
    processors: Vec<processor::Model>,
    sources: Vec<source::Model>,
    declarations: Vec<declaration::Model>,
}

impl ProcessorsRelocation {
    async fn rows(context: &RelocationContext) -> Result<Source, Error> {
        let snapshot = context.source_snapshot().await?;
        let tenant = TenantKey::new(context.source_tenant());
        // tenant-scope: đọc dòng của khách bị gộp ở database nguồn khi dời khách (lọc theo khách ở câu).
        let processors = snapshot
            .find::<processor::Model>()
            .filter(processor::Model::TENANT_ID.eq(tenant))
            .all()
            .await?;
        // tenant-scope: như trên.
        let sources = snapshot
            .find::<source::Model>()
            .filter(source::Model::TENANT_ID.eq(tenant))
            .all()
            .await?;
        // tenant-scope: như trên.
        let declarations = snapshot
            .find::<declaration::Model>()
            .filter(declaration::Model::TENANT_ID.eq(tenant))
            .all()
            .await?;
        snapshot.finish().await?;
        Ok(Source { processors, sources, declarations })
    }
}

fn earliest(a: Option<Timestamp>, b: Option<Timestamp>) -> Option<Timestamp> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Khai báo của khách nhận `kept` sau khi gộp khai báo `other` của khách bị gộp: chỗ trống của `kept` lấy từ `other`
/// khi cả hai nói về cùng bên nhận; phần khác nhau ghi vào `note`.
fn merged(mut kept: declaration::Model, other: &declaration::Model) -> declaration::Model {
    let same_party =
        kept.processor_name == other.processor_name && kept.module_country == other.module_country;
    let mut differences = Vec::new();
    let mut fill = |mine: &mut Option<String>, theirs: &Option<String>, what: &str| match (
        mine.as_ref(),
        theirs,
    ) {
        (None, Some(_)) if same_party => *mine = theirs.clone(),
        (Some(a), Some(b)) if a != b => differences.push(format!("{what} {b}")),
        (None, Some(b)) => differences.push(format!("{what} {b}")),
        _ => {}
    };
    fill(&mut kept.country, &other.country, "country");
    fill(&mut kept.exemption, &other.exemption, "exemption");
    match (kept.first_transfer_at, other.first_transfer_at) {
        // Lần chuyển đầu: lấy mốc sớm hơn (không bao giờ làm hạn muộn đi).
        (Some(a), Some(b)) => kept.first_transfer_at = Some(a.min(b)),
        (None, Some(b)) if same_party => kept.first_transfer_at = Some(b),
        (None, Some(b)) => differences.push(format!("first transfer {}", b.to_rfc3339())),
        _ => {}
    }
    if let Some(note) = other.note.as_ref().filter(|note| kept.note.as_ref() != Some(*note)) {
        differences.push(format!("note: {note}"));
    }
    // Kernel chạy lại bước chép (bị ngắt sau khi commit): ghi chú đã có dòng của khách này thì thôi, không nhân đôi.
    let prefix =
        format!("Merged tenant {} declared ({})", other.tenant_id.as_uuid(), other.processor_name);
    let already =
        kept.note.as_deref().is_some_and(|note| note.lines().any(|line| line.starts_with(&prefix)));
    if !differences.is_empty() && !already {
        let line = format!("{prefix}: {}", differences.join("; "));
        kept.note = Some(match kept.note.take() {
            Some(note) => format!("{note}\n{line}"),
            None => line,
        });
    }
    kept
}

#[autoxide_kernel::async_trait]
impl RelocateTable for ProcessorsRelocation {
    async fn plan(&self, context: &RelocationContext) -> Result<TableReport, Error> {
        if context.kind() == RelocationKind::Split {
            return Ok(TableReport::rows(0));
        }
        let rows = Self::rows(context).await?;
        let mut report = TableReport::rows(
            (rows.processors.len() + rows.sources.len() + rows.declarations.len()) as u64,
        );
        if !rows.declarations.is_empty() {
            report.warnings.push(format!(
                "{} processor declaration(s) of the merged tenant join the receiving tenant's: where both declared the \
                 same processor, the receiving tenant's declaration is kept and the other one is written into its \
                 note — review them after the merge",
                rows.declarations.len()
            ));
        }
        Ok(report)
    }

    async fn copy_into(
        &self,
        context: &RelocationContext,
        target: &AllTenantsTx,
    ) -> Result<u64, Error> {
        if context.kind() == RelocationKind::Split {
            return Ok(0);
        }
        let rows = Self::rows(context).await?;
        let tenant = TenantKey::new(context.target_tenant());
        let mut written = 0;
        // tenant-scope: bản chụp của khách nhận ở database đích khi gộp (lọc theo khách ở câu).
        let existing: BTreeMap<String, processor::Model> = target
            .find::<processor::Model>()
            .filter(processor::Model::TENANT_ID.eq(tenant))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        for row in rows.processors {
            match existing.get(&row.key) {
                Some(kept) => {
                    // tenant-scope: dòng của khách nhận, theo `id`.
                    target
                        .update::<processor::Model>()
                        .set(
                            processor::Model::FIRST_SEEN_AT,
                            kept.first_seen_at.min(row.first_seen_at),
                        )
                        .set(processor::Model::CHANGED_AT, kept.changed_at.max(row.changed_at))
                        .set(
                            processor::Model::LAST_SEEN_AT,
                            kept.last_seen_at.max(row.last_seen_at),
                        )
                        .set(processor::Model::BASELINE, kept.baseline || row.baseline)
                        .set(
                            processor::Model::ABROAD_SINCE,
                            earliest(kept.abroad_since, row.abroad_since),
                        )
                        .filter(processor::Model::ID.eq(kept.id))
                        .exec()
                        .await?;
                }
                None => {
                    target
                        .insert(processor::Model { tenant_id: tenant, ..row })
                        .on_conflict_do_nothing([processor::Model::ID.key()])
                        .exec()
                        .await?;
                }
            }
            written += 1;
        }
        for row in rows.sources {
            target
                .insert(source::Model { tenant_id: tenant, ..row })
                .on_conflict_do_nothing([
                    source::Model::TENANT_ID.key(),
                    source::Model::MODULE.key(),
                ])
                .exec()
                .await?;
            written += 1;
        }
        // tenant-scope: khai báo của khách nhận ở database đích khi gộp.
        let declared: BTreeMap<String, declaration::Model> = target
            .find::<declaration::Model>()
            .filter(declaration::Model::TENANT_ID.eq(tenant))
            .all()
            .await?
            .into_iter()
            .map(|row| (row.key.clone(), row))
            .collect();
        for row in rows.declarations {
            let combined = match declared.get(&row.key) {
                Some(kept) => merged(kept.clone(), &row),
                None => declaration::Model { tenant_id: tenant, ..row.clone() },
            };
            // tenant-scope: khai báo của khách nhận, theo khoá.
            target
                .delete::<declaration::Model>()
                .filter(declaration::Model::TENANT_ID.eq(tenant))
                .filter(declaration::Model::KEY.eq(row.key.clone()))
                .exec()
                .await?;
            target.insert(combined).exec().await?;
            written += 1;
        }
        Ok(written)
    }

    async fn clean_from(
        &self,
        context: &RelocationContext,
        source: &AllTenantsTx,
    ) -> Result<u64, Error> {
        if context.kind() == RelocationKind::Split {
            return Ok(0);
        }
        let tenant = TenantKey::new(context.source_tenant());
        // tenant-scope: xoá phần đã gộp của khách bị gộp ở database nguồn.
        let mut removed = source
            .delete::<processor::Model>()
            .filter(processor::Model::TENANT_ID.eq(tenant))
            .exec()
            .await?;
        // tenant-scope: như trên.
        removed += source
            .delete::<source::Model>()
            .filter(source::Model::TENANT_ID.eq(tenant))
            .exec()
            .await?;
        // tenant-scope: như trên.
        removed += source
            .delete::<declaration::Model>()
            .filter(declaration::Model::TENANT_ID.eq(tenant))
            .exec()
            .await?;
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn declared(tenant: u128, country: Option<&str>, note: Option<&str>) -> declaration::Model {
        declaration::Model {
            tenant_id: TenantKey::new(autoxide_kernel::tenancy::TenantId::from_uuid(
                Uuid::from_u128(tenant),
            )),
            key: "ai.text".to_owned(),
            processor_name: "api.example.com".to_owned(),
            module_country: Some("US".to_owned()),
            country: country.map(str::to_owned),
            exemption: None,
            first_transfer_at: None,
            note: note.map(str::to_owned),
            updated_by: None,
            updated_at: Timestamp::now(),
        }
    }

    #[test]
    fn khai_bao_gop_khong_mat() {
        // Khách nhận chưa khai nước: lấy của khách bị gộp (cùng bên nhận).
        let kept = merged(declared(1, None, None), &declared(2, Some("VN"), Some("contract")));
        assert_eq!(kept.country.as_deref(), Some("VN"));
        assert!(kept.note.as_deref().unwrap().contains("note: contract"));
        // Hai bên khai khác nhau: giữ của khách nhận, ghi khai báo kia vào ghi chú.
        let kept = merged(declared(1, Some("SG"), Some("ours")), &declared(2, Some("VN"), None));
        assert_eq!(kept.country.as_deref(), Some("SG"));
        let note = kept.note.unwrap();
        assert!(note.starts_with("ours\n") && note.contains("country VN"), "{note}");
        // Bước chép chạy lại: không nhân đôi dòng của khách bị gộp.
        let again = merged(
            declaration::Model { note: Some(note.clone()), ..declared(1, Some("SG"), None) },
            &declared(2, Some("VN"), None),
        );
        assert_eq!(again.note.as_deref(), Some(note.as_str()));
    }
}
