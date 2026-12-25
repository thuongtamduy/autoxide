//! REST công khai của `/api/v1/address` (không cần đăng nhập): `ETag` = phiên bản bộ dữ liệu,
//! `Cache-Control: public, max-age=86400` (cắt ở nửa đêm giờ Việt Nam khi `as_of` mặc định) (lớp chung của kernel trả 304 khi `If-None-Match` khớp).

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::http::PublicCache;
use autoxide_kernel::http::{
    Params, Path, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::pagination::{NaturalOrderPageQuery, Page, PageRequest};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};

use crate::api::{Address, AddressInput, AdministrativeUnit, UnitMapping};
use crate::mapping::MappingFilter;
use crate::service::AddressService;

pub(crate) fn routes(service: Arc<AddressService>) -> Routes {
    routes![
        list_provinces,
        list_communes,
        search_units,
        get_unit,
        list_unit_mappings,
        validate_address
    ]
    .with_state(service)
}

/// Dữ liệu công khai giữ trong cache tối đa một ngày.
const CACHE_SECONDS: u32 = 86_400;

// `Cache-Control` của dữ liệu công khai. `as_of` mặc định (hôm nay) đổi nghĩa lúc 00:00 giờ Việt Nam, nên cache không
// được giữ qua mốc đó: không thì ngày một bộ mới có hiệu lực, client vẫn dùng bản cũ mà không hỏi lại máy chủ.
fn max_age(as_of_given: bool, now: Timestamp) -> u32 {
    if as_of_given {
        return CACHE_SECONDS;
    }
    let local = crate::service::seconds_into_vietnam_day(now);
    // Sàn một phút để request sát nửa đêm không nhận `max-age=0`; đổi lại có thể giữ dữ liệu của hôm qua tối đa một
    // phút sau nửa đêm (chấp nhận).
    u32::try_from(86_400 - local).map_or(CACHE_SECONDS, |left| left.clamp(60, CACHE_SECONDS))
}

// Phiên bản bộ dữ liệu của `country` đang hiệu lực ngày `as_of`, cho `ETag`. Đọc TRƯỚC dữ liệu: bộ đính chính nhập
// giữa hai lần đọc thì client nhận dữ liệu mới kèm `ETag` cũ (lần sau gặp 200), không bao giờ dữ liệu cũ kèm `ETag` mới
// (sẽ nhận 304 mãi).
async fn version(
    service: &AddressService,
    country: &str,
    as_of: &str,
) -> Result<Option<String>, Error> {
    service.version(&service.country(country)?, as_of).await
}

// Chốt `as_of` (mặc định hôm nay theo giờ Việt Nam) một lần cho cả truy vấn lẫn `ETag`: tính hai lần thì request
// qua nửa đêm có thể trả dữ liệu của hôm qua kèm `ETag` của hôm nay.
fn resolve(raw: Option<&str>, now: Timestamp) -> Result<String, Error> {
    crate::service::as_of_date_at(raw, now)
}

fn default_country() -> String {
    "VN".to_owned()
}

#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct ListQuery {
    /// ISO country code; only `VN` for now. Defaults to `VN`.
    #[serde(default = "default_country")]
    #[param(example = "VN")]
    country: String,
    /// The list in force on this day (`YYYY-MM-DD`); defaults to today.
    #[param(example = "2025-07-01")]
    as_of: Option<String>,
}

/// List the provinces.
///
/// No sign-in needed. In code order (the order of the official list) unless `order=desc`; paged
/// with `limit` / `cursor`. Cached for a day (until midnight in Vietnam when `as_of` is omitted); the `ETag` is the
/// version of the list in force on `as_of` combined with the latest imported list, so it changes when a new list is
/// imported and again when a list takes effect.
#[endpoint(
    get,
    path = "/provinces",
    public,
    security((), ("bearer" = [])),
    params(ListQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the provinces in force, in code order.", body = Page<AdministrativeUnit>),
        (status = 304, description = "Not changed since the `ETag` sent in `If-None-Match`."),
        (status = 422, description = "No list for this country (`address.country_unsupported`), `as_of` is not a date, or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_provinces(
    State(service): State<Arc<AddressService>>,
    Query(query): Query<ListQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<PublicCache<Page<AdministrativeUnit>>, Error> {
    let page = PageRequest::try_from(page)?;
    let now = Timestamp::now();
    let as_of = resolve(query.as_of.as_deref(), now)?;
    let etag = version(&service, &query.country, &as_of).await?;
    let units = service.provinces(&query.country, Some(&as_of), &page).await?;
    Ok(PublicCache::new(units, max_age(query.as_of.is_some(), now)).with_etag(etag))
}

/// List the communes, wards and special zones of a province.
///
/// No sign-in needed. In code order unless `order=desc`; paged with `limit` / `cursor`; cached like
/// the provinces.
#[endpoint(
    get,
    path = "/provinces/{code}/communes",
    public,
    security((), ("bearer" = [])),
    params(("code" = String, Path, description = "Code of the province, e.g. `01`."), ListQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of the communes in force, in code order.", body = Page<AdministrativeUnit>),
        (status = 304, description = "Not changed since the `ETag` sent in `If-None-Match`."),
        (status = 404, description = "No province with this code; code `address.unit_not_found`.", body = Problem),
        (status = 422, description = "No list for this country, `as_of` is not a date, or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_communes(
    State(service): State<Arc<AddressService>>,
    Path(code): Path<String>,
    Query(query): Query<ListQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<PublicCache<Page<AdministrativeUnit>>, Error> {
    let page = PageRequest::try_from(page)?;
    let now = Timestamp::now();
    let as_of = resolve(query.as_of.as_deref(), now)?;
    let etag = version(&service, &query.country, &as_of).await?;
    let units = service.communes(&query.country, &code, Some(&as_of), &page).await?;
    Ok(PublicCache::new(units, max_age(query.as_of.is_some(), now)).with_etag(etag))
}

#[derive(Debug, Deserialize, Validate, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct SearchQuery {
    /// ISO country code; only `VN` for now. Defaults to `VN`.
    #[serde(default = "default_country")]
    #[param(example = "VN")]
    country: String,
    /// Part of the name, with or without accents (`ha noi` also finds the accented name).
    #[validate(length(max = 100))]
    q: Option<String>,
    /// Only units of this province (and the province itself).
    province: Option<String>,
    /// `1`: provinces; `2`: communes.
    #[param(minimum = 1, maximum = 2)]
    level: Option<i32>,
    /// Search the units in force on this day (`YYYY-MM-DD`); defaults to today in Vietnam.
    #[param(example = "2025-07-01")]
    as_of: Option<String>,
}

/// Search administrative units by name.
///
/// No sign-in needed. Units in force on `as_of` (default: today in Vietnam), in code order unless
/// `order=desc`; paged with `limit` / `cursor`.
#[endpoint(
    get,
    path = "/units",
    public,
    operation_id = "search_administrative_units",
    security((), ("bearer" = [])),
    params(SearchQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of units in force, in code order.", body = Page<AdministrativeUnit>),
        (status = 422, description = "A parameter is invalid (`as_of` is not a date, a paging parameter is invalid); see `errors`.", body = Problem),
    )
)]
async fn search_units(
    State(service): State<Arc<AddressService>>,
    Query(search): Query<SearchQuery>,
    Query(query): Query<NaturalOrderPageQuery>,
) -> Result<Page<AdministrativeUnit>, Error> {
    search.check()?;
    let page = PageRequest::try_from(query)?;
    service
        .search(
            &search.country,
            search.q.as_deref(),
            search.province.as_deref(),
            search.level,
            search.as_of.as_deref(),
            &page,
        )
        .await
}

/// An administrative unit with the unit above it.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct AdministrativeUnitDetail {
    #[serde(flatten)]
    pub(crate) unit: AdministrativeUnit,
    /// The province, for a commune.
    pub(crate) parent: Option<AdministrativeUnit>,
}

#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct UnitQuery {
    /// ISO country code; only `VN` for now. Defaults to `VN`.
    #[serde(default = "default_country")]
    #[param(example = "VN")]
    country: String,
    /// The unit in force on this day (`YYYY-MM-DD`); defaults to today in Vietnam.
    #[param(example = "2025-07-01")]
    as_of: Option<String>,
}

/// Get an administrative unit by code.
///
/// No sign-in needed. The unit in force on `as_of` (default: today in Vietnam).
#[endpoint(
    get,
    path = "/units/{code}",
    public,
    operation_id = "get_administrative_unit",
    security((), ("bearer" = [])),
    params(("code" = String, Path, description = "Code of the unit."), UnitQuery),
    responses(
        (status = 200, description = "The unit and the unit above it.", body = Data<AdministrativeUnitDetail>),
        (status = 304, description = "Not changed since the `ETag` sent in `If-None-Match`."),
        (status = 404, description = "No unit in force with this code; code `address.unit_not_found`.", body = Problem),
        (status = 422, description = "`as_of` is not a date, or no list for this country; see `errors`.", body = Problem),
    )
)]
async fn get_unit(
    State(service): State<Arc<AddressService>>,
    Path(code): Path<String>,
    Query(query): Query<UnitQuery>,
) -> Result<PublicCache<Data<AdministrativeUnitDetail>>, Error> {
    let now = Timestamp::now();
    let as_of = resolve(query.as_of.as_deref(), now)?;
    let etag = version(&service, &query.country, &as_of).await?;
    let (unit, parent) = service.get(&query.country, &code, Some(&as_of)).await?;
    let body = Data { data: AdministrativeUnitDetail { unit, parent } };
    Ok(PublicCache::new(body, max_age(query.as_of.is_some(), now)).with_etag(etag))
}

#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct MappingQuery {
    /// ISO country code; only `VN` for now. Defaults to `VN`.
    #[serde(default = "default_country")]
    #[param(example = "VN")]
    country: String,
    /// Code of the old province (2 digits), from before 2025-07-01.
    #[param(example = "01")]
    old_province: Option<String>,
    /// Code of the old district (3 digits). Districts no longer exist.
    #[param(example = "001")]
    old_district: Option<String>,
    /// Code of the old commune (5 digits).
    #[param(example = "00004")]
    old_commune: Option<String>,
    /// Code of a unit in force from 2025-07-01: the old units that went into it.
    #[param(example = "00004")]
    new_commune: Option<String>,
}

impl From<MappingQuery> for MappingFilter {
    fn from(query: MappingQuery) -> Self {
        let clean = |code: Option<String>| {
            code.map(|code| code.trim().to_owned()).filter(|code| !code.is_empty())
        };
        MappingFilter {
            old_province: clean(query.old_province),
            old_district: clean(query.old_district),
            old_commune: clean(query.old_commune),
            new_commune: clean(query.new_commune),
        }
    }
}

/// Convert old administrative units to the new ones.
///
/// No sign-in needed. Maps a province, district or commune from before 2025-07-01 to the units in force from
/// that day, from the statistics office's conversion table. One item per (old, new) pair: an old commune split
/// over several new ones, or several old communes merged into one, gives several items (`portion` tells whether the
/// whole old unit or only a part went to the new one). Give one or more filters; none lists the whole table. In
/// the order of the source file; paged with `limit` / `cursor`. Cached for a day.
#[endpoint(
    get,
    path = "/unit-mappings",
    public,
    security((), ("bearer" = [])),
    params(MappingQuery, NaturalOrderPageQuery),
    responses(
        (status = 200, description = "One page of (old unit, new unit) pairs.", body = Page<UnitMapping>),
        (status = 304, description = "Not changed since the `ETag` sent in `If-None-Match`."),
        (status = 404, description = "No old unit matches the codes; code `address.mapping_not_found`.", body = Problem),
        (status = 422, description = "No list for this country, or a paging parameter is invalid; see `errors`.", body = Problem),
    )
)]
async fn list_unit_mappings(
    State(service): State<Arc<AddressService>>,
    Query(query): Query<MappingQuery>,
    Query(page): Query<NaturalOrderPageQuery>,
) -> Result<PublicCache<Page<UnitMapping>>, Error> {
    let page = PageRequest::try_from(page)?;
    let country = service.country(&query.country)?;
    // Trước dữ liệu, như `version` ở trên.
    let version = service.mapping_version(&country).await?;
    let found = service.mappings(&country, &query.into(), &page).await?;
    Ok(PublicCache::new(found, CACHE_SECONDS).with_etag(version))
}

#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct AsOfQuery {
    /// Check the address against the units in force on this day (`YYYY-MM-DD`); defaults to today in
    /// Vietnam.
    #[param(example = "2025-07-01")]
    as_of: Option<String>,
}

/// An address to check.
#[derive(Debug, Deserialize, Validate, Schema)]
pub(crate) struct ValidateRequest {
    #[serde(flatten)]
    address: AddressInput,
}

/// Check an address and fill in the names.
///
/// No sign-in needed. The commune must be in force on `as_of` (default: today in Vietnam) and belong to
/// the province.
#[endpoint(
    post,
    path = "/validate",
    public,
    security((), ("bearer" = [])),
    params(AsOfQuery),
    request_body = AddressInput,
    responses(
        (status = 200, description = "The address with the names of its units.", body = Data<Address>),
        (status = 422, description = "The country is not supported, `as_of` is not a date, a unit does not exist, or the commune is not in the province (`address.commune_not_in_province`); see `errors`.", body = Problem),
        (status = 503, description = "The list of administrative units cannot be read right now (`address.unavailable`); retry after `Retry-After` seconds.", body = Problem),
    )
)]
async fn validate_address(
    State(service): State<Arc<AddressService>>,
    Query(query): Query<AsOfQuery>,
    ValidJson(input): ValidJson<ValidateRequest>,
) -> Result<Data<Address>, Error> {
    let data = service
        .check(input.address, "", query.as_of.as_deref())
        .await?
        .map_err(Error::validation)?;
    Ok(Data { data })
}
