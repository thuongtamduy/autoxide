//! Thành viên của nhóm khách (bước 47 mục 2): thêm / bớt tay ở nhóm `manual`; đánh giá quy tắc ở
//! nhóm `rule` — theo hồ sơ ngay trong transaction làm đổi hồ sơ, theo nhóm bằng job khi quy tắc
//! đổi, và toàn bộ hằng đêm (quy tắc theo thời gian đổi kết quả dù không có event).
//!
//! Cắm vào `orders` qua `BuyerGroups`: nhóm, hạng thành viên và mã nhóm giá của người mua.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobRegistration, Schedule,
};
use autoxide_kernel::money::Money;
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_orders::api::{BuyerGroups, BuyerProfile};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::{CustomerSummary, Customers};
use crate::entity::{group, group_member, profile};
use crate::errors;
use crate::events::{GroupMembershipChanged, GroupMembershipSnapshot};
use crate::permissions::SEGMENTS_MANAGE;
use crate::profiles::subject;
use crate::segments::{MANUAL, RULE, group_condition};
use crate::service::{CustomersService, mask_email, mask_phone, now};
use autoxide_kernel::event::Change;

pub(crate) const EVALUATE_GROUP: &str = "customers.evaluate_group";
pub(crate) const EVALUATE_GROUPS: &str = "customers.evaluate_groups";

/// Số hồ sơ mỗi lượt khi đánh giá cả nhóm.
const CHUNK: u64 = 500;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct EvaluateGroup {
    pub group_id: Uuid,
}

impl Job for EvaluateGroup {
    const KIND: &'static str = EVALUATE_GROUP;
}

impl CustomersService {
    /// Đánh giá lại nhóm quy tắc của hồ sơ NGAY trong transaction của thay đổi (vài câu đọc theo
    /// index, không gọi mạng): thay đổi và thành viên nhóm luôn khớp nhau, không có job nào bị bỏ vì
    /// trùng khoá.
    pub(crate) async fn schedule_evaluation(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        profile_id: Uuid,
    ) -> Result<(), Error> {
        self.evaluate_profile(connection, tenant, profile_id).await
    }

    pub(crate) async fn schedule_group_evaluation(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        group_id: Uuid,
    ) -> Result<(), Error> {
        // Không khoá trùng: khoá của job còn sống tới khi job xong bị dọn, hai lần đổi quy tắc liền
        // nhau sẽ mất lần sau. Đánh giá hai lần vô hại (chèn / xoá có điều kiện).
        self.jobs
            .enqueue(connection, tenant, &EvaluateGroup { group_id }, EnqueueOptions::default())
            .await?;
        Ok(())
    }

    /// Thêm hồ sơ `profile_id` vào nhóm tay `group_id` (gọi lại vô hại).
    pub(crate) async fn add_member(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        group_id: Uuid,
        profile_id: Uuid,
    ) -> Result<(), Error> {
        let (row, found) = self.manual_target(tenant, principal, group_id, profile_id).await?;
        let transaction = tenant.db().begin_write().await?;
        // Lệnh ghi: kiểm lại theo luật ghi trong transaction (nút đang khoá, độ sâu `own`).
        principal
            .require_write_at(
                &transaction,
                &SEGMENTS_MANAGE,
                OrgTarget::unowned(OrgId::from_uuid(row.org_id)),
            )
            .await?;
        let inserted = insert_member(&transaction, tenant, row.id, profile_id, MANUAL).await?;
        if inserted {
            self.membership_event(
                &transaction,
                tenant,
                principal_actor(principal),
                (profile_id, Some(found.org_id)),
                &[row.id],
                &[],
            )
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Bỏ hồ sơ `profile_id` khỏi nhóm tay `group_id` (không có thì thôi).
    pub(crate) async fn remove_member(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        group_id: Uuid,
        profile_id: Uuid,
    ) -> Result<(), Error> {
        let (row, found) = self.manual_target(tenant, principal, group_id, profile_id).await?;
        let transaction = tenant.db().begin_write().await?;
        // Lệnh ghi: kiểm lại theo luật ghi trong transaction (nút đang khoá, độ sâu `own`).
        principal
            .require_write_at(
                &transaction,
                &SEGMENTS_MANAGE,
                OrgTarget::unowned(OrgId::from_uuid(row.org_id)),
            )
            .await?;
        let removed = transaction
            .delete::<group_member::Model>()
            .filter(group_member::Model::GROUP_ID.eq(row.id))
            .filter(group_member::Model::PROFILE_ID.eq(profile_id))
            .exec()
            .await?;
        if removed > 0 {
            self.membership_event(
                &transaction,
                tenant,
                principal_actor(principal),
                (profile_id, Some(found.org_id)),
                &[],
                &[row.id],
            )
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    async fn manual_target(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        group_id: Uuid,
        profile_id: Uuid,
    ) -> Result<(group::Model, profile::Model), Error> {
        let db = tenant.db();
        let read = db.read();
        let row = read
            .find::<group::Model>()
            .filter(group::Model::ID.eq(group_id))
            .one()
            .await?
            .ok_or_else(errors::group_not_found)?;
        principal
            .require_at(&read, &SEGMENTS_MANAGE, OrgTarget::unowned(OrgId::from_uuid(row.org_id)))
            .await
            .map_err(|error| {
                if error.code() == "org_out_of_scope" { errors::group_not_found() } else { error }
            })?;
        if row.kind != MANUAL {
            return Err(errors::group_not_manual());
        }
        let found = self.get(tenant, principal, profile_id).await?;
        Ok((row, found))
    }

    async fn membership_event(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        // (hồ sơ, đơn vị của hồ sơ): payload nêu `org_id` cho luật tự động hoá của đơn vị.
        (profile_id, org_id): (Uuid, Option<Uuid>),
        joined: &[Uuid],
        left: &[Uuid],
    ) -> Result<(), Error> {
        self.outbox
            .record(
                connection,
                tenant,
                actor,
                Some(subject(profile_id)),
                &GroupMembershipChanged(Change::created(GroupMembershipSnapshot {
                    profile_id,
                    org_id,
                    joined: joined.to_vec(),
                    left: left.to_vec(),
                })),
            )
            .await
    }

    /// Đánh giá mọi nhóm quy tắc cho một hồ sơ.
    async fn evaluate_profile(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        profile_id: Uuid,
    ) -> Result<(), Error> {
        let rules = transaction
            .find::<group::Model>()
            .filter(group::Model::KIND.eq(RULE.to_owned()))
            .order_asc(group::Model::ID)
            .all()
            .await?;
        let mut matching = BTreeSet::new();
        for row in &rules {
            let Some(condition) = group_condition(tenant, row) else { continue };
            let found = transaction
                .find::<profile::Model>()
                .filter(condition)
                .filter(profile::Model::ID.eq(profile_id))
                .exists()
                .await?;
            if found {
                matching.insert(row.id);
            }
        }
        let current: BTreeSet<Uuid> = transaction
            .find::<group_member::Model>()
            .filter(group_member::Model::PROFILE_ID.eq(profile_id))
            .filter(group_member::Model::SOURCE.eq(RULE.to_owned()))
            .select((group_member::Model::GROUP_ID,))
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect();
        let joined: Vec<Uuid> = matching.difference(&current).copied().collect();
        let left: Vec<Uuid> = current.difference(&matching).copied().collect();
        for group_id in &joined {
            insert_member(transaction, tenant, *group_id, profile_id, RULE).await?;
        }
        if !left.is_empty() {
            transaction
                .delete::<group_member::Model>()
                .filter(group_member::Model::PROFILE_ID.eq(profile_id))
                .filter(group_member::Model::GROUP_ID.is_in(left.clone()))
                .filter(group_member::Model::SOURCE.eq(RULE.to_owned()))
                .exec()
                .await?;
        }
        if !joined.is_empty() || !left.is_empty() {
            // Đơn vị của hồ sơ cho payload (automation của đơn vị con chỉ thấy event nêu đơn vị).
            let org_id = crate::loyalty::points::profile_org(transaction, profile_id).await?;
            self.membership_event(
                transaction,
                tenant,
                Actor::system(),
                (profile_id, org_id),
                &joined,
                &left,
            )
            .await?;
        }
        Ok(())
    }

    /// Đánh giá lại cả nhóm quy tắc `group_id`: thêm hồ sơ khớp, bỏ hồ sơ không còn khớp. Theo lô
    /// `CHUNK` hồ sơ, mỗi lô một transaction ngắn.
    pub(crate) async fn evaluate_group(
        &self,
        tenant: &TenantContext,
        group_id: Uuid,
    ) -> Result<(), Error> {
        let db = tenant.db();
        let read = db.read();
        let Some(row) =
            read.find::<group::Model>().filter(group::Model::ID.eq(group_id)).one().await?
        else {
            return Ok(());
        };
        let Some(condition) = group_condition(tenant, &row) else { return Ok(()) };
        // 1. Hồ sơ khớp mà chưa là thành viên.
        let mut cursor = Uuid::nil();
        loop {
            let ids: Vec<(Uuid, Uuid)> = read
                .find::<profile::Model>()
                .filter(condition.clone())
                .filter(profile::Model::ID.gt(cursor))
                .select((profile::Model::ID, profile::Model::ORG_ID))
                .order_asc(profile::Model::ID)
                .limit(CHUNK)
                .all()
                .await?;
            let Some(last) = ids.last().map(|(id, _)| *id) else { break };
            let transaction = db.begin_write().await?;
            for (id, org_id) in ids {
                if insert_member(&transaction, tenant, group_id, id, RULE).await? {
                    self.membership_event(
                        &transaction,
                        tenant,
                        Actor::system(),
                        (id, Some(org_id)),
                        &[group_id],
                        &[],
                    )
                    .await?;
                }
            }
            transaction.commit().await?;
            cursor = last;
        }
        // 2. Thành viên không còn khớp.
        let mut cursor = Uuid::nil();
        loop {
            let members: Vec<Uuid> = read
                .find::<group_member::Model>()
                .filter(group_member::Model::GROUP_ID.eq(group_id))
                .filter(group_member::Model::PROFILE_ID.gt(cursor))
                .select((group_member::Model::PROFILE_ID,))
                .order_asc(group_member::Model::PROFILE_ID)
                .limit(CHUNK)
                .all()
                .await?
                .into_iter()
                .map(|(id,)| id)
                .collect();
            let Some(last) = members.last().copied() else { break };
            let still: BTreeSet<Uuid> = read
                .find::<profile::Model>()
                .filter(condition.clone())
                .filter(profile::Model::ID.is_in(members.clone()))
                .select((profile::Model::ID,))
                .all()
                .await?
                .into_iter()
                .map(|(id,)| id)
                .collect();
            let gone: Vec<Uuid> = members.into_iter().filter(|id| !still.contains(id)).collect();
            if !gone.is_empty() {
                let transaction = db.begin_write().await?;
                // Đơn vị của các hồ sơ rời nhóm (một câu cho cả lô) cho payload event.
                let orgs: std::collections::BTreeMap<Uuid, Uuid> = transaction
                    .find::<profile::Model>()
                    .filter(profile::Model::ID.is_in(gone.clone()))
                    .select((profile::Model::ID, profile::Model::ORG_ID))
                    .all()
                    .await?
                    .into_iter()
                    .collect();
                for id in gone {
                    let removed = transaction
                        .delete::<group_member::Model>()
                        .filter(group_member::Model::GROUP_ID.eq(group_id))
                        .filter(group_member::Model::PROFILE_ID.eq(id))
                        .exec()
                        .await?;
                    if removed > 0 {
                        self.membership_event(
                            &transaction,
                            tenant,
                            Actor::system(),
                            (id, orgs.get(&id).copied()),
                            &[],
                            &[group_id],
                        )
                        .await?;
                    }
                }
                transaction.commit().await?;
            }
            cursor = last;
        }
        Ok(())
    }

    /// ID các nhóm của hồ sơ `profile_id`.
    pub(crate) async fn groups_of_profile(
        &self,
        tenant: &TenantContext,
        profile_id: Uuid,
    ) -> Result<Vec<Uuid>, Error> {
        Ok(tenant
            .db()
            .read()
            .find::<group_member::Model>()
            .filter(group_member::Model::PROFILE_ID.eq(profile_id))
            .select((group_member::Model::GROUP_ID,))
            .order_asc(group_member::Model::GROUP_ID)
            .all()
            .await?
            .into_iter()
            .map(|(id,)| id)
            .collect())
    }

    async fn summary(
        &self,
        tenant: &TenantContext,
        row: profile::Model,
    ) -> Result<CustomerSummary, Error> {
        let group_ids = self.groups_of_profile(tenant, row.id).await?;
        let total_spent = match &row.currency {
            Some(currency) => Some(Money::from_columns(row.total_spent_minor, currency)?),
            None => None,
        };
        Ok(CustomerSummary {
            id: row.id,
            user_id: row.user_id,
            org_id: OrgId::from_uuid(row.org_id),
            full_name: row.full_name,
            phone_masked: row.phone.as_deref().map(mask_phone),
            email_masked: row.email.as_deref().map(mask_email),
            tier: row.tier_code,
            group_ids,
            total_spent,
            orders_count: row.orders_count,
        })
    }
}

fn principal_actor(principal: &Principal) -> Actor {
    Actor::user(principal.user_id())
}

/// Chèn thành viên; trả `true` khi là dòng mới.
async fn insert_member(
    connection: &TenantTx,
    tenant: &TenantContext,
    group_id: Uuid,
    profile_id: Uuid,
    source: &str,
) -> Result<bool, Error> {
    let inserted = connection
        .insert(group_member::Model {
            tenant_id: TenantKey::new(tenant.id()),
            group_id,
            profile_id,
            source: source.to_owned(),
            added_at: now(),
        })
        .on_conflict_do_nothing([
            group_member::Model::TENANT_ID.key(),
            group_member::Model::GROUP_ID.key(),
            group_member::Model::PROFILE_ID.key(),
        ])
        .exec()
        .await?;
    Ok(inserted == 1)
}

/// Cài `Customers` cho module khác và `BuyerGroups` cho `orders`.
pub(crate) struct Provider(pub Arc<CustomersService>);

#[autoxide_kernel::async_trait]
impl Customers for Provider {
    async fn find_by_user(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<CustomerSummary>, Error> {
        let row = tenant
            .db()
            .read()
            .find::<profile::Model>()
            .filter(profile::Model::USER_ID.eq(Some(user_id)))
            .one()
            .await?;
        match row {
            Some(row) => Ok(Some(self.0.summary(tenant, row).await?)),
            None => Ok(None),
        }
    }

    async fn groups_of_user(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Vec<Uuid>, Error> {
        Ok(self
            .find_by_user(tenant, user_id)
            .await?
            .map(|found| found.group_ids)
            .unwrap_or_default())
    }
}

#[autoxide_kernel::async_trait]
impl BuyerGroups for Provider {
    async fn profile_of(&self, tenant: &TenantContext, buyer: Uuid) -> Result<BuyerProfile, Error> {
        let db = tenant.db();
        let read = db.read();
        let Some(row) = read
            .find::<profile::Model>()
            .filter(profile::Model::USER_ID.eq(Some(buyer)))
            .one()
            .await?
        else {
            return Ok(BuyerProfile::default());
        };
        let groups = self.0.groups_of_profile(tenant, row.id).await?;
        // Mã nhóm giá: của nhóm đầu tiên theo tên có mã — cố định, không phụ thuộc thứ tự chèn.
        let price_group = if groups.is_empty() {
            None
        } else {
            read.find::<group::Model>()
                .filter(group::Model::ID.is_in(groups.clone()))
                .filter(group::Model::PRICE_GROUP.is_not_null())
                .order_asc(group::Model::NAME)
                .one()
                .await?
                .and_then(|row| row.price_group)
        };
        Ok(BuyerProfile::new(groups, row.tier_code, price_group))
    }
}

pub(crate) fn registrations(service: &Arc<CustomersService>) -> Vec<JobRegistration> {
    vec![
        JobRegistration::new(EVALUATE_GROUP, Arc::new(GroupJob(service.clone()))),
        JobRegistration::new(EVALUATE_GROUPS, Arc::new(NightlyJob(service.clone()))),
    ]
}

pub(crate) fn schedules() -> Vec<Schedule> {
    // Mỗi ngày một lần: quy tắc theo thời gian ("mua trong 90 ngày") đổi kết quả dù hồ sơ không đổi.
    vec![Schedule::new(EVALUATE_GROUPS, EVALUATE_GROUPS, Duration::from_secs(24 * 3600))]
}

fn tenant_of(job: &JobContext) -> Result<&TenantContext, Error> {
    job.tenant.as_ref().ok_or_else(|| Error::internal("customers job without a tenant"))
}

struct GroupJob(Arc<CustomersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for GroupJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let input: EvaluateGroup =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        self.0.evaluate_group(tenant_of(job)?, input.group_id).await
    }
}

/// Lịch hằng đêm (theo database): mọi nhóm quy tắc của mọi khách trong database.
struct NightlyJob(Arc<CustomersService>);

#[autoxide_kernel::async_trait]
impl JobHandler for NightlyJob {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        // Lịch chạy theo database (không có khách): quét nhóm quy tắc của mọi khách trong database.
        // Đọc bản vừa commit (`read_latest`): danh sách nhóm này dẫn tới lệnh ghi (thành viên của nhóm).
        let sweep = job.sweep_all_tenants(&crate::cross_tenant::EVALUATE_GROUPS)?;
        let rows: Vec<(TenantKey, Uuid)> = sweep
            .read_latest()
            .find::<group::Model>()
            .filter(group::Model::KIND.eq(RULE.to_owned()))
            .select((group::Model::TENANT_ID, group::Model::ID))
            .order_asc(group::Model::TENANT_ID)
            .all()
            .await?;
        for (tenant_id, group_id) in rows {
            let tenant_id = tenant_id.as_uuid();
            let tenant = self
                .0
                .tenants
                .open_other_tenant(
                    TenantId::from_uuid(tenant_id),
                    &crate::cross_tenant::EVALUATE_GROUPS,
                )
                .await?;
            if let Err(error) = self.0.evaluate_group(&tenant, group_id).await {
                tracing::warn!(tenant_id = %tenant_id, group_id = %group_id, error = %error, "customer group evaluation failed");
            }
        }
        Ok(())
    }
}
