//! Nạp lịch từ database rồi gọi hàm thuần [`crate::availability`]: giờ trống công khai và kiểm
//! "trong giờ làm" khi đặt chỗ.

use autoxide_kernel::time::{Duration, TimeZone, Timestamp};
use std::collections::{BTreeMap, HashMap};

use autoxide_kernel::db::{Handle, InTenant, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use uuid::Uuid;

use crate::availability::{self, Opening, Plan, Shape, Span, Weekly};
use crate::entity::{resource, session, slot};
use crate::service::{BookingsService, finish, now};
use crate::settings::Policy;
use crate::setup::ServiceView;

/// Khoảng giờ trống hỏi tối đa một lần.
pub(crate) const MAX_RANGE_DAYS: i64 = 31;

/// Câu hỏi giờ trống.
#[derive(Debug, Clone)]
pub(crate) struct AvailabilityQuery {
    pub service_id: Uuid,
    /// Chỉ nhân viên / phòng của nút này; múi giờ của nút này.
    pub org_id: Option<Uuid>,
    pub resource_id: Option<Uuid>,
    pub from: Timestamp,
    pub to: Timestamp,
}

/// Giờ trống cùng những gì khách cần biết trước khi đặt (giá, cọc, chính sách huỷ).
#[derive(Debug, Clone)]
pub(crate) struct Availability {
    pub service: ServiceView,
    pub zone: TimeZone,
    pub policy: Policy,
    pub openings: Vec<Opening>,
}

pub(crate) fn shape_of(service: &ServiceView) -> Shape {
    Shape {
        duration: i64::from(service.row.duration_minutes),
        buffer_before: i64::from(service.row.buffer_before_minutes),
        buffer_after: i64::from(service.row.buffer_after_minutes),
    }
}

/// Giờ trống của một (hay mọi) nhân viên — dùng chung cho kiểm khi đặt.
pub(crate) struct Loaded {
    pub performers: Vec<Plan>,
    pub required: Vec<Plan>,
    pub sessions: BTreeMap<(Uuid, Timestamp), i32>,
}

impl BookingsService {
    /// Lịch của các tài nguyên `ids` trong [from, to) (đã nới thêm hai đầu cho đệm và ca qua đêm).
    pub(crate) async fn plans<H: Handle<Access = InTenant>>(
        connection: &H,
        resources: &[resource::Model],
        from: Timestamp,
        to: Timestamp,
    ) -> Result<HashMap<Uuid, Plan>, Error> {
        let ids: Vec<Uuid> = resources.iter().map(|row| row.id).collect();
        let (wide_from, wide_to) =
            (from - Duration::from_hours(24 * 2), to + Duration::from_hours(24 * 2));
        let weekly = Self::schedule_rows(connection, &ids).await?;
        let exceptions = Self::exception_rows(connection, &ids, wide_from, wide_to).await?;
        let busy = connection
            .find::<slot::Model>()
            .filter(slot::Model::RESOURCE_ID.is_in(ids.iter().copied()))
            .filter(slot::Model::SLOT_START.gte(wide_from))
            .filter(slot::Model::SLOT_START.lt(wide_to))
            .all()
            .await?;
        let mut plans: HashMap<Uuid, Plan> = resources
            .iter()
            .map(|row| {
                let mut plan = Plan { resource_id: row.id, ..Plan::default() };
                plan.weekly = weekly
                    .iter()
                    .filter(|range| range.resource_id == row.id)
                    .map(|range| Weekly {
                        weekday: u32::try_from(range.weekday).unwrap_or(0),
                        start_minute: i64::from(range.start_minute),
                        end_minute: i64::from(range.end_minute),
                    })
                    .collect();
                // Phòng / thiết bị không có lịch thì luôn mở.
                plan.always_open = row.kind != "staff" && plan.weekly.is_empty();
                (row.id, plan)
            })
            .collect();
        for found in exceptions {
            if let Some(plan) = plans.get_mut(&found.resource_id) {
                let span = Span::new(found.starts_at, found.ends_at);
                if found.kind == "open" { plan.open.push(span) } else { plan.closed.push(span) }
            }
        }
        for cell in busy {
            if let Some(plan) = plans.get_mut(&cell.resource_id) {
                plan.busy.insert(cell.slot_start);
            }
        }
        Ok(plans)
    }

    /// Nạp lịch của nhân viên làm được `service` (tuỳ chọn chỉ `resource_id`, chỉ nút `org`) và
    /// tài nguyên dịch vụ cần.
    pub(crate) async fn load<H: Handle<Access = InTenant>>(
        connection: &H,
        service: &ServiceView,
        org: Option<Uuid>,
        resource_id: Option<Uuid>,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Loaded, Error> {
        let ids: Vec<Uuid> = service.performers.iter().chain(&service.required).copied().collect();
        let rows = connection
            .find::<resource::Model>()
            .filter(resource::Model::ID.is_in(ids.iter().copied()))
            .filter(resource::Model::ACTIVE.eq(true))
            .all()
            .await?;
        let mut plans = Self::plans(connection, &rows, from, to).await?;
        let by_id: HashMap<Uuid, &resource::Model> = rows.iter().map(|row| (row.id, row)).collect();
        let mut performers: Vec<Plan> = service
            .performers
            .iter()
            .filter(|id| resource_id.is_none_or(|wanted| wanted == **id))
            .filter(|id| by_id.get(id).is_some_and(|row| org.is_none_or(|org| row.org_id == org)))
            .filter_map(|id| plans.get(id).cloned())
            .collect();
        performers.sort_by_key(|plan| plan.resource_id);
        let required: Vec<Plan> =
            service.required.iter().filter_map(|id| plans.remove(id)).collect();
        if required.len() < service.required.len() {
            // Một phòng / thiết bị dịch vụ cần đang tắt: dịch vụ không làm được lúc nào cả — không ai nhận lịch (giờ
            // trống rỗng, đặt báo ngoài giờ), thay vì bỏ qua như dịch vụ không cần nó.
            performers.clear();
        }
        let open = connection
            .find::<session::Model>()
            .filter(session::Model::SERVICE_ID.eq(service.row.id))
            .filter(session::Model::STARTS_AT.gte(from - Duration::from_hours(24)))
            .filter(session::Model::STARTS_AT.lt(to + Duration::from_hours(24)))
            .all()
            .await?;
        let sessions = open
            .into_iter()
            .map(|row| ((row.resource_id, row.starts_at), row.capacity - row.booked))
            .collect();
        Ok(Loaded { performers, required, sessions })
    }

    /// Giờ trống công khai của một dịch vụ đang nhận đặt.
    pub(crate) async fn availability(
        &self,
        tenant: &TenantContext,
        query: AvailabilityQuery,
    ) -> Result<Availability, Error> {
        let mut problems = Vec::new();
        if query.to <= query.from {
            problems.push(FieldError::new("to", "range", "must be after `from`"));
        } else if query.to.since(query.from) > Duration::from_hours(24 * MAX_RANGE_DAYS) {
            problems.push(
                FieldError::new("to", "range", "ask for at most {days} days at a time")
                    .with_param("days", MAX_RANGE_DAYS),
            );
        }
        finish(problems)?;
        let read = tenant.db().read();
        let service = Self::service_view(&read, query.service_id).await?;
        if !service.row.active {
            return Err(crate::setup::service_not_found(query.service_id));
        }
        let org = OrgId::from_uuid(query.org_id.unwrap_or(service.row.org_id));
        let zone = self.settings.timezone(tenant, org).await?;
        let policy = self.settings.policy(tenant, org).await?;
        let loaded =
            Self::load(&read, &service, query.org_id, query.resource_id, query.from, query.to)
                .await?;
        let openings = availability::openings(&availability::Query {
            zone: zone.clone(),
            shape: shape_of(&service),
            capacity: service.row.capacity,
            from: query.from,
            to: query.to,
            now: now(),
            performers: &loaded.performers,
            required: &loaded.required,
            sessions: &loaded.sessions,
        });
        Ok(Availability { service, zone, policy, openings })
    }
}
