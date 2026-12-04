//! The shared budget of one-time-code SMS: every module that texts a code (sign-in, phone verification, guest
//! bookings…) spends from it after its own limits pass, so the limits below hold whatever endpoint is used.
//!
//! Two kinds of limit, counted in the kernel's `kernel_throttle` table of the tenant's database:
//!
//! - per network ([`network_key`](super::network_key): IPv6 /48, IPv4 /24) per hour — behind a proxy that passes
//!   the client address, a sender rotating through the /64 blocks of one /48 gets past every per-client limit
//!   (each module counts per IPv4 address or per IPv6 /64), but not this one;
//! - per tenant per hour and per day — a ceiling on what one tenant's SMS account can be made to spend, whatever
//!   the number of addresses used. Reaching it stops codes for the whole tenant until the window ends: the cost of
//!   an SMS flood is capped, and the operator raises the ceiling for a tenant that really sends more.
//!
//! A module gets the budget at start with `context.require::<autoxide_kernel::throttle::SmsCodeBudget>()`.

use std::net::IpAddr;
use std::time::Duration;

use crate::config::{ConfigReader, Invalid, Setting, parse_in_range};
use crate::error::Error;
use crate::tenancy::TenantContext;

use super::{Outcome, Throttle};

pub(crate) const PER_NETWORK_PER_HOUR: Setting = Setting::new(
    "AUTOXIDE_SMS_CODES_PER_NETWORK_PER_HOUR",
    "One-time-code SMS a tenant sends per hour to requests from one network (an IPv6 /48 or an IPv4 /24), \
     all endpoints that text a code together (sign-in, phone verification, guest bookings). Each endpoint \
     also limits one client (one IPv4 address or one IPv6 /64); this limit stops a client that rotates through \
     the addresses of its network.",
)
.with_default("60");

pub(crate) const PER_TENANT_PER_HOUR: Setting = Setting::new(
    "AUTOXIDE_SMS_CODES_PER_TENANT_PER_HOUR",
    "One-time-code SMS one tenant sends per hour, all endpoints and clients together: caps what an SMS \
     flood can cost. When reached, codes are refused for that tenant (429) until the hour is over.",
)
.with_default("500");

pub(crate) const PER_TENANT_PER_DAY: Setting = Setting::new(
    "AUTOXIDE_SMS_CODES_PER_TENANT_PER_DAY",
    "One-time-code SMS one tenant sends per day (24 hours), all endpoints and clients together.",
)
.with_default("5000");

const HOUR: Duration = Duration::from_secs(3600);
const DAY: Duration = Duration::from_secs(24 * 3600);

/// The limits of [`SmsCodeBudget`] (`AUTOXIDE_SMS_CODES_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmsCodeLimits {
    /// Codes per hour to requests from one network (IPv6 /48, IPv4 /24).
    pub per_network_per_hour: u32,
    /// Codes per hour for one tenant.
    pub per_tenant_per_hour: u32,
    /// Codes per day for one tenant.
    pub per_tenant_per_day: u32,
}

impl Default for SmsCodeLimits {
    fn default() -> Self {
        SmsCodeLimits {
            per_network_per_hour: 60,
            per_tenant_per_hour: 500,
            per_tenant_per_day: 5000,
        }
    }
}

impl SmsCodeLimits {
    /// Reads `AUTOXIDE_SMS_CODES_*`; errors are recorded in `reader`.
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Self, Invalid> {
        let network =
            reader.get_with(&PER_NETWORK_PER_HOUR, |raw| parse_in_range(raw, 1u32, 100_000));
        let hour =
            reader.get_with(&PER_TENANT_PER_HOUR, |raw| parse_in_range(raw, 1u32, 1_000_000));
        let day = reader.get_with(&PER_TENANT_PER_DAY, |raw| parse_in_range(raw, 1u32, 10_000_000));
        Ok(SmsCodeLimits {
            per_network_per_hour: network?,
            per_tenant_per_hour: hour?,
            per_tenant_per_day: day?,
        })
    }
}

/// The budget of one-time-code SMS shared by every module that texts a code. Cheap to clone.
#[derive(Debug, Clone)]
pub struct SmsCodeBudget {
    network: Throttle,
    tenant_hour: Throttle,
    tenant_day: Throttle,
}

impl SmsCodeBudget {
    /// A budget with `limits`, counted in the kernel's `kernel_throttle` table.
    pub fn new(limits: SmsCodeLimits) -> Result<Self, Error> {
        let module = crate::builtin::NAME;
        Ok(SmsCodeBudget {
            network: Throttle::new(module, limits.per_network_per_hour, HOUR)?,
            tenant_hour: Throttle::new(module, limits.per_tenant_per_hour, HOUR)?,
            tenant_day: Throttle::new(module, limits.per_tenant_per_day, DAY)?,
        })
    }

    /// Spends one code for a request of tenant `tenant` from `client` (`None` when the address is not known):
    /// [`Outcome::Limited`] means do not send. Call it right before creating and sending the code, after the
    /// module's own limits (per number, per client) have passed, so a request those refuse costs nothing here.
    /// Each limit counts first and then checks, so codes requested at once never get past a limit.
    pub async fn spend(
        &self,
        tenant: &TenantContext,
        client: Option<IpAddr>,
    ) -> Result<Outcome, Error> {
        if let Some(ip) = client {
            let outcome =
                self.network.hit(tenant, &super::network_key("sms-codes-net", ip)).await?;
            if !outcome.is_allowed() {
                tracing::info!(tenant = %tenant.id(), "sms code budget of a network reached");
                return Ok(outcome);
            }
        }
        for (throttle, key, scope) in [
            (&self.tenant_hour, "sms-codes-tenant-hour", "hour"),
            (&self.tenant_day, "sms-codes-tenant-day", "day"),
        ] {
            let outcome = throttle.hit(tenant, key).await?;
            if !outcome.is_allowed() {
                // Trần cả khách: người vận hành cần biết (có thể là dội SMS, hay khách thật cần trần cao hơn).
                tracing::warn!(tenant = %tenant.id(), scope, "sms code budget of the tenant reached");
                metrics::counter!("kernel_sms_code_budget_reached_total", "scope" => scope)
                    .increment(1);
                return Ok(outcome);
            }
        }
        Ok(Outcome::Allowed)
    }
}
