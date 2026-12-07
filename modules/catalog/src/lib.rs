//! Module `catalog` (bước 41): sản phẩm, biến thể, danh mục dạng cây, bảng giá, sàn giá — module
//! thương mại đầu tiên. `inventory`, `promotions`, `shipping`, `orders`, `channels`,
//! `marketplace` đọc sản phẩm và giá qua `autoxide_catalog::api`, không đọc bảng `catalog_…`.
//! Đặc tả: `docs/steps/41-catalog.md`.

pub mod api;
mod attributes;
mod blocks;
mod bulk;
mod card;
mod categories;
mod category_pages;
mod collections;
mod config;
mod copywriting;
mod derived;
mod digital;
mod digital_access;
mod entity;
mod errors;
mod events;
mod facets;
mod floors;
mod from_images;
mod http;
mod listeners;
mod media_alts;
mod migration;
mod permissions;
mod preorder_stop;
mod pricing;
mod product_parts;
mod products;
mod public;
mod public_filter;
mod readiness;
mod recommend;
mod restrictions;
mod rounding;
mod rules_pack;
mod seller_pause;
mod service;
mod similar;
mod snapshots;
mod storefront;
mod suggest;
mod synonyms;
mod tools;
mod tools_assist;
mod transfers;
mod variant_attributes;
mod variants;

mod relocation;
mod resources;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use autoxide_kernel::config::{ConfigReader, Invalid};
use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::{JobRegistration, Schedule};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::unstable::http::BodyLimit;

use crate::config::CatalogConfig;
use crate::service::CatalogService;

/// Module `catalog`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    CatalogModule::default()
}

#[derive(Default)]
struct CatalogModule {
    config: Option<CatalogConfig>,
    /// Có sau `start`.
    service: Option<Arc<CatalogService>>,
}

impl Module for CatalogModule {
    fn manifest(&self) -> Manifest {
        let day = std::time::Duration::from_secs(24 * 3600);
        // Thứ đổi theo ngày (giấy tờ hết hạn, quy tắc tới / hết hiệu lực): lịch mỗi giờ, job chỉ làm ở giờ đầu tiên của
        // ngày Việt Nam (lịch của kernel chia khung theo UTC).
        let hour = std::time::Duration::from_secs(3600);
        // Giá hẹn giờ bắt đầu / hết hạn: dựng lại storefront mỗi phút.
        let minute = std::time::Duration::from_secs(60);
        Manifest::new(
            "catalog",
            "Products, variants, category tree, price lists with history and price floors: the \
             product catalog every commerce module reads.",
        )
        // Thử nghiệm từ bước 71 G1: chưa có người dùng thật. Chỉ chạy khi
        // `AUTOXIDE_MODULES` nêu tên.
        .stability(autoxide_kernel::module::Stability::Experimental)
        .migrations(migration::all)
        // Bảng qua lớp `db` của kernel (bước 71 G2).
        .records([
            RecordInfo::of::<entity::product::ProductRow>(),
            RecordInfo::of::<entity::translation::TranslationRow>(),
            RecordInfo::of::<entity::option::OptionRow>(),
            RecordInfo::of::<entity::option_value::OptionValueRow>(),
            RecordInfo::of::<entity::variant::VariantRow>(),
            RecordInfo::of::<entity::product_media::ProductMediaRow>(),
            RecordInfo::of::<entity::category::CategoryRow>(),
            RecordInfo::of::<entity::category_path::CategoryPathRow>(),
            RecordInfo::of::<entity::category_translation::CategoryTranslationRow>(),
            RecordInfo::of::<entity::product_category::ProductCategoryRow>(),
            RecordInfo::of::<entity::bundle_component::BundleComponentRow>(),
            RecordInfo::of::<entity::price_list::PriceListRow>(),
            RecordInfo::of::<entity::price::PriceRow>(),
            RecordInfo::of::<entity::price_guard::PriceGuardRow>(),
            RecordInfo::of::<entity::variant_cost::VariantCostRow>(),
            RecordInfo::of::<entity::attribute::AttributeRow>(),
            RecordInfo::of::<entity::attribute_option::AttributeOptionRow>(),
            RecordInfo::of::<entity::category_attribute::CategoryAttributeRow>(),
            RecordInfo::of::<entity::product_attribute::ProductAttributeRow>(),
            RecordInfo::of::<entity::restriction_rule::RestrictionRuleRow>(),
            RecordInfo::of::<entity::category_restriction::CategoryRestrictionRow>(),
            RecordInfo::of::<entity::product_document::ProductDocumentRow>(),
            RecordInfo::of::<entity::rounding_rule::RoundingRuleRow>(),
            RecordInfo::of::<entity::price_change::PriceChangeRow>(),
            RecordInfo::of::<entity::storefront_entry::StorefrontEntryRow>(),
            RecordInfo::of::<entity::store_override::StoreOverrideRow>(),
            RecordInfo::of::<entity::synonym::SynonymRow>(),
            RecordInfo::of::<entity::collection::CollectionRow>(),
            RecordInfo::of::<entity::collection_text::CollectionTextRow>(),
            RecordInfo::of::<entity::collection_item::CollectionItemRow>(),
            RecordInfo::of::<entity::digital::digital_asset::DigitalAssetRow>(),
            RecordInfo::of::<entity::digital::download_grant::DownloadGrantRow>(),
            RecordInfo::of::<entity::image_draft_entity::image_draft::ImageDraftRow>(),
            RecordInfo::of::<entity::recommend::sold_product::SoldProductRow>(),
            RecordInfo::of::<entity::recommend::product_stat::ProductStatRow>(),
            RecordInfo::of::<entity::recommend::co_purchase::CoPurchaseRow>(),
            RecordInfo::of::<entity::recommend::embedding::EmbeddingRow>(),
            RecordInfo::of::<entity::recommend::similar_product::SimilarProductRow>(),
            RecordInfo::of::<entity::transfer_entity::transfer::TransferRow>(),
            RecordInfo::of::<entity::transfer_entity::suggestion::SuggestionRow>(),
            RecordInfo::of::<entity::transfer_entity::media_alt::MediaAltRow>(),
            RecordInfo::of::<entity::transfer_entity::variant_attribute::VariantAttributeRow>(),
        ])
        .permissions(permissions::all())
        .events(events::all())
        .resource_events(resources::resource_events())
        .translation("vi", include_str!("../locales/vi.json"))
        .features(service::features())
        .limits([service::PRODUCTS_LIMIT])
        .tenant_settings([config::TENANT_LOCALES])
        // Quy tắc hàng cấm / có điều kiện: dữ liệu luật dùng chung mọi khách.
        .control_plane_tables(["catalog_restriction_rules"])
        .org_settings([bulk::SECOND_PERSON])
        .schedules([
            Schedule::new(rules_pack::REFRESH_DOCUMENTS, rules_pack::REFRESH_DOCUMENTS, hour),
            Schedule::new(storefront::SCHEDULED_PRICES, storefront::SCHEDULED_PRICES, minute),
            // Số bán và mua cùng tính trong 90 ngày: bỏ dòng cũ mỗi ngày.
            Schedule::new(recommend::REFRESH_SALES, recommend::REFRESH_SALES, day),
            // File nhập / xuất giữ 7 ngày.
            Schedule::new(transfers::CLEANUP, transfers::CLEANUP, day),
            // Sàn: người bán không còn định danh (khách vừa thành sàn, quy tắc bắt đầu áp dụng) → dừng hàng (LG-3b).
            Schedule::new(seller_pause::SELLER_KYC_SWEEP, seller_pause::SELLER_KYC_SWEEP, day),
        ])
        // File nhập CSV lớn hơn giới hạn chung của request JSON.
        .body_limits([BodyLimit::post("/imports", transfers::MAX_IMPORT_BYTES)])
        // Tách / gộp khách (bước 38): chính sách ở `relocation.rs`.
        .relocation(relocation::relocation())
        .unstable(|unstable| unstable.blocks(blocks::all()))
    }

    fn configure(&mut self, reader: &mut ConfigReader<'_>) -> Result<(), Invalid> {
        self.config = Some(CatalogConfig::read(reader)?);
        Ok(())
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        use autoxide_kernel::unstable::suggest::SuggestSource;

        let config = self.config.clone().unwrap_or_default();
        // `media` và `tax` đăng ký trước `catalog`; chưa cài thì không gắn được ảnh / không áp
        // luật giá theo hồ sơ thuế.
        // `organizations` (cài đặt kế thừa theo nút) cũng vậy: chưa cài thì dùng mặc định.
        let service = Arc::new(CatalogService {
            outbox: context.kernel()?,
            entitlements: context.kernel()?,
            media: context.require::<dyn autoxide_media::api::Media>().ok(),
            tax: context.require::<dyn autoxide_tax::api::TaxEngine>().ok(),
            config,
            databases: context.kernel()?,
            control: context.kernel()?,
            jobs: context.kernel()?,
            organizations: context.require::<dyn autoxide_organizations::api::OrgDirectory>().ok(),
            sale_prices: context.later(),
            listing_gate: std::sync::OnceLock::new(),
            kyc: context.require::<dyn autoxide_compliance::api::KycGate>().ok(),
            suggestions: context.kernel()?,
            embedder: context.require::<dyn autoxide_kernel::unstable::ai::Embedder>().ok(),
            storage: context.require::<dyn autoxide_kernel::unstable::storage::Storage>().ok(),
            text_model: context.require::<dyn autoxide_kernel::unstable::ai::TextModel>().ok(),
            files: context.require::<dyn autoxide_files::api::Files>().ok(),
            secrets: context.require::<autoxide_kernel::secret::SecretKey>()?,
            settings: context.require::<dyn autoxide_kernel::tenancy::TenantSettings>().ok(),
        });
        // Khối bán hàng cho trang dựng từ khối (bước 67): một bộ trả dữ liệu cho cả ba khối.
        let block_data = Arc::new(blocks::CatalogBlocks(service.clone()));
        for block in blocks::all() {
            context.block_data(block.name, block_data.clone())?;
        }
        // Bộ sưu tập trong sổ đối tượng: banner, menu trỏ tới (bước 55).
        context.resource_type(
            collections::resource::COLLECTION,
            Arc::new(collections::resource::CollectionResolver),
        )?;
        // Sản phẩm và danh mục trong sổ đối tượng: hỏi đáp (`comments`), menu (`menus`), nhãn
        // `seller` cho người quản lý sản phẩm.
        context.resource_type(
            resources::PRODUCT,
            Arc::new(resources::ProductResolver(service.clone())),
        )?;
        context.resource_type(
            resources::CATEGORY,
            Arc::new(resources::CategoryResolver(service.clone())),
        )?;
        context.badge_source(
            resources::PRODUCT,
            &[resources::SELLER],
            Arc::new(resources::SellerBadge),
        )?;
        context.contribute::<dyn SuggestSource>(Arc::new(suggest::ProductSuggestions(
            service.clone(),
        )))?;
        context.contribute::<dyn SuggestSource>(Arc::new(suggest::CategorySuggestions(
            service.clone(),
        )))?;
        context.usage_counter(&service::PRODUCTS_LIMIT, Arc::new(service::ProductCounter))?;
        let jobs = [
            JobRegistration::new(
                rules_pack::REFRESH_DOCUMENTS,
                Arc::new(rules_pack::RefreshDocuments(service.clone())),
            ),
            JobRegistration::new(
                derived::DERIVE_PRICES,
                Arc::new(derived::Deriver(service.clone())),
            ),
            JobRegistration::new(bulk::APPLY_CHANGE, Arc::new(bulk::Applier(service.clone()))),
            JobRegistration::new(
                storefront::REFRESH,
                Arc::new(storefront::Refresher(service.clone())),
            ),
            JobRegistration::new(
                storefront::SCHEDULED_PRICES,
                Arc::new(storefront::ScheduledPrices(service.clone())),
            ),
            JobRegistration::new(similar::INDEX, Arc::new(similar::Indexer(service.clone()))),
            JobRegistration::new(
                recommend::REFRESH_SALES,
                Arc::new(recommend::RefreshSales(service.clone())),
            ),
            JobRegistration::new(
                transfers::IMPORT,
                Arc::new(transfers::Transfers(service.clone())),
            ),
            JobRegistration::new(
                transfers::EXPORT,
                Arc::new(transfers::Transfers(service.clone())),
            ),
            JobRegistration::new(
                from_images::DRAFT_FROM_IMAGES,
                Arc::new(from_images::Drafter(service.clone())),
            ),
            JobRegistration::new(
                seller_pause::SELLER_KYC_SWEEP,
                Arc::new(seller_pause::SellerKycSweep(service.clone())),
            ),
            JobRegistration::new(transfers::CLEANUP, Arc::new(transfers::Cleanup(service.clone()))),
        ];
        for job in jobs {
            context.job(job)?;
        }
        context.task(rules_pack::task(service.clone()))?;
        context.task(storefront::task(service.clone()))?;
        for subscription in listeners::subscriptions(&service) {
            context.subscribe(subscription)?;
        }
        context.routes(http::routes(service.clone()))?;
        context.tools(tools::all(&service))?;
        self.service = Some(service.clone());
        // `Arc<CatalogService>` tự đổi thành `Arc<dyn Catalog>`: module khác chỉ thấy trait.
        context.provide::<dyn api::CatalogExtensions>(service.clone())?;
        context.provide::<dyn api::Catalog>(service)
    }

    // Chế độ "nghỉ" (bước 70 P9): module tắt vẫn bỏ người bị xoá tài khoản khỏi sản phẩm / bảng giá họ
    // tạo. `catalog` không có phần trong bản xuất dữ liệu cá nhân.
    fn dormant(
        &self,
        context: &mut autoxide_kernel::module::DormantContext<'_>,
    ) -> Result<(), Error> {
        context.on_user_deleted(Arc::new(listeners::ForgetUsers))
    }
}
