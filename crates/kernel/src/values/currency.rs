//! Currencies under ISO 4217: a three-letter code and its number of decimal places.
//!
//! The data rule: money is stored as an integer number of the currency's **smallest units** (`i64`: cents
//! of USD, dong of VND) plus a currency code — never `f32`/`f64` or a decimal database type. In the database
//! that is two columns, `<name>_minor` (`BIGINT`) and `<name>_currency` (a 3-character string), the same on
//! SQLite and Postgres. Arithmetic on amounts belongs to the module that owns them; the kernel only knows
//! which codes exist and how many decimal places each has ([`Currency::minor_units`]), for validating input
//! and for formatting (`money` filter of templates).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use utoipa::openapi::RefOr;
use utoipa::openapi::schema::{ObjectBuilder, Schema, Type};
use utoipa::{PartialSchema, ToSchema};

use crate::error::{Error, ErrorKind};

/// A currency under ISO 4217: a three-letter code and its number of decimal places.
///
/// Accepts only codes currently in circulation that have a minor unit (the [`CURRENCIES`] table); precious
/// metal codes, fund codes with no decimal places (`XAU`, `XDR`, ...) and
/// withdrawn codes are refused.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Currency {
    // `&'static str`: trỏ thẳng vào bảng viết sẵn trong binary, nên `Currency` là `Copy` và
    // không cấp phát bộ nhớ.
    code: &'static str,
    minor_units: u8,
}

impl Currency {
    /// US dollar (2 decimal places).
    pub const USD: Currency = Currency { code: "USD", minor_units: 2 };
    /// Euro (2 decimal places).
    pub const EUR: Currency = Currency { code: "EUR", minor_units: 2 };
    /// Vietnamese dong (0 decimal places).
    pub const VND: Currency = Currency { code: "VND", minor_units: 0 };
    /// Japanese yen (0 decimal places).
    pub const JPY: Currency = Currency { code: "JPY", minor_units: 0 };

    /// Looks up an ISO 4217 code (`"USD"`, `"vnd"`; case-insensitive). A code not in the table
    /// returns the error `currency_unknown`.
    pub fn parse(code: &str) -> Result<Currency, Error> {
        let upper = code.trim().to_ascii_uppercase();
        CURRENCIES
            .iter()
            .find(|(known, _)| *known == upper)
            .map(|&(code, minor_units)| Currency { code, minor_units })
            .ok_or_else(|| currency_unknown(code))
    }

    /// Three-letter uppercase code, e.g. `"USD"`.
    pub fn code(self) -> &'static str {
        self.code
    }

    /// Number of decimal places: 2 for USD (1 USD = 100 cents), 0 for VND, 3 for KWD.
    pub fn minor_units(self) -> u8 {
        self.minor_units
    }
}

impl fmt::Debug for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code)
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code)
    }
}

impl FromStr for Currency {
    type Err = Error;

    fn from_str(code: &str) -> Result<Self, Self::Err> {
        Currency::parse(code)
    }
}

impl Serialize for Currency {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.code)
    }
}

impl<'de> Deserialize<'de> for Currency {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let code = String::deserialize(deserializer)?;
        Currency::parse(&code).map_err(|error| serde::de::Error::custom(error.message()))
    }
}

// Tài liệu OpenAPI viết tay: derive của utoipa chỉ tả được struct theo từng trường, còn
// `Currency` đi trên dây là một chuỗi.
impl PartialSchema for Currency {
    fn schema() -> RefOr<Schema> {
        ObjectBuilder::new()
            .schema_type(Type::String)
            .description(Some(
                "ISO 4217 currency code in upper case, e.g. `USD`, `EUR`, `VND`. Only codes in \
                 circulation that have minor units are accepted.",
            ))
            .pattern(Some("^[A-Z]{3}$"))
            .examples(["USD"])
            .into()
    }
}

impl ToSchema for Currency {}

fn currency_unknown(code: &str) -> Error {
    let shown: String = code.chars().take(8).collect();
    Error::new(
        ErrorKind::Validation,
        "currency_unknown",
        "`{code}` is not an ISO 4217 currency code in circulation; use a three-letter code such \
         as `USD`, `EUR` or `VND`.",
    )
    .with_param("code", shown)
}

/// ISO 4217 codes currently in circulation and their number of decimal places (table A.1 of ISO 4217,
/// including fund codes with a minor unit such as `CLF`, `UYW`). Not included: precious metals and codes with
/// no minor unit (`XAU`, `XAG`, `XDR`, `XSU`, `XUA`, ...), test codes (`XTS`, `XXX`) and withdrawn codes
/// (`HRK`, `ZWL`, `SLL`, `ANG`, ...). Add a code when ISO publishes an amendment.
// Viết bảy mã một dòng cho dễ dò; rustfmt sẽ tách mỗi mã một dòng (gần 200 dòng).
#[rustfmt::skip]
pub const CURRENCIES: &[(&str, u8)] = &[
    ("AED", 2), ("AFN", 2), ("ALL", 2), ("AMD", 2), ("AOA", 2), ("ARS", 2), ("AUD", 2),
    ("AWG", 2), ("AZN", 2), ("BAM", 2), ("BBD", 2), ("BDT", 2), ("BGN", 2), ("BHD", 3),
    ("BIF", 0), ("BMD", 2), ("BND", 2), ("BOB", 2), ("BOV", 2), ("BRL", 2), ("BSD", 2),
    ("BTN", 2), ("BWP", 2), ("BYN", 2), ("BZD", 2), ("CAD", 2), ("CDF", 2), ("CHE", 2),
    ("CHF", 2), ("CHW", 2), ("CLF", 4), ("CLP", 0), ("CNY", 2), ("COP", 2), ("COU", 2),
    ("CRC", 2), ("CUP", 2), ("CVE", 2), ("CZK", 2), ("DJF", 0), ("DKK", 2), ("DOP", 2),
    ("DZD", 2), ("EGP", 2), ("ERN", 2), ("ETB", 2), ("EUR", 2), ("FJD", 2), ("FKP", 2),
    ("GBP", 2), ("GEL", 2), ("GHS", 2), ("GIP", 2), ("GMD", 2), ("GNF", 0), ("GTQ", 2),
    ("GYD", 2), ("HKD", 2), ("HNL", 2), ("HTG", 2), ("HUF", 2), ("IDR", 2), ("ILS", 2),
    ("INR", 2), ("IQD", 3), ("IRR", 2), ("ISK", 0), ("JMD", 2), ("JOD", 3), ("JPY", 0),
    ("KES", 2), ("KGS", 2), ("KHR", 2), ("KMF", 0), ("KPW", 2), ("KRW", 0), ("KWD", 3),
    ("KYD", 2), ("KZT", 2), ("LAK", 2), ("LBP", 2), ("LKR", 2), ("LRD", 2), ("LSL", 2),
    ("LYD", 3), ("MAD", 2), ("MDL", 2), ("MGA", 2), ("MKD", 2), ("MMK", 2), ("MNT", 2),
    ("MOP", 2), ("MRU", 2), ("MUR", 2), ("MVR", 2), ("MWK", 2), ("MXN", 2), ("MXV", 2),
    ("MYR", 2), ("MZN", 2), ("NAD", 2), ("NGN", 2), ("NIO", 2), ("NOK", 2), ("NPR", 2),
    ("NZD", 2), ("OMR", 3), ("PAB", 2), ("PEN", 2), ("PGK", 2), ("PHP", 2), ("PKR", 2),
    ("PLN", 2), ("PYG", 0), ("QAR", 2), ("RON", 2), ("RSD", 2), ("RUB", 2), ("RWF", 0),
    ("SAR", 2), ("SBD", 2), ("SCR", 2), ("SDG", 2), ("SEK", 2), ("SGD", 2), ("SHP", 2),
    ("SLE", 2), ("SOS", 2), ("SRD", 2), ("SSP", 2), ("STN", 2), ("SVC", 2), ("SYP", 2),
    ("SZL", 2), ("THB", 2), ("TJS", 2), ("TMT", 2), ("TND", 3), ("TOP", 2), ("TRY", 2),
    ("TTD", 2), ("TWD", 2), ("TZS", 2), ("UAH", 2), ("UGX", 0), ("USD", 2), ("USN", 2),
    ("UYI", 0), ("UYU", 2), ("UYW", 4), ("UZS", 2), ("VED", 2), ("VES", 2), ("VND", 0),
    ("VUV", 0), ("WST", 2), ("XAF", 0), ("XCD", 2), ("XCG", 2), ("XOF", 0), ("XPF", 0),
    ("YER", 2), ("ZAR", 2), ("ZMW", 2), ("ZWG", 2),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hien_thi_ma() {
        assert_eq!(format!("{:?}", Currency::VND), "VND");
        assert_eq!(Currency::USD.to_string(), "USD");
    }

    #[test]
    fn bang_ma_dung_va_khong_trung() {
        let mut codes: Vec<&str> = CURRENCIES.iter().map(|(code, _)| *code).collect();
        assert!(codes.windows(2).all(|pair| pair[0] < pair[1]), "bảng phải sắp theo mã");
        codes.dedup();
        assert_eq!(codes.len(), CURRENCIES.len());
        for (code, units) in CURRENCIES {
            assert!(code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase()), "{code}");
            assert!(*units <= 4, "{code}");
        }
        for constant in [Currency::USD, Currency::EUR, Currency::VND, Currency::JPY] {
            assert_eq!(Currency::parse(constant.code()).unwrap(), constant);
        }
    }

    #[test]
    fn tra_ma_tien_te() {
        assert_eq!(Currency::parse("usd").unwrap(), Currency::USD);
        assert_eq!(Currency::parse("KWD").unwrap().minor_units(), 3);
        assert_eq!(Currency::parse("VND").unwrap().minor_units(), 0);
        for bad in ["", "US", "USDX", "XAU", "XXX", "HRK", "123"] {
            assert_eq!(Currency::parse(bad).unwrap_err().code(), "currency_unknown", "{bad}");
        }
    }

    #[test]
    fn json_va_tai_lieu_openapi() {
        assert_eq!(serde_json::to_value(Currency::VND).unwrap(), "VND");
        let parsed: Currency = serde_json::from_value(serde_json::json!("eur")).unwrap();
        assert_eq!(parsed, Currency::EUR);
        assert!(serde_json::from_value::<Currency>(serde_json::json!("XAU")).is_err());
        let currency = serde_json::to_value(Currency::schema()).unwrap();
        assert_eq!(currency["type"], "string");
        assert_eq!(currency["pattern"], "^[A-Z]{3}$");
    }
}
