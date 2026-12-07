//! Phần của sản phẩm sửa theo từng tập: nội dung theo ngôn ngữ, danh mục, ảnh (media công khai).

use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::media_alt::MediaAltRow;
use crate::entity::product_category::ProductCategoryRow;
use crate::entity::product_media::ProductMediaRow;
use crate::entity::translation::TranslationRow;
use crate::entity::variant::VariantRow;
use crate::errors;
use crate::permissions::PRODUCTS_WRITE;
use crate::products::{
    ProductDetail, TextInput, check_text, free_slug, slug_conflict, translation_row,
};
use crate::service::{CatalogService, check_length, fail_if_any};

impl CatalogService {
    /// Đặt (thêm hay thay) nội dung bằng ngôn ngữ `locale`.
    pub(crate) async fn put_translation(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        locale: &str,
        text: TextInput,
    ) -> Result<ProductDetail, Error> {
        let locale = self.locale(tenant, locale).await?;
        let mut problems = Vec::new();
        let text = check_text(&mut problems, &text, id);
        fail_if_any(problems)?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let before = self.product_for_write(&transaction, principal, id, &PRODUCTS_WRITE).await?;
        let skus: Vec<String> = transaction
            .find::<VariantRow>()
            .filter(VariantRow::PRODUCT_ID.eq(id))
            .select((VariantRow::SKU,))
            .all()
            .await?
            .into_iter()
            .map(|(sku,)| sku)
            .collect();
        transaction
            .delete::<TranslationRow>()
            .filter(TranslationRow::PRODUCT_ID.eq(id))
            .filter(TranslationRow::LOCALE.eq(locale.clone()))
            .exec()
            .await?;
        let mut text = text;
        if text.slug_generated {
            let base = text.slug.clone().unwrap_or_default();
            text.slug = Some(free_slug(&transaction, tenant, &locale, &base, id).await?);
        }
        let slug = text.slug.clone().unwrap_or_default();
        transaction
            .insert(translation_row(tenant, id, &locale, &text, &skus))
            .exec()
            .await
            .map_err(|error| slug_conflict(error, &slug))?;
        let after = self.touch(&transaction, tenant, actor, &before, None).await?;
        transaction.commit().await?;
        self.detail_latest(tenant, after).await
    }

    /// Bỏ nội dung bằng ngôn ngữ `locale`; không bỏ được ngôn ngữ mặc định của sản phẩm.
    pub(crate) async fn delete_translation(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        locale: &str,
    ) -> Result<ProductDetail, Error> {
        let locale = self.locale(tenant, locale).await?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let before = self.product_for_write(&transaction, principal, id, &PRODUCTS_WRITE).await?;
        if before.default_locale == locale {
            return Err(Error::validation(vec![FieldError::new(
                "locale",
                "default_locale",
                "is the default language of the product; change `default_locale` first",
            )]));
        }
        transaction
            .delete::<TranslationRow>()
            .filter(TranslationRow::PRODUCT_ID.eq(id))
            .filter(TranslationRow::LOCALE.eq(locale.clone()))
            .exec()
            .await?;
        let after = self.touch(&transaction, tenant, actor, &before, None).await?;
        transaction.commit().await?;
        self.detail_latest(tenant, after).await
    }

    /// Thay cả tập danh mục của sản phẩm (danh mục đầu là danh mục chính).
    pub(crate) async fn put_categories(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        category_ids: Vec<Uuid>,
    ) -> Result<ProductDetail, Error> {
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let before = self.product_for_write(&transaction, principal, id, &PRODUCTS_WRITE).await?;
        let categories = self.existing_categories(&transaction, &category_ids).await?;
        transaction
            .delete::<ProductCategoryRow>()
            .filter(ProductCategoryRow::PRODUCT_ID.eq(id))
            .exec()
            .await?;
        let links: Vec<ProductCategoryRow> = categories
            .iter()
            .map(|category| ProductCategoryRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                product_id: id,
                category_id: *category,
            })
            .collect();
        transaction.insert_many(links).exec().await?;
        let mut row = before.clone();
        row.primary_category_id = categories.first().copied();
        self.save_product(&transaction, tenant, actor, &before, row, None).await?;
        self.refresh_readiness(&transaction, tenant, &[id]).await?;
        transaction.commit().await?;
        self.get_row(tenant, id).await
    }

    /// Thay cả tập ảnh của sản phẩm. Ảnh phải là media công khai của khách
    /// (`catalog.media_not_public`); biến thể nêu kèm phải thuộc sản phẩm.
    pub(crate) async fn put_media(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        items: Vec<MediaInput>,
    ) -> Result<ProductDetail, Error> {
        let mut problems = Vec::new();
        if items.len() > 50 {
            problems.push(FieldError::new("media", "length", "must have at most 50 images"));
        }
        for (index, item) in items.iter().enumerate() {
            check_length(&mut problems, &format!("media[{index}].alt"), &item.alt, 0, 500);
        }
        fail_if_any(problems)?;
        // Kiểm media TRƯỚC transaction ghi: đó là lời gọi sang module khác.
        let ids: Vec<Uuid> = items.iter().map(|item| item.media_id).collect();
        self.check_public_media(tenant, &ids).await?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let before = self.product_for_write(&transaction, principal, id, &PRODUCTS_WRITE).await?;
        let variants: Vec<Uuid> = transaction
            .find::<VariantRow>()
            .filter(VariantRow::PRODUCT_ID.eq(id))
            .select((VariantRow::ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        if let Some(bad) = items
            .iter()
            .filter_map(|item| item.variant_id)
            .find(|variant| !variants.contains(variant))
        {
            return Err(errors::variant_not_found(bad));
        }
        transaction
            .delete::<ProductMediaRow>()
            .filter(ProductMediaRow::PRODUCT_ID.eq(id))
            .exec()
            .await?;
        // Ảnh bị bỏ khỏi sản phẩm: bỏ luôn `alt` theo ngôn ngữ của nó.
        let mut removed =
            transaction.delete::<MediaAltRow>().filter(MediaAltRow::PRODUCT_ID.eq(id));
        if !ids.is_empty() {
            removed = removed.filter(!MediaAltRow::MEDIA_ID.is_in(ids.clone()));
        }
        removed.exec().await?;
        let rows: Vec<ProductMediaRow> = items
            .iter()
            .enumerate()
            .map(|(position, item)| ProductMediaRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                product_id: id,
                media_id: item.media_id,
                variant_id: item.variant_id,
                position: i32::try_from(position).unwrap_or(i32::MAX),
                alt: item.alt.trim().to_owned(),
            })
            .collect();
        transaction.insert_many(rows).exec().await?;
        let after = self.touch(&transaction, tenant, actor, &before, None).await?;
        transaction.commit().await?;
        self.detail_latest(tenant, after).await
    }

    /// Mọi ID trong `ids` là media công khai của khách. Chưa cài `media` thì không gắn ảnh được.
    pub(crate) async fn check_public_media(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<(), Error> {
        if ids.is_empty() {
            return Ok(());
        }
        let Some(media) = &self.media else {
            return Err(errors::media_not_public(ids[0]));
        };
        let found = media.find_many(tenant, ids).await?;
        let public: BTreeMap<Uuid, bool> = found
            .iter()
            .map(|item| (item.id, item.visibility == autoxide_media::api::MediaVisibility::Public))
            .collect();
        match ids.iter().find(|id| !public.get(id).copied().unwrap_or(false)) {
            Some(bad) => Err(errors::media_not_public(*bad)),
            None => Ok(()),
        }
    }
}

/// Một ảnh của sản phẩm.
#[derive(Debug, Clone)]
pub(crate) struct MediaInput {
    pub media_id: Uuid,
    pub variant_id: Option<Uuid>,
    /// `alt` bằng ngôn ngữ mặc định của sản phẩm; trống thì dùng `alt` của media.
    pub alt: String,
}
