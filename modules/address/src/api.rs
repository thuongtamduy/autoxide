//! Contract of the `address` module for other modules: the address types and the trait for looking up
//! administrative units. Other modules get the trait at startup:
//! `context.require::<dyn AdministrativeUnits>()?` (registered AFTER `address`).

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::http::Schema;
use serde::{Deserialize, Serialize};

/// A fake administrative catalog for other modules' tests.
//
// Không sau feature: chỉ là dữ liệu trong bộ nhớ, không kéo thêm thư viện, và binary không gọi thì linker bỏ. Module ở repo khác khỏi phải khai
// `autoxide-address` hai lần (một lần để dùng, một lần bật feature cho test).
pub mod testing;

/// A postal address in an administrative unit (Vietnam: province and commune, since 2025-07-01).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[non_exhaustive]
pub struct Address {
    /// ISO 3166-1 alpha-2 country code.
    #[schema(example = "VN")]
    pub country: String,
    /// Code of the province (2 digits for Vietnam).
    #[schema(example = "01")]
    pub province_code: String,
    /// Name of the province when the address was written.
    pub province_name: String,
    /// Code of the commune, ward or special zone (5 digits for Vietnam).
    #[schema(example = "00004")]
    pub commune_code: String,
    /// Name of the commune when the address was written.
    pub commune_name: String,
    /// House number, street, village…
    #[schema(example = "12 Trang Tien")]
    pub line: String,
}

/// An address to check: codes only; names are filled in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[non_exhaustive]
#[serde(deny_unknown_fields)]
pub struct AddressInput {
    /// ISO 3166-1 alpha-2 country code; `VN` is the only list shipped.
    #[schema(example = "VN")]
    pub country: String,
    /// Code of the province (2 digits for Vietnam).
    #[schema(example = "01")]
    pub province_code: String,
    /// Code of the commune, ward or special zone in that province (5 digits for Vietnam).
    #[schema(example = "00004")]
    pub commune_code: String,
    /// House number, street, village… (1 to 300 characters).
    pub line: String,
}

impl AddressInput {
    /// An address in province `province_code` and commune `commune_code` of `country`; [`AdministrativeUnits::validate`]
    /// checks it.
    pub fn new(
        country: impl Into<String>,
        province_code: impl Into<String>,
        commune_code: impl Into<String>,
        line: impl Into<String>,
    ) -> Self {
        AddressInput {
            country: country.into(),
            province_code: province_code.into(),
            commune_code: commune_code.into(),
            line: line.into(),
        }
    }
}

/// An administrative unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[non_exhaustive]
pub struct AdministrativeUnit {
    #[schema(example = "01")]
    pub code: String,
    #[schema(example = "Thanh pho Ha Noi")]
    pub name: String,
    /// `province`, `city` (centrally governed city), `commune`, `ward` or `special_zone`.
    #[schema(example = "city")]
    pub kind: String,
    /// 1: province level; 2: commune level.
    pub level: i32,
    /// Code of the province, for a commune.
    pub parent_code: Option<String>,
    /// First day in force (`YYYY-MM-DD`).
    #[schema(example = "2025-07-01")]
    pub valid_from: String,
    /// First day no longer in force; `null` while in force.
    pub valid_to: Option<String>,
}

/// How an old administrative unit (before 2025-07-01) maps to a unit in force from that day. An old commune can be
/// split over several new ones, and several old communes can be merged into one: each (old, new) pair is one value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Schema)]
#[non_exhaustive]
pub struct UnitMapping {
    /// Code of the old province.
    #[schema(example = "01")]
    pub old_province_code: String,
    pub old_province_name: String,
    /// Code of the old district (3 digits). Districts no longer exist.
    #[schema(example = "001")]
    pub old_district_code: String,
    pub old_district_name: String,
    /// Code of the old commune; `null` when the source names only the old district (an island district made
    /// a special zone, or an area that had no commune). The source gives a few codes to two different communes
    /// of one district: both are returned (tell them apart by name).
    #[schema(example = "00004")]
    pub old_commune_code: Option<String>,
    pub old_commune_name: Option<String>,
    /// Code of the new province.
    #[schema(example = "01")]
    pub new_province_code: String,
    /// Code of the new commune, ward or special zone: look it up with the units endpoints.
    #[schema(example = "00004")]
    pub new_commune_code: String,
    /// Name of the new unit in the source file (the unit may have been renamed since: ask the units endpoints).
    pub new_commune_name: String,
    /// `whole`: all of the old unit goes to this new unit; `partial`: only a part does (the rest is in the other
    /// pairs of the same old unit).
    #[schema(example = "whole")]
    pub portion: String,
    /// The source's remark, verbatim (in Vietnamese), e.g. part of the area but all of the population went to the
    /// new unit. The source gives no ratios.
    pub note: String,
}

/// Lookup of administrative units (published by the `address` module).
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait AdministrativeUnits: Send + Sync {
    /// Provinces of `country` in force on day `as_of` (`YYYY-MM-DD`; `None`: today in Vietnam), by code.
    async fn provinces(
        &self,
        country: &str,
        as_of: Option<&str>,
    ) -> Result<Vec<AdministrativeUnit>, Error>;
    /// Communes of province `province` (code), as above. A province that does not exist: `address.unit_not_found`.
    async fn communes(
        &self,
        country: &str,
        province: &str,
        as_of: Option<&str>,
    ) -> Result<Vec<AdministrativeUnit>, Error>;
    /// The units in force from 2025-07-01 that replace the old commune `old_commune` (a code from before that day),
    /// one value per pair. `old_district` and `old_province` (codes) narrow the match when
    /// you know them; a code that exists but not under them matches nothing. Nothing matches: `address.mapping_not_found`.
    async fn replacements(
        &self,
        country: &str,
        old_commune: &str,
        old_district: Option<&str>,
        old_province: Option<&str>,
    ) -> Result<Vec<UnitMapping>, Error>;
    /// Validates an address as of day `as_of` (`YYYY-MM-DD`; `None`: today in Vietnam) and fills in names. The inner
    /// `Err` lists what is wrong with the input, each field with the prefix `field` (e.g. `address.` →
    /// `address.commune_code`; a bad `as_of` is an error on `as_of`): merge it into your own validation errors. The
    /// outer `Err` is a server problem (`503 address.unavailable` when the list cannot be read): return it as is.
    async fn validate(
        &self,
        input: AddressInput,
        field: &str,
        as_of: Option<&str>,
    ) -> Result<Result<Address, Vec<FieldError>>, Error>;
}
