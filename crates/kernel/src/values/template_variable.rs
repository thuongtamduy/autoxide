//! [`Variable`]: one variable a template written by a tenant may use. Stable, apart from the engine that renders the
//! templates (`unstable::template`), because contracts between modules carry it.

/// A template variable that may be used: a dotted path (`document.number`, `lines`), required or not.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Variable {
    /// Path: `recipient.name`. Declaring a parent node (`document`) allows all of its child properties.
    pub path: &'static str,
    /// The template must use this variable (e.g. the password-reset link of a mail).
    pub required: bool,
    /// Meaning, in English, for the template author (the API returns it with the schema).
    pub description: &'static str,
}

impl Variable {
    /// A variable the template may leave out.
    pub const fn optional(path: &'static str, description: &'static str) -> Self {
        Variable { path, required: false, description }
    }

    /// A variable every template of the kind must use.
    pub const fn required(path: &'static str, description: &'static str) -> Self {
        Variable { path, required: true, description }
    }
}
