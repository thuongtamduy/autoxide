// Menu của giao diện quản trị. Tách khỏi `lib.rs` theo trách nhiệm.

pub(crate) fn navigation() -> autoxide_kernel::unstable::module::navigation::Navigation {
    use autoxide_kernel::unstable::module::navigation::{NavGroup, NavItem, Navigation};
    Navigation::default()
        .group(NavGroup::new("organization", "Organization", "sitemap", 90))
        .group(NavGroup::new("end_users", "End users", "users", 60))
        .group(NavGroup::new("settings", "Settings", "gear", 110))
        .item(
            NavItem::new("organization.access", "organization", "People and roles", 20)
                .permissions(&[crate::permissions::USERS_READ, crate::permissions::ROLES_READ]),
        )
        .item(
            NavItem::new("end_users.accounts", "end_users", "End-user accounts", 10)
                .permissions(&[crate::permissions::END_USERS_READ]),
        )
        .item(
            NavItem::new("settings.api_keys", "settings", "API keys", 20)
                .mobile(autoxide_kernel::unstable::module::navigation::MobilePlacement::Hidden, 20),
        )
}
