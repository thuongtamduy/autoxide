//! Gói luật hàng cấm / có điều kiện (`data/vn/restrictions.json`): nạp quy tắc vào database điều
//! khiển và bộ thuộc tính nhãn hàng hoá mẫu cho một khách (`autoxide task
//! catalog.load_restrictions`), và job đầu mỗi ngày Việt Nam tính lại `readiness` của thứ đổi theo ngày (giấy tờ
//! hết hạn, quy tắc / thuộc tính bắt buộc tới hay hết hiệu lực).
//! Căn cứ pháp lý ghi trong từng quy tắc của gói — cần đối chiếu văn bản gốc.

use autoxide_kernel::time::Date;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::tenancy::{TenantContext, TenantId};
use autoxide_kernel::unstable::task::{Task, TaskArgs, TaskArgument, TaskRun};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::attribute::AttributeRow;
use crate::entity::category_attribute::CategoryAttributeRow;
use crate::entity::category_restriction::CategoryRestrictionRow;
use crate::entity::product_document::ProductDocumentRow;
use crate::entity::restriction_rule::RestrictionRuleRow;
use crate::service::{CatalogService, now, texts_json};

/// Gói luật Việt Nam phát hành kèm máy chủ.
const BUNDLED_VN: &str = include_str!("../data/vn/restrictions.json");

/// Loại job: tính lại `readiness` của thứ đổi theo ngày (đầu mỗi ngày Việt Nam; xem [`RefreshDocuments`]).
pub(crate) const REFRESH_DOCUMENTS: &str = "catalog.refresh_document_readiness";

impl CatalogService {
    /// Nạp gói luật (quy tắc hàng cấm / có điều kiện) vào database điều khiển. Nạp lại cùng gói
    /// không đổi gì; quy tắc có cùng (vùng, mã, ngày hiệu lực) được ghi đè. Mã có dòng mới hay dòng đổi điều ảnh hưởng
    /// `readiness` (mức, giấy tờ cần, ngày hết hiệu lực): ghi `changed_on` (job hằng ngày của mọi database bắt được) và
    /// xếp ngay job tính lại các danh mục gắn mã đó trên các database tiến trình này phục vụ.
    pub(crate) async fn load_restrictions(&self, text: &str) -> Result<usize, Error> {
        let pack = parse_pack(text)?;
        let transaction = self.control.begin_write().await?;
        let mut written = 0;
        let mut changed = BTreeSet::new();
        let today = crate::readiness::today();
        for rule in &pack.rules {
            let existing = transaction
                .find::<RestrictionRuleRow>()
                .filter(RestrictionRuleRow::JURISDICTION.eq(pack.jurisdiction.clone()))
                .filter(RestrictionRuleRow::CODE.eq(rule.code.clone()))
                .filter(RestrictionRuleRow::EFFECTIVE_FROM.eq(rule.effective_from))
                .one()
                .await?;
            let mut row = RestrictionRuleRow {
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
                changed_on: existing.as_ref().and_then(|old| old.changed_on),
            };
            // Dòng mới (kể cả gói nạp trễ, ngày hiệu lực đã qua từ lâu) hay dòng đổi mức / giấy tờ / ngày hết hiệu
            // lực: sản phẩm của danh mục gắn mã này có thể đổi `readiness` ngay, không đợi ngày chuyển tiếp.
            let affects = existing.as_ref().is_none_or(|old| {
                old.level != row.level
                    || old.required_documents != row.required_documents
                    || old.effective_to != row.effective_to
            });
            if affects {
                changed.insert(row.code.clone());
                // Dấu bền: job hằng ngày của mọi database tính lại mã này trong cửa sổ ngày, kể cả khi lượt xếp job
                // ngay sau đây lỡ.
                row.changed_on = Some(today);
            }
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
                        changed_on => CHANGED_ON,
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
        if !changed.is_empty() {
            self.queue_rule_refresh(changed.into_iter().collect()).await?;
        }
        Ok(written)
    }

    /// Xếp job tính lại `readiness` của các danh mục gắn mã `codes` trên mọi database (quy tắc là dữ liệu dùng chung
    /// mọi khách; danh mục và sản phẩm nằm ở database của khách).
    async fn queue_rule_refresh(&self, codes: Vec<String>) -> Result<(), Error> {
        let job = RefreshInput { any_hour: true, codes };
        for database in
            self.tenants.every_database(&crate::cross_tenant::RULES_PACK_REFRESH).await?
        {
            let transaction = database.all_tenants().begin_write().await?;
            self.jobs.enqueue_database(&transaction, &job, EnqueueOptions::default()).await?;
            transaction.commit().await?;
        }
        Ok(())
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
            Some(slug) => {
                self.0
                    .tenants
                    .open_tenant_by_slug(slug, &crate::cross_tenant::LOAD_RULES_TASK)
                    .await?
            }
            None => self.0.tenants.platform_tenant(&crate::cross_tenant::LOAD_RULES_TASK)?,
        };
        let attributes = self.0.load_label_attributes(&tenant, &text).await?;
        Ok(format!(
            "Loaded {rules} new restricted-goods rules and {attributes} label attributes for \
             tenant `{}`.",
            tenant.slug()
        ))
    }
}

/// Job hằng ngày: tính lại `readiness` trên database của job, cho những thứ đổi theo NGÀY mà không có event nào báo:
/// - sản phẩm có giấy tờ (giấy tờ hết hạn);
/// - sản phẩm trong nhánh danh mục gắn quy tắc hàng cấm / có điều kiện, hay thuộc tính bắt buộc, có ngày bắt đầu
///   hay ngày hết hiệu lực rơi vào [`TRANSITION_DAYS`] ngày vừa qua (gói `vn`: bóng cười cấm từ 01/01/2027, thuốc lá
///   cần giấy phép lại từ 01/03/2027 và cấm trên sàn từ 01/07/2027), hay vừa được nạp gói đổi (`changed_on`, cùng
///   cửa sổ), hay nêu trong payload (`codes`, job xếp ngay khi nạp gói). Hàng đang bán không còn đạt thì dừng bán.
pub(crate) struct RefreshDocuments(pub(crate) Arc<CatalogService>);

/// Đầu vào của job (lịch gửi `null`).
#[derive(Debug, Default, Serialize, Deserialize)]
struct RefreshInput {
    /// Làm ngay, không chờ giờ đầu ngày Việt Nam (chạy tay, nạp gói, test).
    #[serde(default)]
    any_hour: bool,
    /// Mã quy tắc vừa đổi khi nạp gói: tính lại danh mục gắn các mã này, không xét ngày chuyển tiếp.
    #[serde(default)]
    codes: Vec<String>,
}

impl Job for RefreshInput {
    const KIND: &'static str = REFRESH_DOCUMENTS;
}

/// Cửa sổ ngày quét quy tắc đổi hiệu lực: job chạy mỗi ngày, cửa sổ rộng hơn để vài lượt lỡ (máy tắt, hàng đợi dồn)
/// vẫn bắt kịp. Tính lại sản phẩm không đổi gì thì không ghi, nên quét lặp vô hại.
const TRANSITION_DAYS: i64 = 7;

/// Số sản phẩm tính lại trong một transaction ghi (transaction ngắn; SQLite khoá ghi cả database).
const REFRESH_CHUNK: usize = 200;

#[autoxide_kernel::async_trait]
impl JobHandler for RefreshDocuments {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        // Lịch chạy mỗi giờ (lịch của kernel chia khung theo UTC: lịch "mỗi ngày" chạy lúc 07:00 giờ Việt Nam, hàng bị
        // cấm từ 00:00 vẫn bán thêm 7 giờ); chỉ lượt ở giờ đầu tiên của ngày Việt Nam làm việc. Chạy tay (`any_hour`)
        // thì làm ngay.
        let input: RefreshInput = serde_json::from_value(job.payload.clone()).unwrap_or_default();
        if !input.any_hour && !crate::readiness::starts_legal_day(now()) {
            return Ok(());
        }
        // Job hệ thống quét cả database (handle mọi khách) để biết khách nào có sản phẩm có giấy tờ; `GROUP BY` thay
        // cho `DISTINCT`. Mỗi khách sau đó tính lại trên handle của chính khách đó.
        let rows: Vec<(TenantKey, Uuid)> = job
            .sweep_all_tenants(&crate::cross_tenant::REFRESH_READINESS)?
            .read_latest()
            .find::<ProductDocumentRow>()
            .select((ProductDocumentRow::TENANT_ID, ProductDocumentRow::PRODUCT_ID))
            .group_by(ProductDocumentRow::TENANT_ID)
            .group_by(ProductDocumentRow::PRODUCT_ID)
            .all()
            .await?;
        let mut by_tenant: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for (tenant, product) in rows {
            by_tenant.entry(tenant.as_uuid()).or_default().insert(product);
        }
        // Danh mục (mọi khách) có quy tắc / thuộc tính bắt buộc vừa tới hay vừa hết ngày hiệu lực.
        let today = crate::readiness::today();
        let from = today.checked_sub_days(TRANSITION_DAYS).unwrap_or(today);
        let in_window = |day: Date| day >= from && day <= today;
        // Gói quy tắc dùng chung (database điều khiển) chỉ vài chục dòng: đọc hết rồi lọc ở đây.
        let codes: Vec<String> = self
            .0
            .control
            .read()
            .find::<RestrictionRuleRow>()
            .all()
            .await?
            .into_iter()
            .filter(|rule| {
                in_window(rule.effective_from)
                    || rule.effective_to.is_some_and(in_window)
                    || rule.changed_on.is_some_and(in_window)
            })
            .map(|rule| rule.code)
            .chain(input.codes)
            .collect();
        let all = job.sweep_all_tenants(&crate::cross_tenant::REFRESH_READINESS)?;
        let mut categories: Vec<(TenantKey, Uuid)> = Vec::new();
        if !codes.is_empty() {
            categories.extend(
                all.read_latest()
                    .find::<CategoryRestrictionRow>()
                    .filter(CategoryRestrictionRow::RULE_CODE.is_in(codes))
                    .select((
                        CategoryRestrictionRow::TENANT_ID,
                        CategoryRestrictionRow::CATEGORY_ID,
                    ))
                    .all()
                    .await?,
            );
        }
        let attributes: Vec<(TenantKey, Uuid, Date, Option<Date>)> = all
            .read_latest()
            .find::<CategoryAttributeRow>()
            .filter(CategoryAttributeRow::REQUIRED.eq(true))
            .filter(
                Cond::any()
                    .with(CategoryAttributeRow::EFFECTIVE_FROM.gte(from))
                    .with(CategoryAttributeRow::EFFECTIVE_TO.gte(Some(from))),
            )
            .select((
                CategoryAttributeRow::TENANT_ID,
                CategoryAttributeRow::CATEGORY_ID,
                CategoryAttributeRow::EFFECTIVE_FROM,
                CategoryAttributeRow::EFFECTIVE_TO,
            ))
            .all()
            .await?;
        categories.extend(
            attributes
                .into_iter()
                .filter(|(_, _, starts, ends)| in_window(*starts) || ends.is_some_and(in_window))
                .map(|(tenant, category, _, _)| (tenant, category)),
        );
        let mut changed: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
        for (tenant, category) in categories {
            changed.entry(tenant.as_uuid()).or_default().insert(category);
        }
        for (tenant, categories) in changed {
            let handle = self
                .0
                .tenants
                .open_other_tenant(
                    TenantId::from_uuid(tenant),
                    &crate::cross_tenant::REFRESH_READINESS,
                )
                .await?;
            let products = by_tenant.entry(tenant).or_default();
            for category in categories {
                products.extend(self.0.products_below(&handle.db().read_latest(), category).await?);
            }
        }
        for (tenant, products) in by_tenant {
            let tenant = self
                .0
                .tenants
                .open_other_tenant(
                    TenantId::from_uuid(tenant),
                    &crate::cross_tenant::REFRESH_READINESS,
                )
                .await?;
            let products: Vec<Uuid> = products.into_iter().collect();
            for chunk in products.chunks(REFRESH_CHUNK) {
                let transaction = tenant.db().begin_write().await?;
                self.0.refresh_readiness(&transaction, &tenant, chunk).await?;
                transaction.commit().await?;
            }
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
