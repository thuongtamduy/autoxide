//! "Đang dùng ở đâu" (bước 51, D-267): menu có mục trỏ tới một bản ghi (đích của mục, hay ô gợi ý).

use std::collections::BTreeMap;

use autoxide_kernel::db::{Cond, Find, Queries, TenantRead};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::usages::{KeyedReferrer, ReferenceSource, Referrer};

use crate::entity::item::Item;
use crate::entity::menu::Menu;

pub(crate) struct Menus;

/// Mục menu trỏ tới `kind` / `id`: đích của mục hay ô gợi ý. Mỗi nhánh của `OR` có index (tenant_id, cột
/// loại, cột id, id) — m0009.
fn pointing<'h>(read: &'h TenantRead<'_>, kind: &str, id: &str) -> Find<'h, TenantRead<'h>, Item> {
    let (kind, id) = (Some(kind.to_owned()), Some(id.to_owned()));
    read.find::<Item>().filter(
        Cond::any()
            .with(
                Cond::all().with(Item::REF_KIND.eq(kind.clone())).with(Item::REF_ID.eq(id.clone())),
            )
            .with(Cond::all().with(Item::FEATURE_KIND.eq(kind)).with(Item::FEATURE_ID.eq(id))),
    )
}

/// Mỗi mục thành một dòng "đang dùng" (menu của nó, nhãn của mục), giữ thứ tự của `items`.
async fn referrers_of(
    tenant: &TenantContext,
    id: &str,
    items: Vec<Item>,
) -> Result<Vec<KeyedReferrer>, Error> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<uuid::Uuid> = items.iter().map(|item| item.menu_id).collect();
    let menus: BTreeMap<uuid::Uuid, Menu> = tenant
        .db()
        .read()
        .find::<Menu>()
        .filter(Menu::ID.is_in(ids))
        .all()
        .await?
        .into_iter()
        .map(|menu| (menu.id, menu))
        .collect();
    Ok(items
        .into_iter()
        .filter_map(|item| {
            let menu = menus.get(&item.menu_id)?;
            let field =
                if item.ref_id.as_deref() == Some(id) { "menu_item" } else { "menu_feature" };
            Some(KeyedReferrer::new(
                item.id,
                Referrer::new(
                    "menus.menu",
                    menu.id.to_string(),
                    format!("{} ({}) · {}", menu.key, menu.locale, item.label),
                    field,
                ),
            ))
        })
        .collect())
}

#[autoxide_kernel::async_trait]
impl ReferenceSource for Menus {
    async fn referrers(
        &self,
        tenant: &TenantContext,
        kind: &str,
        id: &str,
        limit: usize,
    ) -> Result<Vec<Referrer>, Error> {
        let read = tenant.db().read();
        let items = pointing(&read, kind, id)
            .order_desc(Item::ID)
            .limit(u64::try_from(limit).unwrap_or(u64::MAX))
            .all()
            .await?;
        Ok(referrers_of(tenant, id, items).await?.into_iter().map(|row| row.referrer).collect())
    }

    // Keyset theo id của mục menu (UUIDv7) trong database, cùng con trỏ với các nguồn khác.
    async fn referrers_page(
        &self,
        tenant: &TenantContext,
        kind: &str,
        id: &str,
        page: &PageRequest,
    ) -> Result<Page<KeyedReferrer>, Error> {
        let read = tenant.db().read();
        let items = pointing(&read, kind, id).page(Item::ID, page).await?;
        let referrers = referrers_of(tenant, id, items.data).await?;
        // Mục không còn menu thì bị bỏ — không xảy ra trong thực tế: xoá menu xoá mục của nó trong cùng
        // transaction (service.rs), nên trang vẫn là `limit` mục đầu sau con trỏ như bản gộp cần.
        Ok(Page { data: referrers, pagination: items.pagination })
    }
}
