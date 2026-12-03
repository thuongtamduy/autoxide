//! Lỗi của role.

use super::*;

pub(super) fn name_taken_or(error: Error, name: &str) -> Error {
    if is_unique_violation(&error) {
        Error::conflict(
            "auth.role_name_taken",
            "A role named `{name}` already exists. Choose another name.",
        )
        .with_param("name", name)
    } else {
        error
    }
}

pub(super) fn role_not_found(id: Uuid) -> Error {
    Error::not_found("auth.role_not_found", "Role `{id}` does not exist.").with_param("id", id)
}

pub(super) fn builtin_role() -> Error {
    Error::conflict(
        "auth.role_builtin",
        "The built-in `admin` role cannot be changed or deleted. Create another role instead.",
    )
}
