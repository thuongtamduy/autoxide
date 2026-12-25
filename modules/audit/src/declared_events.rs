//! Đồ dùng cho test: module giả chỉ khai event. Audit che nội dung của event không module nào khai, nên test muốn thấy
//! `before` / `after` phải có module khai event đó.

use autoxide_kernel::event::EventInfo;
use autoxide_kernel::module::{Manifest, Module};

/// Module tên `.0`, khai các event tên `.1`, không event nào mang dữ liệu cá nhân.
pub(crate) struct Declared(pub &'static str, pub &'static [&'static str]);

#[cfg(test)]
impl Module for Declared {
    fn manifest(&self) -> Manifest {
        Manifest::new(self.0, "").events(self.1.iter().map(|name| EventInfo::new(name, "Test.")))
    }
}
