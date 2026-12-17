//! Tool MCP của `address`: cùng service với REST, đều chỉ đọc.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, Validate};
use autoxide_kernel::mcp::Tool;
use autoxide_kernel::pagination::{NaturalOrderPageQuery, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use serde::Deserialize;

use crate::api::AddressInput;
use crate::http::AdministrativeUnitDetail;
use crate::mapping::MappingFilter;
use crate::service::AddressService;

fn vn() -> String {
    "VN".to_owned()
}

/// Which provinces.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProvincesInput {
    /// ISO country code; only `VN` for now. Defaults to `VN`.
    #[serde(default = "vn")]
    country: String,
    /// The list in force on this day (`YYYY-MM-DD`); defaults to today.
    as_of: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (code order, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// The communes of a province.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CommunesInput {
    #[serde(default = "vn")]
    /// ISO 3166-1 alpha-2 country code, e.g. `VN`.
    country: String,
    /// Code of the province, e.g. `01`.
    province: String,
    /// Date the administrative divisions are valid on, `YYYY-MM-DD`. Defaults to today.
    as_of: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (code order, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

// Cùng kiểu tham số trang với REST (`NaturalOrderPageQuery`, mặc định `asc`), nên kiểm và lỗi giống hệt.
fn natural_page(
    limit: Option<u32>,
    cursor: Option<String>,
    order: Option<String>,
    count: Option<bool>,
) -> Result<PageRequest, Error> {
    PageRequest::try_from(
        NaturalOrderPageQuery::new(limit.map(|limit| limit.to_string()), cursor, order)
            .with_count(count.unwrap_or(false)),
    )
}

/// A search by name.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SearchInput {
    #[serde(default = "vn")]
    /// ISO 3166-1 alpha-2 country code, e.g. `VN`.
    country: String,
    /// Part of the name, with or without accents.
    #[validate(length(max = 100))]
    q: Option<String>,
    /// Only units of this province.
    province: Option<String>,
    /// `1`: provinces; `2`: communes.
    level: Option<i32>,
    /// Search the units in force on this day (`YYYY-MM-DD`); defaults to today in Vietnam.
    as_of: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (code order, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// Which old units to convert.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MappingsInput {
    #[serde(default = "vn")]
    /// ISO 3166-1 alpha-2 country code, e.g. `VN`.
    country: String,
    /// Code of the old province (2 digits), from before 2025-07-01.
    old_province: Option<String>,
    /// Code of the old district (3 digits).
    old_district: Option<String>,
    /// Code of the old commune (5 digits).
    old_commune: Option<String>,
    /// Code of a unit in force from 2025-07-01: the old units that went into it.
    new_commune: Option<String>,
    /// Maximum number of items to return, 1 to 200. Defaults to 50.
    limit: Option<u32>,
    /// The `next_cursor` of the previous page.
    cursor: Option<String>,
    /// `asc` (the order of the source file, the default) or `desc`.
    order: Option<String>,
    /// `true` to also get `pagination.total` (the number of matching items) on the first page.
    count: Option<bool>,
}

/// An address to check.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ValidateInput {
    #[serde(default = "vn")]
    /// ISO 3166-1 alpha-2 country code, e.g. `VN`.
    country: String,
    /// Code of the province, e.g. `01`.
    province_code: String,
    /// Code of the commune, ward or special zone; must belong to the province.
    commune_code: String,
    /// House number, street, village…
    line: String,
    /// Check against the units in force on this day (`YYYY-MM-DD`); defaults to today in Vietnam.
    as_of: Option<String>,
}

/// One administrative unit.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct GetInput {
    #[serde(default = "vn")]
    /// ISO 3166-1 alpha-2 country code, e.g. `VN`.
    country: String,
    /// Code of the unit, e.g. `01` (province) or `00004` (commune).
    code: String,
    /// The unit in force on this day (`YYYY-MM-DD`); defaults to today in Vietnam.
    as_of: Option<String>,
}

pub(crate) fn all(service: &Arc<AddressService>) -> Vec<Tool> {
    let (provinces, communes, search, get, validate, mappings) = (
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
        service.clone(),
    );
    vec![
        Tool::new(
            "list_provinces",
            "List the provinces of a country (Vietnam), in the order of the official list. \
             Follow `pagination.next_cursor` for more.",
            move |_: TenantContext, _: Principal, input: ProvincesInput| {
                let service = provinces.clone();
                async move {
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    service.provinces(&input.country, input.as_of.as_deref(), &page).await
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "list_communes",
            "List the communes, wards and special zones of a province, in code order. Follow \
             `pagination.next_cursor` for more.",
            move |_: TenantContext, _: Principal, input: CommunesInput| {
                let service = communes.clone();
                async move {
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    service
                        .communes(&input.country, &input.province, input.as_of.as_deref(), &page)
                        .await
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "search_units",
            "Search administrative units by name, with or without accents (`ha noi` also finds the accented \
             name), in code order. Follow `pagination.next_cursor` for more.",
            move |_: TenantContext, _: Principal, input: SearchInput| {
                let service = search.clone();
                async move {
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    service
                        .search(
                            &input.country,
                            input.q.as_deref(),
                            input.province.as_deref(),
                            input.level,
                            input.as_of.as_deref(),
                            &page,
                        )
                        .await
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "get_unit",
            "Get an administrative unit by code, with the province above it for a commune.",
            move |_: TenantContext, _: Principal, input: GetInput| {
                let service = get.clone();
                async move {
                    let (unit, parent) =
                        service.get(&input.country, &input.code, input.as_of.as_deref()).await?;
                    Ok(AdministrativeUnitDetail { unit, parent })
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "list_unit_mappings",
            "Convert old administrative units (province, district, commune from before 2025-07-01) to the \
             units in force from that day. One item per (old, new) pair: an old commune split over several \
             new ones, or several merged into one, gives several items; `portion` is `whole` or `partial`. \
             Give at least one code filter. Follow `pagination.next_cursor` for more.",
            move |_: TenantContext, _: Principal, input: MappingsInput| {
                let service = mappings.clone();
                async move {
                    let page = natural_page(input.limit, input.cursor, input.order, input.count)?;
                    let filter = MappingFilter {
                        old_province: input.old_province,
                        old_district: input.old_district,
                        old_commune: input.old_commune,
                        new_commune: input.new_commune,
                    };
                    service.mappings(&input.country, &filter, &page).await
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
        Tool::new(
            "validate_address",
            "Check an address (the commune must belong to the province) and fill in the names of \
             its units.",
            move |_: TenantContext, _: Principal, input: ValidateInput| {
                let service = validate.clone();
                async move {
                    let as_of = input.as_of;
                    let input = AddressInput::new(input.country, input.province_code, input.commune_code, input.line);
                    // Trả thẳng `Address` (cùng kiểu REST trả trong `Data<Address>`); tool tự bọc `data` một lớp.
                    service.check(input, "", as_of.as_deref()).await?.map_err(Error::validation)
                }
            },
        )
        .for_any_signed_in()
        .read_only(),
    ]
}
