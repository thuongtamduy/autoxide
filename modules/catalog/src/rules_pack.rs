//! Gói luật hàng cấm / có điều kiện (`data/vn/restrictions.json`): nạp quy tắc vào database điều
//! khiển và bộ thuộc tính nhãn hàng hoá mẫu cho một khách (`autoxide task
//! catalog.load_restrictions`), và job hằng ngày tính lại `readiness` của sản phẩm có giấy tờ.
//! Căn cứ pháp lý ghi trong từng quy tắc của gói — cần đối chiếu văn bản gốc.

use autoxide_kernel::time::Date;
use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskArgument, TaskRun};
use serde::Deserialize;
use uuid::Uuid;

use crate::entity::attribute::AttributeRow;
use crate::entity::product_document::ProductDocumentRow;
use crate::entity::restriction_rule::RestrictionRuleRow;
use crate::service::{CatalogService, now, texts_json};

/// Gói luật Việt Nam phát hành kèm máy chủ.
const BUNDLED_VN: &str = include_str!("../data/vn/restrictions.json");

/// Loại job: tính lại `readiness` của sản phẩm có giấy tờ (hằng ngày).
pub(crate) const REFRESH_DOCUMENTS: &str = "catalog.refresh_document_readiness";

impl CatalogService {
    /// Nạp gói luật (quy tắc hàng cấm / có điều kiện) vào database điều khiển. Nạp lại cùng gói
    /// không đổi gì; quy tắc có cùng (vùng, mã, ngày hiệu lực) được ghi đè.
    pub(crate) async fn load_restrictions(&self, text: &str) -> Result<usize, Error> {
        let pack = parse_pack(text)?;
        let transaction = self.control.begin_write().await?;
        let mut written = 0;
        for rule in &pack.rules {
            let existing = transaction
                .find::<RestrictionRuleRow>()
                .filter(RestrictionRuleRow::JURISDICTION.eq(pack.jurisdiction.clone()))
                .filter(RestrictionRuleRow::CODE.eq(rule.code.clone()))
                .filter(RestrictionRuleRow::EFFECTIVE_FROM.eq(rule.effective_from))
                .one()
                .await?;
            let row = RestrictionRuleRow {
                id: existing.as_ref().map_or_else(Uuid::now_v7, |row| row.id),
                jurisdiction: pack.jurisdiction.clone(),
                code: rule.code.clone(),
                level: rule.level.clone(),
                names: texts_json(&rule.names),
                required_documents: serde_json::to_string(&rule.required_documents)
                    .unwrap_or_default(),
                legal_basis: rule.legal_basis.clone(),
                source_url: rule.source_url.clone(),
                effective_from: rule.effective_from,
                effective_to: rule.effective_to,
                pack_version: pack.pack_version.clone(),
            };
            match existing {
                Some(_) => {
                    crate::entity::set_fields!(transaction.update::<RestrictionRuleRow>(), row, RestrictionRuleRow {
                        level => LEVEL,
                        names => NAMES,
                        required_documents => REQUIRED_DOCUMENTS,
                        legal_basis => LEGAL_BASIS,
                        source_url => SOURCE_URL,
                        effective_to => EFFECTIVE_TO,
                        pack_version => PACK_VERSION,
                    })
                    .filter(RestrictionRuleRow::ID.eq(row.id))
                    .exec()
                    .await?;
                }
                None => {
                    transaction.insert(row).exec().await?;
                    written += 1;
                }
            }
        }
        transaction.commit().await?;
        Ok(written)
    }

    /// Tạo bộ thuộc tính nhãn hàng hoá mẫu của gói cho khách `tenant` (bỏ qua mã đã có).
    pub(crate) async fn load_label_attributes(
        &self,
        tenant: &TenantContext,
        text: &str,
    ) -> Result<usize, Error> {
        let pack = parse_pack(text)?;
        let write = tenant.db().begin_write().await?;
        let mut created = 0;
        for label in &pack.label_attributes {
            let exists = write
                .find::<AttributeRow>()
                .filter(AttributeRow::CODE.eq(label.code.clone()))
                .exists()
                .await?;
            if exists {
                continue;
            }
            write
                .insert(AttributeRow {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    code: label.code.clone(),
                    data_type: label.data_type.clone(),
                    scale: 0,
                    unit: None,
                    names: texts_json(&label.names),
                    filterable: false,
                    legal_basis: Some(label.legal_basis.clone()),
                    updated_at: now(),
                })
                .exec()
                .await?;
            created += 1;
        }
        write.commit().await?;
        Ok(created)
    }
}

/// Đọc gói và kiểm độ dài mọi chuỗi đi vào cột giới hạn. Postgres từ chối chuỗi dài hơn `varchar(n)` bằng lỗi
/// database (người chạy lệnh chỉ thấy `internal_error`); SQLite không kiểm gì — nên kiểm ở đây, trước khi ghi, để cả
/// hai database cho cùng một lỗi rõ ràng.
fn parse_pack(text: &str) -> Result<Pack, Error> {
    let pack: Pack = serde_json::from_str(text).map_err(|error| {
        Error::bad_request(
            "catalog.restriction_pack_invalid",
            "The rules pack is not valid: {reason}.",
        )
        .with_param("reason", error.to_string())
    })?;
    let mut problems = Vec::new();
    // `varchar(n)` của Postgres đếm ký tự, không đếm byte — tiếng Việt có dấu là nhiều byte / ký tự.
    let mut check = |place: &str, field: &str, value: &str, limit: usize| {
        let length = value.chars().count();
        if length > limit {
            problems.push(format!("{place}: `{field}` has {length} characters, at most {limit}"));
        }
    };
    check("pack", "jurisdiction", &pack.jurisdiction, 8);
    check("pack", "pack_version", &pack.pack_version, 32);
    for rule in &pack.rules {
        let place = format!("rule `{}`", rule.code);
        check(&place, "code", &rule.code, 64);
        check(&place, "level", &rule.level, 16);
        check(&place, "legal_basis", &rule.legal_basis, 300);
        check(&place, "source_url", &rule.source_url, 300);
    }
    for label in &pack.label_attributes {
        let place = format!("label attribute `{}`", label.code);
        check(&place, "code", &label.code, 64);
        check(&place, "data_type", &label.data_type, 16);
        check(&place, "legal_basis", &label.legal_basis, 300);
    }
    if problems.is_empty() {
        return Ok(pack);
    }
    Err(Error::bad_request(
        "catalog.restriction_pack_too_long",
        "The rules pack has text longer than the database column allows: {problems}. Shorten it and load again.",
    )
    .with_param("problems", problems.join("; ")))
}

#[derive(Debug, Deserialize)]
struct Pack {
    jurisdiction: String,
    pack_version: String,
    rules: Vec<PackRule>,
    #[serde(default)]
    label_attributes: Vec<PackAttribute>,
}

#[derive(Debug, Deserialize)]
struct PackRule {
    code: String,
    level: String,
    names: BTreeMap<String, String>,
    required_documents: Vec<String>,
    legal_basis: String,
    source_url: String,
    effective_from: Date,
    effective_to: Option<Date>,
}

#[derive(Debug, Deserialize)]
struct PackAttribute {
    code: String,
    data_type: String,
    names: BTreeMap<String, String>,
    legal_basis: String,
}

/// Lệnh `autoxide task catalog.load_restrictions [pack=vn] [tenant=<slug>]`.
pub(crate) fn task(service: Arc<CatalogService>) -> Task {
    Task::new(
        "load_restrictions",
        "Load the rules of prohibited and conditional goods (with their legal basis and dates) \
         into the shared rules data, and create the sample product-label attributes for a tenant. \
         Loading the same pack again changes nothing.",
        Arc::new(LoadTask(service)),
    )
    .argument(TaskArgument::optional(
        "pack",
        "Rules pack: `vn` (default, shipped with the server).",
    ))
    .argument(TaskArgument::optional(
        "path",
        "JSON file of a rules pack, instead of a shipped one.",
    ))
    .argument(TaskArgument::optional(
        "tenant",
        "Slug of the tenant that gets the sample label attributes; default: the default tenant.",
    ))
}

struct LoadTask(Arc<CatalogService>);

#[autoxide_kernel::async_trait]
impl TaskRun for LoadTask {
    async fn run(&self, args: &TaskArgs) -> Result<String, Error> {
        let text = match (args.get("path"), args.get("pack").unwrap_or("vn")) {
            (Some(path), _) => std::fs::read_to_string(path).map_err(|error| {
                Error::bad_request(
                    "catalog.restriction_pack_unreadable",
                    "Cannot read `{file}`: {reason}.",
                )
                .with_param("file", path)
                .with_param("reason", error.to_string())
            })?,
            (None, "vn") => BUNDLED_VN.to_owned(),
            (None, other) => {
                return Err(Error::bad_request(
                    "catalog.restriction_pack_unknown",
                    "There is no shipped rules pack `{pack}`; the shipped pack is `vn`.",
                )
                .with_param("pack", other));
            }
        };
        let rules = self.0.load_restrictions(&text).await?;
        let tenant = match args.get("tenant") {
            Some(slug) => self.0.databases.tenant_by_slug(slug).await?,
            None => self.0.databases.default_tenant(),
        };
        let attributes = self.0.load_label_attributes(&tenant, &text).await?;
        Ok(format!(
            "Loaded {rules} new restricted-goods rules and {attributes} label attributes for \
             tenant `{}`.",
            tenant.slug()
        ))
    }
}

/// Job hằng ngày: tính lại `readiness` của mọi sản phẩm có giấy tờ trên database của job (giấy
/// tờ hết hạn theo ngày, không có event nào báo).
pub(crate) struct RefreshDocuments(pub(crate) Arc<CatalogService>);

#[autoxide_kernel::async_trait]
impl JobHandler for RefreshDocuments {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        // Job hệ thống quét cả database (handle mọi khách) để biết khách nào có sản phẩm có giấy tờ; `GROUP BY` thay
        // cho `DISTINCT`. Mỗi khách sau đó tính lại trên handle của chính khách đó.
        let rows: Vec<(TenantKey, Uuid)> = job
            .all_tenants("products with documents, every tenant (documents expire by date)")
            .read()
            .find::<ProductDocumentRow>()
            .select((ProductDocumentRow::TENANT_ID, ProductDocumentRow::PRODUCT_ID))
            .group_by(ProductDocumentRow::TENANT_ID)
            .group_by(ProductDocumentRow::PRODUCT_ID)
            .all()
            .await?;
        let mut by_tenant: BTreeMap<Uuid, Vec<Uuid>> = BTreeMap::new();
        for (tenant, product) in rows {
            by_tenant.entry(tenant.as_uuid()).or_default().push(product);
        }
        for (tenant, products) in by_tenant {
            let tenant = self.0.databases.tenant(TenantId::from_uuid(tenant)).await?;
            let transaction = tenant.db().begin_write().await?;
            self.0.refresh_readiness(&transaction, &tenant, &products).await?;
            transaction.commit().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{BUNDLED_VN, parse_pack};

    #[test]
    fn goi_phat_hanh_kem_vua_cot() {
        parse_pack(BUNDLED_VN).unwrap();
    }

    #[test]
    fn chuoi_qua_dai_bao_loi_ro_truoc_khi_ghi() {
        let mut pack: serde_json::Value = serde_json::from_str(BUNDLED_VN).unwrap();
        // 300 ký tự có dấu: vừa cột (đếm ký tự, không đếm byte).
        pack["rules"][0]["legal_basis"] = "ệ".repeat(300).into();
        parse_pack(&pack.to_string()).unwrap();
        pack["rules"][0]["legal_basis"] = "ệ".repeat(301).into();
        pack["rules"][1]["source_url"] = "x".repeat(400).into();
        pack["label_attributes"][0]["code"] = "c".repeat(65).into();
        let error = parse_pack(&pack.to_string()).unwrap_err();
        assert_eq!(error.code(), "catalog.restriction_pack_too_long");
        let message = error.message();
        assert!(message.contains("`legal_basis` has 301 characters, at most 300"), "{message}");
        assert!(message.contains("`source_url` has 400 characters, at most 300"), "{message}");
        assert!(message.contains("`code` has 65 characters, at most 64"), "{message}");
    }
}
