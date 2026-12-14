//! Lý do xuyên khách của `notes.bench_seed`: file riêng vì `benches/core.rs` nạp `bench_seed.rs` bằng `#[path]` (ở đó
//! `crate::` là crate bench) và cần cùng hằng này.

/// Lệnh người vận hành gieo dữ liệu đo vào khách nêu theo tên (chỉ có khi bật feature `bench-seed`; khai luôn để
/// danh sách lý do xuyên khách của module không đổi theo feature).
pub(crate) const BENCH_SEED: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "notes.bench_seed",
        "The operator's benchmark seed command fills the tenant it names by short name with made-up notes.",
    );
