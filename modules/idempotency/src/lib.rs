//! Module `idempotency`: lưu idempotency key cho kernel.
//!
//! Kernel xử lý header `Idempotency-Key` ở lớp HTTP cho MỌI module; module này chỉ
//! cung cấp chỗ lưu (`dyn IdempotencyStore`) và dọn key hết hạn mỗi giờ. Không có
//! module này thì kernel bỏ qua header.

pub mod api;
mod batch;
#[cfg(any(test, feature = "bench-seed"))]
mod bench_seed;
mod cross_tenant;
mod entity;
mod migration;
mod store;

use std::sync::Arc;

use autoxide_kernel::db::RecordInfo;
use autoxide_kernel::error::Error;
use autoxide_kernel::job::JobRegistration;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::privacy::{DataCategory, Keep, RetentionPolicy};
use autoxide_kernel::tenancy::Relocation;
use autoxide_kernel::unstable::content::ContentField;
use autoxide_kernel::unstable::idempotency::IdempotencyStore;

/// Lệnh người vận hành gieo dữ liệu đo vào khách nêu theo tên (chỉ có khi bật feature `bench-seed`; khai luôn để
/// danh sách lý do xuyên khách của module không đổi theo feature).
pub(crate) const BENCH_SEED: autoxide_kernel::tenancy::CrossTenant =
    autoxide_kernel::tenancy::CrossTenant::new(
        "idempotency.bench_seed",
        "The operator's benchmark seed command fills the tenant it names by short name with made-up stored idempotency keys.",
    );

/// Module `idempotency`, để binary đăng ký trong `crates/app/src/modules.rs`.
pub fn module() -> impl Module {
    IdempotencyModule
}

struct IdempotencyModule;

// Hợp đồng module: khai tĩnh trong `manifest`, đăng ký thứ cần service trong `start`.
impl Module for IdempotencyModule {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "idempotency",
            "Storage of `Idempotency-Key` results, so retried writes run once.",
        )
        // Core không chạy được nếu thiếu module này: `AUTOXIDE_MODULES` không tắt được nó.
        .essential()
        // Module nền: không gói nào tắt được.
        .always_enabled()
        .migrations(migration::all)
        .records([RecordInfo::of::<entity::IdempotencyRecord>()])
        .translation("vi", include_str!("../locales/vi.json"))
        // Không trường nào cho bộ quét nội dung đọc (docs/DECISIONS.md, "MCP bắt buộc, năm thứ làm khi cần").
        .unstable(|unstable| {
            unstable.content(
                [],
                [ContentField::never_the_rest(
                    "Keys and stored answers of the HTTP layer: nobody types them, and an answer \
                     may hold personal data.",
                )],
            )
        })
        .schedules([store::cleanup_schedule()])
        .cross_tenant(cross_tenant::ALL.into_iter().chain([BENCH_SEED]))
        // Tách / gộp khách: key là dữ liệu tạm, không chép.
        .relocation(Relocation::new().ephemeral(&["idempotency_record"]))
        // Câu trả lời đã lưu là của riêng người gửi request: người xuất dữ liệu khách không được đọc nhờ (có khi chính API
        // giấu với họ). Bản gốc của mọi dữ liệu trong đó vẫn nằm ở bảng của module chủ.
        .unexported_tables(["idempotency_record"])
        // Thân response lưu nguyên có thể chứa dữ liệu cá nhân. Khoá nằm dưới băm của (khách, user, API key) nên không
        // tra ngược theo tài khoản để xoá sớm: chờ hết hạn (job dọn mỗi giờ). Cách đơn giản nhất mà vẫn đúng: tối đa
        // `KEEP_DAYS` ngày sau khi tài khoản bị xoá.
        .retention([RetentionPolicy::new(
            "idempotency.records",
            "Stored results of requests sent with an `Idempotency-Key`: status, a few headers and the whole response \
             body, which may hold personal data. Kept for one day from the first request, then removed by an hourly \
             job. Keys are not tied to an account in a way that allows erasing them early, so after an account is \
             deleted its stored results disappear at most one day later.",
            DataCategory::Basic,
            Keep::Days(store::KEEP_DAYS),
        )])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.job(JobRegistration::new(store::CLEANUP, Arc::new(store::Cleanup)))?;
        #[cfg(feature = "bench-seed")]
        context.task(bench_seed::task(
            context.kernel::<autoxide_kernel::tenancy::TenantDirectory>()?,
        ))?;
        context.provide::<dyn IdempotencyStore>(Arc::new(store::Store::default()))
    }
}
