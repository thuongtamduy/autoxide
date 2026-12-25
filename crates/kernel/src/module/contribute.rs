//! Contributions to the kernel's own extension points through [`StartContext::contribute`]: one registration call
//! for every "many modules plug in an implementation" concept - [`TenantSeed`](crate::tenancy::TenantSeed),
//! `SandboxCopy` (experimental), [`SwitchHook`](crate::tenancy::SwitchHook),
//! [`PersonalData`](crate::privacy::PersonalData), [`SubjectData`](crate::privacy::SubjectData),
//! [`DataProcessors`](crate::privacy::DataProcessors), [`SettingGuard`](crate::tenancy::SettingGuard), `WorkSource`,
//! [`FinderSource`](crate::find::FinderSource),
//! [`FigureSource`](crate::figures::FigureSource), `ConnectionProbe`, `ContentSource` (experimental).

// Cài đặt: `contribute::<T>` là hàm generic, `T` biết lúc biên dịch. `Arc<T>` được xem như `dyn Any` rồi thử ép
// về từng `Arc<dyn Trait>` của kernel (`downcast_ref` so `TypeId`, sai kiểu trả `None` — không có gì không an
// toàn). Khớp thì gửi vào đúng registry của kernel; không khớp thì là trait giữa các module (cất ở `Apis`).
// Seed, dữ liệu mẫu và bản sao sandbox không có registry dùng được lúc `start`: chúng cất ở `Apis` như đóng góp
// thường, registry gom sau khi mọi module đã khởi động (`registry/contributed.rs`).

use std::any::Any;
use std::sync::Arc;

use crate::error::Error;

use super::StartContext;

impl StartContext<'_> {
    /// Sends `api` to the kernel registry for its trait; `None` when the
    /// trait is not one of the kernel's registries.
    pub(super) fn contribute_to_kernel(&mut self, api: &dyn Any) -> Option<Result<(), Error>> {
        let module = self.module;
        // Mỗi dòng: trait của kernel → registry nhận nó.
        macro_rules! route {
            ($($contract:ty => $registry:expr;)+) => {$(
                if let Some(api) = api.downcast_ref::<Arc<$contract>>() {
                    return Some($registry.register(module, Arc::clone(api)));
                }
            )+};
        }
        // Hệ cài đặt do module `kernel` (chạy đầu tiên) công bố, không phải trường của `StartContext`.
        if let Some(guard) = api.downcast_ref::<Arc<dyn crate::tenancy::SettingGuard>>() {
            let settings = self.apis.require::<crate::tenancy::SettingSystem>(module);
            return Some(settings.and_then(|system| system.register(module, guard.clone())));
        }
        route! {
            dyn crate::privacy::PersonalData => self.personal_data;
            dyn crate::privacy::SubjectData => self.personal_data.subjects();
            dyn crate::privacy::DataProcessors => self.processors;
            dyn crate::ops::work::WorkSource => self.work;
            dyn crate::ops::find::FinderSource => self.finders;
            dyn crate::ops::figures::FigureSource => self.figures;
            dyn crate::ops::connections::ConnectionProbe => self.probes;
            dyn crate::contracts::content::ContentSource => self.contents;
        }
        None
    }
}
