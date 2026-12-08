//! Đọc gói kèm quyền dùng, giá và số khách đang dùng, qua handle người gọi chọn: bản sao đọc cho trang danh sách, bản
//! đã commit mới nhất ngay sau một lệnh ghi (tách khỏi `service.rs` theo trách nhiệm).

use super::*;

/// Gói `id` kèm quyền dùng, giá và số khách đang dùng, đọc qua `control` (bảng gói) và `everyone` (thuê bao mọi khách).
pub(super) async fn plan_in<C: Queries, E: Queries>(
    control: &C,
    everyone: &E,
    id: Uuid,
) -> Result<PlanRow, Error>
where
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<E::Access>,
{
    let plan = control
        .find::<plan::Model>()
        .filter(plan::Model::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| plan_not_found(id))?;
    let (grants, prices) = details(control, &[id], false).await?.remove(&id).unwrap_or_default();
    let subscribers =
        Some(subscriber_counts(everyone, &[id]).await?.get(&id).copied().unwrap_or(0));
    Ok(PlanRow { plan, grants, prices, subscribers })
}

/// Số khách đang dùng mỗi gói `ids`: thuê bao chưa huỷ có gói chính là nó, cộng thuê bao chưa
/// huỷ giữ nó làm gói thêm. Hai câu `GROUP BY`, không phụ thuộc số gói.
pub(super) async fn subscriber_counts<H: Queries>(
    read: &H,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, i64>, Error>
where
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<H::Access>,
{
    let mut counts: HashMap<Uuid, i64> = HashMap::new();
    if ids.is_empty() {
        return Ok(counts);
    }
    // Đếm trên mọi khách (số khách dùng mỗi gói): `read` quét mọi khách.
    let live = ["trialing", "active", "past_due", "suspended"].map(str::to_owned);
    let base: Vec<(Uuid, i64)> = read
        .find::<subscription::Model>()
        .filter(subscription::Model::PLAN_ID.is_in(ids.iter().copied()))
        .filter(subscription::Model::STATUS.is_in(live.clone()))
        .select((subscription::Model::PLAN_ID, count()))
        .group_by(subscription::Model::PLAN_ID)
        .all()
        .await?;
    // Gói thêm: chỉ của khách còn thuê bao chưa huỷ.
    let live_tenants =
        read.sub(subscription::Model::TENANT_ID).filter(subscription::Model::STATUS.is_in(live));
    let addons: Vec<(Uuid, i64)> = read
        .find::<addon::Model>()
        .filter(addon::Model::PLAN_ID.is_in(ids.iter().copied()))
        .filter(addon::Model::TENANT_ID.in_sub(live_tenants))
        .select((addon::Model::PLAN_ID, count()))
        .group_by(addon::Model::PLAN_ID)
        .all()
        .await?;
    for (id, count) in base.into_iter().chain(addons) {
        *counts.entry(id).or_default() += count;
    }
    Ok(counts)
}

/// Module, tính năng, hạn mức và giá của các gói `ids` (ba + một câu, không phụ thuộc số gói).
pub(super) async fn details<H: Queries>(
    read: &H,
    ids: &[Uuid],
    active_prices_only: bool,
) -> Result<HashMap<Uuid, (Grants, Vec<price::Model>)>, Error> {
    let mut found: HashMap<Uuid, (Grants, Vec<price::Model>)> = HashMap::new();
    if ids.is_empty() {
        return Ok(found);
    }
    let grants = plan_grants(read, ids).await?;
    for (id, grants) in grants {
        found.entry(id).or_default().0 = grants;
    }
    let mut prices =
        read.find::<price::Model>().filter(price::Model::PLAN_ID.is_in(ids.iter().copied()));
    if active_prices_only {
        prices = prices.filter(price::Model::ACTIVE.eq(true));
    }
    for row in prices.order_asc(price::Model::ID).all().await? {
        found.entry(row.plan_id).or_default().1.push(row);
    }
    Ok(found)
}

/// Phần quyền dùng của các gói `ids`.
pub(crate) async fn plan_grants<H: Queries>(
    read: &H,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Grants>, Error> {
    let mut found: HashMap<Uuid, Grants> = ids.iter().map(|id| (*id, Grants::default())).collect();
    let modules = read
        .find::<plan_module::Model>()
        .filter(plan_module::Model::PLAN_ID.is_in(ids.iter().copied()));
    for row in modules.all().await? {
        found.entry(row.plan_id).or_default().modules.insert(row.module);
    }
    let features = read
        .find::<plan_feature::Model>()
        .filter(plan_feature::Model::PLAN_ID.is_in(ids.iter().copied()));
    for row in features.all().await? {
        found.entry(row.plan_id).or_default().features.insert(row.feature);
    }
    let limits = read
        .find::<plan_limit::Model>()
        .filter(plan_limit::Model::PLAN_ID.is_in(ids.iter().copied()));
    for row in limits.all().await? {
        found.entry(row.plan_id).or_default().limits.insert(row.limit_key, row.max_value);
    }
    Ok(found)
}
