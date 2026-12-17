//! A shared fake administrative catalog for other modules' tests (feature `testing`, declared only in
//! `[dev-dependencies]`).
//!
//! Keeps a few provinces and communes in memory; `validate` returns errors like the real `address` module
//! (`address.commune_not_in_province`, `address.unit_expired`, prefixed with `field`). It ignores `as_of` and the effective
//! dates in `provinces` / `communes` (returns every in-force unit declared).
//!
//! ```ignore
//! let units = Arc::new(FakeAdministrativeUnits::sample());
//! let app = TestApp::builder(test).provide::<dyn AdministrativeUnits>(units)…;
//! ```

use autoxide_kernel::error::{Error, FieldError};

use super::{Address, AddressInput, AdministrativeUnit, AdministrativeUnits, UnitMapping};

/// A fake administrative catalog. Publish it with
/// `TestApp::builder(…).provide::<dyn AdministrativeUnits>(Arc::new(units))`.
#[derive(Debug, Clone, Default)]
pub struct FakeAdministrativeUnits {
    provinces: Vec<AdministrativeUnit>,
    communes: Vec<AdministrativeUnit>,
}

fn unit(code: &str, name: &str, kind: &str, parent: Option<&str>) -> AdministrativeUnit {
    AdministrativeUnit {
        code: code.to_owned(),
        name: name.to_owned(),
        kind: kind.to_owned(),
        level: if parent.is_some() { 2 } else { 1 },
        parent_code: parent.map(str::to_owned),
        valid_from: "2025-07-01".to_owned(),
        valid_to: None,
    }
}

impl FakeAdministrativeUnits {
    /// Empty catalog: every address is invalid.
    pub fn new() -> Self {
        FakeAdministrativeUnits::default()
    }

    /// Sample used in the core's tests: province 01 (Thanh pho Ha Noi) has commune 00004 (Phuong Ba Dinh) and
    /// commune 00001, which is no longer in force; province 79 (Thanh pho Ho Chi Minh) has commune 26734
    /// (Phuong Sai Gon).
    pub fn sample() -> Self {
        FakeAdministrativeUnits::new()
            .province("01", "Thanh pho Ha Noi")
            .commune("00004", "Phuong Ba Dinh", "01")
            .expired_commune("00001", "Phuong Phuc Xa", "01")
            .province("79", "Thanh pho Ho Chi Minh")
            .commune("26734", "Phuong Sai Gon", "79")
    }

    /// Adds province `code`.
    #[must_use]
    pub fn province(mut self, code: &str, name: &str) -> Self {
        self.provinces.push(unit(code, name, "province", None));
        self
    }

    /// Adds commune `code` belonging to province `province`.
    #[must_use]
    pub fn commune(mut self, code: &str, name: &str, province: &str) -> Self {
        self.communes.push(unit(code, name, "commune", Some(province)));
        self
    }

    /// Adds a commune that is no longer in force (merged away): `validate` returns `address.unit_expired`.
    #[must_use]
    pub fn expired_commune(mut self, code: &str, name: &str, province: &str) -> Self {
        let mut commune = unit(code, name, "commune", Some(province));
        commune.valid_from = "2008-08-01".to_owned();
        commune.valid_to = Some("2025-07-01".to_owned());
        self.communes.push(commune);
        self
    }
}

#[autoxide_kernel::async_trait]
impl AdministrativeUnits for FakeAdministrativeUnits {
    async fn provinces(&self, _: &str, _: Option<&str>) -> Result<Vec<AdministrativeUnit>, Error> {
        Ok(self.provinces.clone())
    }

    async fn communes(
        &self,
        _: &str,
        province: &str,
        _: Option<&str>,
    ) -> Result<Vec<AdministrativeUnit>, Error> {
        if !self.provinces.iter().any(|unit| unit.code == province) {
            return Err(Error::not_found(
                "address.unit_not_found",
                "No administrative unit has this code.",
            ));
        }
        Ok(self
            .communes
            .iter()
            .filter(|unit| unit.parent_code.as_deref() == Some(province) && unit.valid_to.is_none())
            .cloned()
            .collect())
    }

    /// The fake has no conversion table: every old commune is `address.mapping_not_found`.
    async fn replacements(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<Vec<UnitMapping>, Error> {
        Err(Error::not_found(
            "address.mapping_not_found",
            "No old administrative unit matches the given codes.",
        ))
    }

    async fn validate(
        &self,
        input: AddressInput,
        field: &str,
        _: Option<&str>,
    ) -> Result<Result<Address, Vec<FieldError>>, Error> {
        let commune = self.communes.iter().find(|unit| unit.code == input.commune_code);
        if let Some(commune) = commune
            && commune.valid_to.is_some()
        {
            return Ok(Err(vec![FieldError::new(
                format!("{field}commune_code"),
                "address.unit_expired",
                "is no longer in force",
            )]));
        }
        let province = self.provinces.iter().find(|unit| unit.code == input.province_code);
        Ok(match (province, commune) {
            (Some(province), Some(commune))
                if commune.parent_code.as_deref() == Some(province.code.as_str()) =>
            {
                Ok(Address {
                    country: input.country,
                    province_code: province.code.clone(),
                    province_name: province.name.clone(),
                    commune_code: commune.code.clone(),
                    commune_name: commune.name.clone(),
                    line: input.line,
                })
            }
            _ => Err(vec![FieldError::new(
                format!("{field}commune_code"),
                "address.commune_not_in_province",
                "commune `{commune}` is not in province `{province}`",
            )]),
        })
    }
}
