//! Event module `menus` phát. Cùng hình dạng `{"before": …, "after": …}` với mọi module:
//! module `audit` ghi "trước / sau" từ đó. Event ghi CÙNG transaction với thay đổi.

use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use serde::Serialize;
use uuid::Uuid;

pub(crate) const MENU_CREATED: EventInfo =
    EventInfo::of::<MenuCreated>("A website menu was created.").about_unit();
pub(crate) const MENU_REPLACED: EventInfo =
    EventInfo::of::<MenuReplaced>("The items of a website menu were replaced.").about_unit();
pub(crate) const MENU_DELETED: EventInfo =
    EventInfo::of::<MenuDeleted>("A website menu was deleted.").about_unit();

/// A website menu, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct MenuSnapshot {
    /// The organization unit that owns the menu; `null`: the whole tenant.
    pub org_id: Option<Uuid>,
    /// The menu's key (e.g. `main`).
    pub key: String,
    /// The menu's locale.
    pub locale: String,
    /// How many items the menu has.
    pub items: usize,
}

/// Một loại event: tên + dữ liệu `Change<MenuSnapshot>`.
macro_rules! event {
    ($kind:ident, $name:literal) => {
        #[doc = concat!("Payload of `", $name, "`: the menu before and after.")]
        #[derive(Debug, Serialize, Schema)]
        pub(crate) struct $kind(pub Change<MenuSnapshot>);

        impl Event for $kind {
            const NAME: &'static str = $name;
        }
    };
}

event!(MenuCreated, "menus.menu_created");
event!(MenuReplaced, "menus.menu_replaced");
event!(MenuDeleted, "menus.menu_deleted");

pub(crate) fn all() -> Vec<EventInfo> {
    vec![MENU_CREATED, MENU_REPLACED, MENU_DELETED]
}

/// Chủ thể (subject) của event về menu `id`.
pub(crate) fn menu_subject(id: uuid::Uuid) -> Option<String> {
    Some(format!("menus.menu:{id}"))
}
