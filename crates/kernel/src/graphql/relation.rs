// Quan hệ GraphQL do module khai (`Manifest::graphql`): thêm vào một kiểu đã chiếu một field đi theo id sang bản
// ghi khác, nạp theo lô qua một operation danh sách của REST (≤ 100 id mỗi lời gọi).

/// A field the GraphQL schema adds to a projected type: it follows an id to records another REST list operation
/// returns, loaded in batches - every parent in the same response that needs the field shares one REST call per
/// 100 ids.
///
/// The target operation is a `GET` whose query `parameter` takes a comma-separated list of ids (e.g.
/// `target_ids`); it runs like any REST call of the caller, with the caller's permissions.
///
/// ```
/// use autoxide_kernel::graphql::Relation;
///
/// // `Comment.author`: the user whose `id` equals the comment's `author_id`.
/// let author = Relation::one("Comment", "author", "author_id", "auth_list_users", "ids");
/// // `Post.comments`: the comments whose `target_id` equals the post's `id`.
/// let comments = Relation::many("Post", "comments", "comments_list", "target_ids", "target_id");
/// # let _ = (author, comments);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Relation {
    pub(crate) on: &'static str,
    pub(crate) field: &'static str,
    pub(crate) key: &'static str,
    pub(crate) operation: &'static str,
    pub(crate) parameter: &'static str,
    pub(crate) matches: &'static str,
    pub(crate) many: bool,
}

impl Relation {
    /// Field `field` on type `on` (an OpenAPI schema name) holding the one record whose `id` equals the parent's
    /// property `key`, loaded through operation `operation` (its `operationId`) with the ids in query parameter
    /// `parameter`. `null` when there is none, or the caller may not read it.
    pub const fn one(
        on: &'static str,
        field: &'static str,
        key: &'static str,
        operation: &'static str,
        parameter: &'static str,
    ) -> Self {
        Relation { on, field, key, operation, parameter, matches: "id", many: false }
    }

    /// Field `field` on type `on` holding every record whose property `matches` equals the parent's `id`, loaded
    /// through operation `operation` with the parents' ids in query parameter `parameter`.
    pub const fn many(
        on: &'static str,
        field: &'static str,
        operation: &'static str,
        parameter: &'static str,
        matches: &'static str,
    ) -> Self {
        Relation { on, field, key: "id", operation, parameter, matches, many: true }
    }

    /// Uses the parent's property `key` instead of the default (`id` for [`many`](Self::many)).
    pub const fn key(mut self, key: &'static str) -> Self {
        self.key = key;
        self
    }

    /// Matches the target's property `matches` instead of the default (`id` for [`one`](Self::one)).
    pub const fn matching(mut self, matches: &'static str) -> Self {
        self.matches = matches;
        self
    }
}
