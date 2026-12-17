//! Số đo của chính tiến trình (Prometheus `process_*`) và `autoxide_build_info`, để cảnh báo được rò bộ nhớ, sắp chạm
//! giới hạn file mở (`LimitNOFILE`) và biết bản nào đang chạy khi cập nhật cuốn chiếu.
//!
//! Đọc `/proc/self` (Linux) — vài chục dòng thay cho một thư viện. Nơi không có `/proc` (macOS, Windows) thì chỉ còn
//! `autoxide_build_info` và `process_start_time_seconds`: đọc không được thì bỏ qua số đo đó, không báo lỗi.

use std::time::{SystemTime, UNIX_EPOCH};

/// Số nhịp đồng hồ trong một giây của `/proc/<pid>/stat`: hằng của ABI Linux (`USER_HZ`), không phụ thuộc cấu hình
/// kernel — nên không cần gọi `sysconf` (cần `unsafe`, bị cấm).
const CLOCK_TICKS_PER_SECOND: f64 = 100.0;

/// Ghi số đo không đổi suốt đời tiến trình. Gọi một lần sau khi cài bộ thu.
pub(super) fn describe_once() {
    metrics::describe_gauge!("autoxide_build_info", "Version of the running binary (always 1).");
    metrics::gauge!("autoxide_build_info", "version" => env!("CARGO_PKG_VERSION")).set(1.0);
    metrics::describe_gauge!(
        "process_start_time_seconds",
        metrics::Unit::Seconds,
        "Start time of the process, seconds since the Unix epoch."
    );
    if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) {
        metrics::gauge!("process_start_time_seconds").set(now.as_secs_f64());
    }
    metrics::describe_gauge!(
        "process_resident_memory_bytes",
        metrics::Unit::Bytes,
        "Resident memory (RSS) of the process."
    );
    metrics::describe_gauge!(
        "process_virtual_memory_bytes",
        metrics::Unit::Bytes,
        "Virtual memory of the process."
    );
    // Gauge thay vì counter: bộ đếm của thư viện `metrics` chỉ nhận số nguyên, làm tròn tới giây thì `rate()` trên
    // cửa sổ ngắn nhảy bậc. `rate()` / `increase()` của Prometheus vẫn dùng được trên giá trị tăng đơn điệu này.
    metrics::describe_gauge!(
        "process_cpu_seconds_total",
        metrics::Unit::Seconds,
        "User and system CPU time of the process (monotonic; use rate())."
    );
    metrics::describe_gauge!("process_open_fds", "Open file descriptors of the process.");
    metrics::describe_gauge!(
        "process_max_fds",
        "Soft limit of open file descriptors (LimitNOFILE)."
    );
}

/// Đọc lại số đo đổi theo thời gian; gọi định kỳ cùng việc dọn của bộ thu.
pub(super) fn refresh() {
    let Some(sample) = Sample::read() else {
        return;
    };
    if let Some(bytes) = sample.resident_bytes {
        metrics::gauge!("process_resident_memory_bytes").set(bytes as f64);
    }
    if let Some(bytes) = sample.virtual_bytes {
        metrics::gauge!("process_virtual_memory_bytes").set(bytes as f64);
    }
    if let Some(ticks) = sample.cpu_ticks {
        metrics::gauge!("process_cpu_seconds_total").set(ticks as f64 / CLOCK_TICKS_PER_SECOND);
    }
    if let Some(open) = sample.open_fds {
        metrics::gauge!("process_open_fds").set(open as f64);
    }
    if let Some(max) = sample.max_fds {
        metrics::gauge!("process_max_fds").set(max as f64);
    }
}

/// Những gì đọc được từ `/proc/self`; trường nào không đọc được là `None`.
#[derive(Debug, Default, PartialEq)]
struct Sample {
    resident_bytes: Option<u64>,
    virtual_bytes: Option<u64>,
    cpu_ticks: Option<u64>,
    open_fds: Option<u64>,
    max_fds: Option<u64>,
}

impl Sample {
    fn read() -> Option<Self> {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        let mut sample = Sample::parse_status(&status);
        sample.cpu_ticks =
            std::fs::read_to_string("/proc/self/stat").ok().and_then(|stat| cpu_ticks(&stat));
        sample.open_fds =
            std::fs::read_dir("/proc/self/fd").ok().map(|entries| entries.count() as u64);
        sample.max_fds = std::fs::read_to_string("/proc/self/limits")
            .ok()
            .and_then(|limits| max_open_files(&limits));
        Some(sample)
    }

    /// `VmRSS` và `VmSize` của `/proc/self/status` (đơn vị kB).
    fn parse_status(status: &str) -> Self {
        let kilobytes = |name: &str| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
                .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
                .map(|kb| kb.saturating_mul(1024))
        };
        Sample {
            resident_bytes: kilobytes("VmRSS"),
            virtual_bytes: kilobytes("VmSize"),
            ..Sample::default()
        }
    }
}

/// `utime + stime` (nhịp đồng hồ) từ một dòng `/proc/<pid>/stat`. Tên tiến trình (trường 2) nằm trong ngoặc và có thể
/// chứa khoảng trắng, nên cắt sau dấu `)` cuối cùng; khi đó `utime` là trường thứ 12 và `stime` thứ 13 của phần còn lại.
fn cpu_ticks(stat: &str) -> Option<u64> {
    let after_name = stat.get(stat.rfind(')')? + 1..)?;
    let mut fields = after_name.split_whitespace().skip(11);
    let user: u64 = fields.next()?.parse().ok()?;
    let system: u64 = fields.next()?.parse().ok()?;
    Some(user.saturating_add(system))
}

/// Giới hạn mềm `Max open files` của `/proc/self/limits`; `unlimited` thì không có số để báo.
fn max_open_files(limits: &str) -> Option<u64> {
    let line = limits.lines().find(|line| line.starts_with("Max open files"))?;
    line.strip_prefix("Max open files")?.split_whitespace().next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_vm_rss_va_vm_size_theo_kb() {
        let status = "Name:\tautoxide\nVmSize:\t  204800 kB\nVmRSS:\t   51200 kB\nThreads:\t4\n";
        let sample = Sample::parse_status(status);
        assert_eq!(sample.resident_bytes, Some(51200 * 1024));
        assert_eq!(sample.virtual_bytes, Some(204800 * 1024));
        assert_eq!(Sample::parse_status("Name:\tx\n").resident_bytes, None);
    }

    #[test]
    fn cpu_cong_utime_stime_ke_ca_ten_co_khoang_trang_va_ngoac() {
        // pid (comm) state ppid pgrp session tty tpgid flags minflt cminflt majflt cmajflt utime stime …
        let stat =
            "42 (my (odd) name) S 1 42 42 0 -1 4194304 100 0 0 0 700 300 0 0 20 0 1 0 5 1000 2";
        assert_eq!(cpu_ticks(stat), Some(1000));
        assert_eq!(cpu_ticks("garbage"), None);
    }

    #[test]
    fn doc_gioi_han_file_mo() {
        let limits = "Limit                     Soft Limit           Hard Limit           Units\n\
                      Max open files            1024                 524288               files\n";
        assert_eq!(max_open_files(limits), Some(1024));
        assert_eq!(
            max_open_files(
                "Max open files            unlimited            unlimited            files\n"
            ),
            None
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn doc_duoc_tien_trinh_dang_chay() {
        let sample = Sample::read().unwrap();
        assert!(sample.resident_bytes.is_some_and(|bytes| bytes > 0), "{sample:?}");
        assert!(sample.open_fds.is_some_and(|open| open > 0), "{sample:?}");
        assert!(sample.cpu_ticks.is_some(), "{sample:?}");
    }
}
