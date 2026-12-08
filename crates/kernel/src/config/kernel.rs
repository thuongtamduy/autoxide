//! The kernel configuration (`Config`): every group the kernel reads, read in one pass.

use super::{
    ConfigReader, DatabaseConfig, HttpConfig, Invalid, ProcessConfig, log::LogConfig,
    trace::TraceConfig,
};

/// The kernel configuration. Each roadmap item adds its own group here.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Config {
    pub database: DatabaseConfig,
    pub http: HttpConfig,
    pub log: LogConfig,
    pub trace: TraceConfig,
    pub process: ProcessConfig,
    /// Multi-tenancy (`AUTOXIDE_TENANCY_*`, step 33).
    pub tenancy: crate::tenancy::TenancyConfig,
}

impl Config {
    /// Reads the kernel configuration. Errors are recorded in `reader`; call [`ConfigReader::finish`] after
    /// every part (kernel and modules) has been read. Only the binary and the test kit read it (feature `host`).
    #[autoxide_macros::unstable_pub(feature = "host")]
    pub fn read(reader: &mut ConfigReader) -> Result<Self, Invalid> {
        let database = DatabaseConfig::read(reader);
        let http = HttpConfig::read(reader);
        let log = LogConfig::read(reader);
        let trace = TraceConfig::read(reader);
        let process = ProcessConfig::read(reader);
        let tenancy = crate::tenancy::read_setting(reader);
        Ok(Config {
            database: database?,
            http: http?,
            log: log?,
            trace: trace?,
            process: process?,
            tenancy: tenancy?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::reader::Origin;
    use crate::config::{ConfigSource, DatabaseBackend};

    #[test]
    fn khong_dat_gi_thi_cau_hinh_mac_dinh_hop_le() {
        // Người lạ clone về chạy ngay được: mọi biến đều có mặc định dùng được.
        let source = ConfigSource::default();
        let mut reader = ConfigReader::new(&source);
        let config = Config::read(&mut reader);

        let (config, values) = reader.finish(config).unwrap();

        assert_eq!(config.database.url.backend(), DatabaseBackend::Sqlite);
        assert!(values.iter().all(|value| value.origin != Origin::Configured));
    }
}
