// Chuyển từ `mcp.rs` (G18 cụm E): thông tin công cụ cũ, hạng thử nghiệm (`unstable::mcp`).

/// A deprecated tool (declared with `Deprecation::tool` in `Manifest::deprecations`): the date,
/// the removal date and the replacement tool, full names.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ToolDeprecation {
    /// `YYYY-MM-DD` (UTC).
    pub since: String,
    /// Date the tool is removed, `YYYY-MM-DD` (UTC), if decided.
    pub sunset: Option<String>,
    /// The replacement tool, full name `<module>.<name>`.
    pub successor: Option<String>,
}

impl ToolDeprecation {
    /// The English sentence appended to the tool's description and to the warning in the result.
    pub fn sentence(&self, tool: &str) -> String {
        let mut text = format!("Tool `{tool}` is deprecated since {}.", self.since);
        if let Some(sunset) = &self.sunset {
            text.push_str(&format!(" It will be removed on {sunset}."));
        }
        if let Some(successor) = &self.successor {
            text.push_str(&format!(" Use `{successor}` instead."));
        }
        text
    }
}
