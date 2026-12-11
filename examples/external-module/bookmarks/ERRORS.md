# Error codes of `bookmarks`

The `type` of every `bookmarks.…` problem links to the row of its `code` here (`Manifest::error_docs` in
`src/lib.rs`). Branch on `code`, never on the text; the message is in the language of `Accept-Language`.

| Code | Status | Meaning | What to do |
| ---- | ------ | ------- | ---------- |
| <a id="bookmarks.bookmark_not_found"></a>`bookmarks.bookmark_not_found` | 404 | You have no bookmark with this id. | List your bookmarks again to find the right id. |
| <a id="bookmarks.url_taken"></a>`bookmarks.url_taken` | 409 | You already keep this link. | Use the bookmark you have, or change its link. |
