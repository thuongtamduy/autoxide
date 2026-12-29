//! Multi-tenant configuration, prefix `AUTOXIDE_TENANCY_`. The default is `single` mode: someone installing
//! one store has nothing to set.

use crate::config::{ConfigReader, Invalid, Setting, parse_in_range};

use super::{MULTI_TENANT_READY, TenancyMode};

const MODE: Setting = Setting::new(
    "AUTOXIDE_TENANCY_MODE",
    "`single` (one customer: the default, nothing else to set) or `multi` (many customers, told \
     apart by domain, credentials or the `Autoxide-Tenant` header; needs `AUTOXIDE_SECRET_KEY`).",
)
.stable()
.with_default("single");

const CACHE_SECONDS: Setting = Setting::new(
    "AUTOXIDE_TENANCY_CACHE_SECONDS",
    "Seconds a looked-up tenant is cached (1 to 3600) in `multi` mode. Suspending a tenant takes \
     effect on other servers within this time.",
)
.with_default("10");

/// Multi-tenant configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TenancyConfig {
    pub mode: TenancyMode,
    pub cache_seconds: u64,
}

impl Default for TenancyConfig {
    fn default() -> Self {
        TenancyConfig { mode: TenancyMode::Single, cache_seconds: 10 }
    }
}

impl TenancyConfig {
    /// Default configuration in mode `mode` (for testkit and tests, ignoring `MULTI_TENANT_READY`).
    pub fn with_mode(mode: TenancyMode) -> Self {
        TenancyConfig { mode, ..TenancyConfig::default() }
    }
}

/// Reads the multi-tenant configuration (`multi` mode additionally needs `AUTOXIDE_SECRET_KEY`, checked in the `kernel` module).
pub(crate) fn read_setting(reader: &mut ConfigReader<'_>) -> Result<TenancyConfig, Invalid> {
    let mode = reader.get_with(&MODE, |raw| match raw.trim() {
        "single" => Ok(TenancyMode::Single),
        "multi" if MULTI_TENANT_READY => Ok(TenancyMode::Multi),
        "multi" => Err("`multi` is not available yet in this version: not every module keeps \
                        its data per tenant. Use `single`"
            .to_owned()),
        _ => Err("must be `single` or `multi`".to_owned()),
    });
    let cache = reader.get_with(&CACHE_SECONDS, |raw| parse_in_range(raw, 1u64, 3600));
    Ok(TenancyConfig { mode: mode?, cache_seconds: cache? })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ConfigSource;

    fn read(pairs: &[(&str, &str)]) -> Result<TenancyConfig, String> {
        let source = ConfigSource::from_pairs(pairs.iter().copied());
        let mut reader = ConfigReader::new(&source);
        let config = read_setting(&mut reader);
        reader.finish(config).map(|(config, _)| config).map_err(|errors| errors.to_string())
    }

    #[test]
    fn mac_dinh_la_single_khong_can_dat_gi() {
        assert_eq!(read(&[]).unwrap(), TenancyConfig::default());
    }

    #[test]
    fn multi_bi_khoa_khi_chua_san_sang_va_gia_tri_sai_bao_cung_luc() {
        let error =
            read(&[("AUTOXIDE_TENANCY_MODE", "multi"), ("AUTOXIDE_TENANCY_CACHE_SECONDS", "0")])
                .unwrap_err();
        if !MULTI_TENANT_READY {
            assert!(
                error.contains("AUTOXIDE_TENANCY_MODE") && error.contains("not available"),
                "{error}"
            );
        }
        assert!(error.contains("CACHE_SECONDS"), "{error}");
    }
}
