//! Chính sách tách / gộp khách của các bảng của `menus` (bước 38):
//! menu theo nút, mục menu theo menu.

use autoxide_kernel::unstable::tenancy::Relocation;

pub(crate) fn relocation() -> Relocation {
    Relocation::new().by_org(&["menus_menus"]).follow("menus_items", "menu_id", "menus_menus")
}
