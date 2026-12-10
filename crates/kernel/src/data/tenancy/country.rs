//! Country codes (ISO 3166-1 alpha-2) that tenant settings record, e.g. the country of a tenant's own mail server
//! or file storage, shown in the register of data processors and transfers abroad.

use crate::error::{Error, FieldError};

/// Normalizes a country code: two letters → uppercase; a wrong form → a validation error on field `field`.
pub fn parse_country(raw: &str, field: &str) -> Result<String, Error> {
    let code = raw.trim().to_ascii_uppercase();
    if code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_uppercase()) {
        Ok(code)
    } else {
        Err(Error::validation(vec![FieldError::new(
            field,
            "invalid",
            "must be a two-letter ISO 3166-1 country code, e.g. `VN`",
        )]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ma_nuoc_chuan_hoa() {
        assert_eq!(parse_country(" vn ", "x").unwrap(), "VN");
        assert!(parse_country("VNM", "x").is_err());
        assert!(parse_country("V1", "x").is_err());
    }
}
