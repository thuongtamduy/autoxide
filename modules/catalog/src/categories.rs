//! Danh mục dạng cây của cả khách: bảng `catalog_categories` (cha, độ sâu, thứ tự) và bảng tổ
//! tiên – con cháu `catalog_category_paths` (gồm chính nó) để lọc "danh mục và mọi danh mục con"
//! bằng một câu. Đổi cây (tạo, dời, xoá) khoá mọi dòng danh mục của khách trong transaction: hai
//! lần dời chéo nhau chạy nối đuôi, nên cây không bao giờ có vòng (cả hai database).

use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Handle, InTenant, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::category::CategoryRow;
use crate::entity::category_path::CategoryPathRow;
use crate::entity::category_translation::CategoryTranslationRow;
use crate::entity::product_category::ProductCategoryRow;
use crate::errors;
use crate::events;
use crate::permissions::CATEGORIES_MANAGE;
use crate::service::{CatalogService, check_length, fail_if_any, now};
use autoxide_kernel::event::Change;

/// Độ sâu tối đa của cây (gốc là 0).
const MAX_DEPTH: i32 = 6;

/// Tên và slug của danh mục bằng một ngôn ngữ.
#[derive(Debug, Clone)]
pub(crate) struct CategoryText {
    pub name: String,
    /// Trống: sinh từ tên.
    pub slug: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct NewCategory {
    pub parent_id: Option<Uuid>,
    pub position: Option<i32>,
    pub visible: bool,
    pub texts: BTreeMap<String, CategoryText>,
}

/// Một danh mục kèm tên theo mọi ngôn ngữ.
#[derive(Debug, Clone)]
pub(crate) struct CategoryDetail {
    pub category: CategoryRow,
    pub translations: Vec<CategoryTranslationRow>,
}

fn snapshot(row: &CategoryRow) -> events::CategorySnapshot {
    events::CategorySnapshot::Fields(events::CategoryFields {
        id: row.id,
        parent_id: row.parent_id,
        depth: row.depth,
        position: row.position,
        visible: row.visible,
    })
}

fn slug_conflict(error: Error, slug: &str) -> Error {
    if autoxide_kernel::db::is_unique_violation(&error) { errors::slug_taken(slug) } else { error }
}

impl CatalogService {
    /// Kiểm tên theo ngôn ngữ của danh mục, trả (ngôn ngữ, tên, slug) đã chuẩn hoá.
    async fn check_category_texts(
        &self,
        tenant: &TenantContext,
        texts: &BTreeMap<String, CategoryText>,
        id: Uuid,
    ) -> Result<Vec<(String, String, String)>, Error> {
        let mut problems = Vec::new();
        if texts.is_empty() {
            problems.push(FieldError::new("texts", "required", "name the category in a language"));
        }
        let mut out = Vec::new();
        for (locale, text) in texts {
            let locale = self.locale(tenant, locale).await?;
            let name = text.name.trim().to_owned();
            check_length(&mut problems, &format!("texts.{locale}.name"), &name, 1, 200);
            let slug = match text.slug.as_deref().map(str::trim).filter(|slug| !slug.is_empty()) {
                Some(slug) => {
                    if !autoxide_kernel::unstable::slug::is_valid(slug) {
                        problems.push(FieldError::new(
                            format!("texts.{locale}.slug"),
                            "format",
                            "must be lower-case letters, digits and single `-` between them",
                        ));
                    }
                    slug.to_owned()
                }
                None => autoxide_kernel::unstable::slug::from_title(&name, id),
            };
            out.push((locale, name, slug));
        }
        fail_if_any(problems)?;
        Ok(out)
    }

    /// Khoá mọi dòng danh mục của khách tới hết transaction (Postgres `FOR UPDATE`; SQLite đã
    /// giữ quyền ghi cả database).
    async fn lock_tree(&self, transaction: &TenantTx) -> Result<Vec<CategoryRow>, Error> {
        transaction.find::<CategoryRow>().for_update().order_asc(CategoryRow::ID).all().await
    }

    async fn write_texts(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        id: Uuid,
        texts: Vec<(String, String, String)>,
    ) -> Result<(), Error> {
        for (locale, name, slug) in texts {
            transaction
                .delete::<CategoryTranslationRow>()
                .filter(CategoryTranslationRow::CATEGORY_ID.eq(id))
                .filter(CategoryTranslationRow::LOCALE.eq(locale.clone()))
                .exec()
                .await?;
            let row = CategoryTranslationRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                category_id: id,
                locale,
                name,
                slug: slug.clone(),
            };
            transaction.insert(row).exec().await.map_err(|error| slug_conflict(error, &slug))?;
        }
        Ok(())
    }

    /// Tạo danh mục (dưới `parent_id`, hay ở gốc).
    pub(crate) async fn create_category(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewCategory,
    ) -> Result<CategoryDetail, Error> {
        principal.require(&CATEGORIES_MANAGE)?;
        let id = Uuid::now_v7();
        let texts = self.check_category_texts(tenant, &input.texts, id).await?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let tree = self.lock_tree(&transaction).await?;
        let depth = match input.parent_id {
            Some(parent) => {
                let parent = tree
                    .iter()
                    .find(|row| row.id == parent)
                    .ok_or_else(|| errors::category_not_found(parent))?;
                parent.depth + 1
            }
            None => 0,
        };
        if depth > MAX_DEPTH {
            return Err(Error::validation(vec![FieldError::new(
                "parent_id",
                "depth",
                "categories nest at most 7 levels deep",
            )]));
        }
        let siblings = tree.iter().filter(|row| row.parent_id == input.parent_id).count();
        let now = now();
        let row = CategoryRow {
            id,
            tenant_id: TenantKey::new(tenant.id()),
            parent_id: input.parent_id,
            depth,
            position: input.position.unwrap_or(i32::try_from(siblings).unwrap_or(i32::MAX)),
            visible: input.visible,
            created_at: now,
            updated_at: now,
        };
        transaction.insert(row.clone()).exec().await?;
        // Đường tổ tiên: chính nó, rồi mọi tổ tiên của cha.
        let mut ancestors = vec![(id, 0)];
        if let Some(parent) = input.parent_id {
            let above = transaction
                .find::<CategoryPathRow>()
                .filter(CategoryPathRow::DESCENDANT_ID.eq(parent))
                .all()
                .await?;
            ancestors.extend(above.into_iter().map(|path| (path.ancestor_id, path.depth + 1)));
        }
        for (ancestor, distance) in ancestors {
            let path = CategoryPathRow {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                ancestor_id: ancestor,
                descendant_id: id,
                depth: distance,
            };
            transaction.insert(path).exec().await?;
        }
        self.write_texts(&transaction, tenant, id, texts).await?;
        let event = events::CategoryChanged(Change::created(snapshot(&row)));
        self.outbox
            .record(&transaction, tenant, actor, events::category_subject(id), &event)
            .await?;
        transaction.commit().await?;
        self.category_detail(tenant, id).await
    }

    /// Mọi danh mục của khách, theo độ sâu rồi thứ tự hiển thị.
    pub(crate) async fn list_categories(
        &self,
        tenant: &TenantContext,
    ) -> Result<Vec<CategoryDetail>, Error> {
        let db = tenant.db();
        let read = db.read();
        let rows = read
            .find::<CategoryRow>()
            .order_asc(CategoryRow::DEPTH)
            .order_asc(CategoryRow::POSITION)
            .order_asc(CategoryRow::ID)
            .all()
            .await?;
        let texts = read
            .find::<CategoryTranslationRow>()
            .order_asc(CategoryTranslationRow::LOCALE)
            .all()
            .await?;
        Ok(rows
            .into_iter()
            .map(|category| {
                let translations =
                    texts.iter().filter(|text| text.category_id == category.id).cloned().collect();
                CategoryDetail { category, translations }
            })
            .collect())
    }

    pub(crate) async fn category_detail(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<CategoryDetail, Error> {
        let db = tenant.db();
        let read = db.read();
        let category = read
            .find::<CategoryRow>()
            .filter(CategoryRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::category_not_found(id))?;
        let translations = read
            .find::<CategoryTranslationRow>()
            .filter(CategoryTranslationRow::CATEGORY_ID.eq(id))
            .order_asc(CategoryTranslationRow::LOCALE)
            .all()
            .await?;
        Ok(CategoryDetail { category, translations })
    }

    /// Đổi hiện / ẩn, thứ tự hay tên của danh mục.
    pub(crate) async fn update_category(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        visible: Option<bool>,
        position: Option<i32>,
        texts: BTreeMap<String, CategoryText>,
    ) -> Result<CategoryDetail, Error> {
        principal.require(&CATEGORIES_MANAGE)?;
        let texts = if texts.is_empty() {
            Vec::new()
        } else {
            self.check_category_texts(tenant, &texts, id).await?
        };
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng tới hết transaction: hai lần sửa đồng thời đi lần lượt, lần sau đọc bản của lần trước.
        let before = transaction
            .find::<CategoryRow>()
            .filter(CategoryRow::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| errors::category_not_found(id))?;
        let mut after = before.clone();
        if let Some(visible) = visible {
            after.visible = visible;
        }
        if let Some(position) = position {
            after.position = position;
        }
        after.updated_at = now();
        // Chỉ ghi trường người gọi đổi (cùng `updated_at` mới).
        crate::entity::changed_fields!(
            transaction.update::<CategoryRow>().set(CategoryRow::UPDATED_AT, after.updated_at),
            before,
            after,
            CategoryRow { visible => VISIBLE, position => POSITION }
        )
        .filter(CategoryRow::ID.eq(id))
        .exec()
        .await?;
        self.write_texts(&transaction, tenant, id, texts).await?;
        let event = events::CategoryChanged(Change::updated(snapshot(&before), snapshot(&after)));
        self.outbox
            .record(&transaction, tenant, actor, events::category_subject(id), &event)
            .await?;
        transaction.commit().await?;
        self.category_detail(tenant, id).await
    }

    /// Dời danh mục `id` (cả nhánh của nó) dưới `parent_id` (hay lên gốc). Dời vào chính nhánh
    /// của nó → `catalog.category_cycle`.
    pub(crate) async fn move_category(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        parent_id: Option<Uuid>,
    ) -> Result<CategoryDetail, Error> {
        principal.require(&CATEGORIES_MANAGE)?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        // Khoá cả cây TRƯỚC khi đọc đường: lần dời đồng thời chờ tới khi lần này commit, rồi đọc
        // cây mới (Postgres đọc lại dòng sau khi chờ khoá).
        let tree = self.lock_tree(&transaction).await?;
        let before = tree
            .iter()
            .find(|row| row.id == id)
            .cloned()
            .ok_or_else(|| errors::category_not_found(id))?;
        let paths = transaction.find::<CategoryPathRow>().all().await?;
        let subtree: Vec<&CategoryPathRow> =
            paths.iter().filter(|path| path.ancestor_id == id).collect();
        let parent_depth = match parent_id {
            Some(parent) => {
                if subtree.iter().any(|path| path.descendant_id == parent) {
                    return Err(errors::category_cycle());
                }
                tree.iter()
                    .find(|row| row.id == parent)
                    .ok_or_else(|| errors::category_not_found(parent))?
                    .depth
            }
            None => -1,
        };
        let height = subtree.iter().map(|path| path.depth).max().unwrap_or(0);
        if parent_depth + 1 + height > MAX_DEPTH {
            return Err(Error::validation(vec![FieldError::new(
                "parent_id",
                "depth",
                "categories nest at most 7 levels deep",
            )]));
        }
        let descendants: Vec<Uuid> = subtree.iter().map(|path| path.descendant_id).collect();
        let old_ancestors: Vec<Uuid> = paths
            .iter()
            .filter(|path| path.descendant_id == id && path.ancestor_id != id)
            .map(|path| path.ancestor_id)
            .collect();
        // Bỏ đường từ tổ tiên cũ tới mọi nút của nhánh, rồi nối tổ tiên mới.
        transaction
            .delete::<CategoryPathRow>()
            .filter(CategoryPathRow::DESCENDANT_ID.is_in(descendants.clone()))
            .filter(CategoryPathRow::ANCESTOR_ID.is_in(old_ancestors))
            .exec()
            .await?;
        if let Some(parent) = parent_id {
            let above: Vec<&CategoryPathRow> =
                paths.iter().filter(|path| path.descendant_id == parent).collect();
            for below in &subtree {
                for over in &above {
                    let path = CategoryPathRow {
                        id: Uuid::now_v7(),
                        tenant_id: TenantKey::new(tenant.id()),
                        ancestor_id: over.ancestor_id,
                        descendant_id: below.descendant_id,
                        depth: over.depth + 1 + below.depth,
                    };
                    transaction.insert(path).exec().await?;
                }
            }
        }
        // Độ sâu mới của mọi nút trong nhánh.
        for below in &subtree {
            if let Some(node) = tree.iter().find(|row| row.id == below.descendant_id) {
                let parent = if node.id == id { parent_id } else { node.parent_id };
                transaction
                    .update::<CategoryRow>()
                    .set(CategoryRow::DEPTH, parent_depth + 1 + below.depth)
                    .set(CategoryRow::PARENT_ID, parent)
                    .set(CategoryRow::UPDATED_AT, now())
                    .filter(CategoryRow::ID.eq(node.id))
                    .exec()
                    .await?;
            }
        }
        let after = transaction
            .find::<CategoryRow>()
            .filter(CategoryRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| errors::category_not_found(id))?;
        let event = events::CategoryChanged(Change::updated(snapshot(&before), snapshot(&after)));
        self.outbox
            .record(&transaction, tenant, actor, events::category_subject(id), &event)
            .await?;
        // Nhánh có tổ tiên mới: quy tắc hàng cấm / có điều kiện và thuộc tính bắt buộc của tổ tiên mới áp cho sản phẩm
        // trong nhánh (của tổ tiên cũ thôi áp) — tính lại ngay, hàng không đạt dừng bán như khi gắn quy tắc trực tiếp.
        let products = self.products_below(&transaction, id).await?;
        self.refresh_readiness(&transaction, tenant, &products).await?;
        transaction.commit().await?;
        self.category_detail(tenant, id).await
    }

    /// Xoá danh mục không còn danh mục con hay sản phẩm (`catalog.category_not_empty`).
    pub(crate) async fn delete_category(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        principal.require(&CATEGORIES_MANAGE)?;
        let actor = Actor::from(principal);
        let transaction = tenant.db().begin_write().await?;
        let tree = self.lock_tree(&transaction).await?;
        let before = tree
            .iter()
            .find(|row| row.id == id)
            .cloned()
            .ok_or_else(|| errors::category_not_found(id))?;
        let products = transaction
            .find::<ProductCategoryRow>()
            .filter(ProductCategoryRow::CATEGORY_ID.eq(id))
            .exists()
            .await?;
        if products || tree.iter().any(|row| row.parent_id == Some(id)) {
            return Err(errors::category_not_empty());
        }
        transaction
            .delete::<CategoryTranslationRow>()
            .filter(CategoryTranslationRow::CATEGORY_ID.eq(id))
            .exec()
            .await?;
        transaction
            .delete::<CategoryPathRow>()
            .filter(CategoryPathRow::DESCENDANT_ID.eq(id))
            .exec()
            .await?;
        transaction.delete::<CategoryRow>().filter(CategoryRow::ID.eq(id)).exec().await?;
        let event = events::CategoryChanged(Change::deleted(snapshot(&before)));
        self.outbox
            .record(&transaction, tenant, actor, events::category_subject(id), &event)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// `ids` lọc còn các danh mục có thật của khách, giữ thứ tự, bỏ trùng; ID lạ → 404.
    pub(crate) async fn existing_categories(
        &self,
        connection: &impl Handle<Access = InTenant>,
        ids: &[Uuid],
    ) -> Result<Vec<Uuid>, Error> {
        let mut unique = Vec::new();
        for id in ids {
            if !unique.contains(id) {
                unique.push(*id);
            }
        }
        if unique.is_empty() {
            return Ok(unique);
        }
        let found: Vec<Uuid> = connection
            .find::<CategoryRow>()
            .filter(CategoryRow::ID.is_in(unique.clone()))
            .select((CategoryRow::ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        match unique.iter().find(|id| !found.contains(id)) {
            Some(missing) => Err(errors::category_not_found(*missing)),
            None => Ok(unique),
        }
    }

    /// Danh mục `id` và mọi danh mục con cháu.
    pub(crate) async fn descendants(
        &self,
        connection: &impl Handle<Access = InTenant>,
        id: Uuid,
    ) -> Result<Vec<Uuid>, Error> {
        Ok(connection
            .find::<CategoryPathRow>()
            .filter(CategoryPathRow::ANCESTOR_ID.eq(id))
            .select((CategoryPathRow::DESCENDANT_ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect())
    }

    /// Mọi tổ tiên (gồm chính nó) của các danh mục `ids`, bỏ trùng.
    pub(crate) async fn with_ancestors(
        &self,
        connection: &impl Handle<Access = InTenant>,
        ids: &[Uuid],
    ) -> Result<Vec<(Uuid, Uuid, i32)>, Error> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        connection
            .find::<CategoryPathRow>()
            .filter(CategoryPathRow::DESCENDANT_ID.is_in(ids.iter().copied()))
            .select((
                CategoryPathRow::DESCENDANT_ID,
                CategoryPathRow::ANCESTOR_ID,
                CategoryPathRow::DEPTH,
            ))
            .all()
            .await
    }
}
