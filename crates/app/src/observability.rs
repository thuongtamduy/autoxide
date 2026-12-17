//! Bật log và xuất OpenTelemetry (trace, và metrics / log nếu bật) cho tiến trình. Mọi lệnh chạm tới hệ thống gọi [`init`]
//! ngay sau khi đọc cấu hình, TRƯỚC khi vào runtime tokio.

use autoxide_host::logging;
use autoxide_host::telemetry::OtlpExport;
use autoxide_kernel::unstable::config::Config;

/// Tay nắm của phần observability đang chạy. Gọi [`shutdown`](Self::shutdown) trước
/// khi tiến trình thoát (sau khi runtime tokio đã dừng).
pub struct Observability {
    otlp_export: Option<OtlpExport>,
}

/// Bật xuất OpenTelemetry (nếu được cấu hình) rồi bật log. Gọi một lần, ngoài runtime tokio.
pub fn init(config: &Config) -> Result<Observability, String> {
    // UUIDv7 mới mỗi lần chạy: nhiều tiến trình (pod, lần khởi động lại) của một dịch vụ không dùng chung chuỗi số đo.
    let instance_id = uuid::Uuid::now_v7().to_string();
    let (layers, otlp_export) =
        match OtlpExport::start(&config.trace, &instance_id).map_err(|error| error.to_string())? {
            Some((layers, export)) => (layers, Some(export)),
            None => (Vec::new(), None),
        };
    logging::init(&config.log, layers).map_err(|error| error.to_string())?;
    Ok(Observability { otlp_export })
}

impl Observability {
    /// Đẩy nốt trace, metrics, log còn trong hàng đợi. Lỗi ở đây không làm lệnh thất bại:
    /// việc chính đã xong, chỉ ghi lại để người vận hành biết.
    pub fn shutdown(self) {
        if let Some(export) = self.otlp_export
            && let Err(error) = export.shutdown()
        {
            eprintln!("autoxide: {error}");
        }
    }
}
