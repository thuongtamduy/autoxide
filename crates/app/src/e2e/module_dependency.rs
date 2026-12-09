//! "Tắt module mà một module đang bật cần" trên chương trình thật (`AUTOXIDE_MODULES` đọc như bản cài, khởi động như
//! `autoxide serve`), trên database gate đang chọn. Không module nào của binary cần một module tắt được (`auth` cần
//! `mail`, cả hai đều core), nên chương trình của bài thêm hai module thử: `builds` cần `parts` (khai
//! `Manifest::depends_on` và `require` trait mà `parts` cung cấp).

use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_testkit::TestDatabase;

use super::module_selection::installed_in;
use crate::runtime::{self, Migrations};

/// Trait mà `parts` cung cấp cho module khác.
trait Parts: Send + Sync {
    fn count(&self) -> u32;
}

struct Stock;

impl Parts for Stock {
    fn count(&self) -> u32 {
        3
    }
}

struct PartsModule;

impl Module for PartsModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("parts", "Parts other modules build with.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.provide::<dyn Parts>(Arc::new(Stock))
    }
}

struct BuildsModule;

impl Module for BuildsModule {
    fn manifest(&self) -> Manifest {
        Manifest::new("builds", "Builds made of parts.").depends_on(["parts"])
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        // Không có `parts` thì `require` lỗi và chương trình không khởi động: lựa chọn module phải chặn trước đó.
        let parts = context.require::<dyn Parts>()?;
        assert_eq!(parts.count(), 3);
        Ok(())
    }
}

/// Mọi module của binary, cùng `parts` rồi `builds` (bên cần đăng ký sau bên cung cấp).
fn program() -> Vec<Box<dyn Module>> {
    let mut modules = crate::modules::all();
    modules.push(Box::new(PartsModule));
    modules.push(Box::new(BuildsModule));
    modules
}

#[tokio::test]
async fn tat_module_ma_module_dang_bat_can() {
    TestDatabase::run(async |test| {
        // Tắt `parts` mà để `builds` bật: bản cài không đọc được cấu hình, lời báo nói đúng cách sửa.
        let error = installed_in(program(), test.url(), Some("official,-parts"), &[]).err().unwrap();
        assert!(
            error.contains(
                "AUTOXIDE_MODULES: `-parts` turns off a module that `builds` depends on; remove `-parts`, or leave \
                 it out too (`-builds`)"
            ),
            "{error}"
        );

        // Nêu `builds` trên tập core: `parts` bật kèm, và chương trình khởi động với trait của nó.
        let settings = installed_in(program(), test.url(), Some("core,builds"), &[]).unwrap();
        assert_eq!(settings.modules.implied(), [("parts", "builds")]);
        let names = settings.modules.names();
        assert!(names.contains(&"parts") && names.contains(&"builds"), "{names:?}");
        let runtime = runtime::start(settings, Migrations::Ignore).await.unwrap();
        runtime.close().await.unwrap();

        // Tắt cả hai: khởi động được, không module nào trong hai còn chạy.
        let settings =
            installed_in(program(), test.url(), Some("official,-builds,-parts"), &[]).unwrap();
        let names = settings.modules.names();
        assert!(!names.contains(&"parts") && !names.contains(&"builds"), "{names:?}");
        let runtime = runtime::start(settings, Migrations::Ignore).await.unwrap();
        runtime.close().await.unwrap();
    })
    .await
    .unwrap();
}
