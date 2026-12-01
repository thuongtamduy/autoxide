//! Trang của cây danh mục (bước 70 P9 mục 3, D-20261125-list-pages): quản trị và công khai cùng thứ tự độ sâu,
//! vị trí, id — cha luôn đứng trước con. Keyset trên ba cột ngay trong database (index
//! `catalog_categories_tree_page_idx` (tenant_id, depth, position, id)); con trỏ mang `<độ sâu>\u{1f}<vị trí>\u{1f}<id>`
//! (`text_key_cursor`, vì `fetch_page_by` chỉ sắp theo một cột).

use autoxide_kernel::db::{Cond, Find, Handle, InTenant, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Order, Page, PageRequest, Pagination, text_key_cursor};
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::categories::CategoryDetail;
use crate::entity::category::CategoryRow;
use crate::entity::category_path::CategoryPathRow;
use crate::entity::category_translation::CategoryTranslationRow;
use crate::public::PublicCategory;
use crate::service::CatalogService;

/// Tên thứ tự trong con trỏ của cây danh mục.
const TREE_CURSOR: &str = "category:tree";

impl CatalogService {
    /// Một trang danh mục của khách (mọi danh mục, ẩn cũng có), kèm tên theo mọi ngôn ngữ.
    pub(crate) async fn list_categories_page(
        &self,
        tenant: &TenantContext,
        page: &PageRequest,
    ) -> Result<Page<CategoryDetail>, Error> {
        let db = tenant.db();
        let read = db.read();
        let rows = tree_page(&read, Cond::all, page).await?;
        let ids: Vec<Uuid> = rows.data.iter().map(|row| row.id).collect();
        let texts = read
            .find::<CategoryTranslationRow>()
            .filter(CategoryTranslationRow::CATEGORY_ID.is_in(ids))
            .order_asc(CategoryTranslationRow::LOCALE)
            .all()
            .await?;
        Ok(rows.map(|category| {
            let translations =
                texts.iter().filter(|text| text.category_id == category.id).cloned().collect();
            CategoryDetail { category, translations }
        }))
    }

    /// Một trang cây danh mục công khai: danh mục hiện, có tên bằng `locale`, và mọi tổ tiên cũng hiện và có
    /// tên bằng `locale` (danh mục dưới một danh mục bị ẩn thì vắng) — cùng kết quả với
    /// [`CatalogService::public_categories`], nhưng điều kiện viết trong SQL (bảng đường đi `catalog_category_paths`)
    /// để phân trang trong database.
    pub(crate) async fn public_categories_page(
        &self,
        tenant: &TenantContext,
        locale: &str,
        page: &PageRequest,
    ) -> Result<Page<PublicCategory>, Error> {
        let db = tenant.db();
        let read = db.read();
        let named = || {
            read.sub(CategoryTranslationRow::CATEGORY_ID)
                .filter(CategoryTranslationRow::LOCALE.eq(locale.to_owned()))
        };
        let shown = || {
            let hidden = read.sub(CategoryRow::ID).filter(CategoryRow::VISIBLE.eq(false));
            // Danh mục có một tổ tiên (không kể chính nó) bị ẩn hay không có tên bằng `locale`.
            let under_hidden = read
                .sub(CategoryPathRow::DESCENDANT_ID)
                .filter(CategoryPathRow::DEPTH.gt(0))
                .filter(
                    Cond::any()
                        .with(CategoryPathRow::ANCESTOR_ID.in_sub(hidden))
                        .with(!CategoryPathRow::ANCESTOR_ID.in_sub(named())),
                );
            Cond::all()
                .with(CategoryRow::VISIBLE.eq(true))
                .with(CategoryRow::ID.in_sub(named()))
                .with(!CategoryRow::ID.in_sub(under_hidden))
        };
        let rows = tree_page(&read, shown, page).await?;
        let ids: Vec<Uuid> = rows.data.iter().map(|row| row.id).collect();
        let texts = read
            .find::<CategoryTranslationRow>()
            .filter(CategoryTranslationRow::CATEGORY_ID.is_in(ids))
            .filter(CategoryTranslationRow::LOCALE.eq(locale.to_owned()))
            .all()
            .await?;
        let pagination = rows.pagination;
        let data = rows
            .data
            .into_iter()
            .filter_map(|category| {
                let text = texts.iter().find(|text| text.category_id == category.id)?.clone();
                Some(PublicCategory { category, text })
            })
            .collect();
        Ok(Page { data, pagination })
    }
}

/// Một trang danh mục khớp `filter` theo (độ sâu, vị trí, id); `order=desc` đảo cả ba. `filter` dựng lại điều kiện
/// cho câu đếm và câu đọc trang.
async fn tree_page<H: Handle<Access = InTenant>>(
    read: &H,
    filter: impl Fn() -> Cond<CategoryRow>,
    page: &PageRequest,
) -> Result<Page<CategoryRow>, Error> {
    let after = page.text_key_after(TREE_CURSOR)?.map(|key| parse_key(&key)).transpose()?;
    let total = if page.wants_total() {
        Some(u64::try_from(read.find::<CategoryRow>().filter(filter()).count().await?).unwrap_or(0))
    } else {
        None
    };
    let ascending = page.order() == Order::Asc;
    let mut select: Find<'_, H, CategoryRow> = read.find::<CategoryRow>().filter(filter());
    if let Some((depth, position, id)) = after {
        // Cận `depth >= d` (giảm dần: `<=`) cho database nhảy thẳng tới điểm trong index, rồi điều kiện
        // "sau (d, p, id)" đầy đủ.
        let (bound, deeper, later, tie) = if ascending {
            (
                CategoryRow::DEPTH.gte(depth),
                CategoryRow::DEPTH.gt(depth),
                CategoryRow::POSITION.gt(position),
                CategoryRow::ID.gt(id),
            )
        } else {
            (
                CategoryRow::DEPTH.lte(depth),
                CategoryRow::DEPTH.lt(depth),
                CategoryRow::POSITION.lt(position),
                CategoryRow::ID.lt(id),
            )
        };
        select = select.filter(bound).filter(
            Cond::any()
                .with(deeper)
                .with(Cond::all().with(CategoryRow::DEPTH.eq(depth)).with(later))
                .with(
                    Cond::all()
                        .with(CategoryRow::DEPTH.eq(depth))
                        .with(CategoryRow::POSITION.eq(position))
                        .with(tie),
                ),
        );
    }
    let select = if ascending {
        select
            .order_asc(CategoryRow::DEPTH)
            .order_asc(CategoryRow::POSITION)
            .order_asc(CategoryRow::ID)
    } else {
        select
            .order_desc(CategoryRow::DEPTH)
            .order_desc(CategoryRow::POSITION)
            .order_desc(CategoryRow::ID)
    };
    let mut rows = select.limit(u64::from(page.limit()) + 1).all().await?;
    let has_more = rows.len() > page.limit() as usize;
    rows.truncate(page.limit() as usize);
    let next = has_more.then(|| rows.last()).flatten().map(|row| {
        text_key_cursor(
            TREE_CURSOR,
            &format!("{}\u{1f}{}\u{1f}{}", row.depth, row.position, row.id),
        )
    });
    Ok(Page { data: rows, pagination: Pagination::new(page.limit(), next).with_total(total) })
}

/// Khoá con trỏ `<độ sâu>\u{1f}<vị trí>\u{1f}<id>`; hỏng thì 422 ở `cursor`.
fn parse_key(key: &str) -> Result<(i32, i32, Uuid), Error> {
    let mut parts = key.split('\u{1f}');
    let parsed = (|| {
        let depth = parts.next()?.parse::<i32>().ok()?;
        let position = parts.next()?.parse::<i32>().ok()?;
        let id = Uuid::parse_str(parts.next()?).ok()?;
        parts.next().is_none().then_some((depth, position, id))
    })();
    parsed.ok_or_else(|| {
        Error::validation(vec![FieldError::new(
            "cursor",
            "invalid",
            "must be the `next_cursor` value of a previous page of the same list and sort, unchanged",
        )])
    })
}
