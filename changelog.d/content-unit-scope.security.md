- `content`: archiving an entry (one by one or in bulk) and moving a published page now require `content.publish` in
  the entry's organization unit, like unpublishing and unarchiving already did.
- `content`: a page's parent must be a published page or a page the caller can read, and must belong to the same
  website (the page's organization unit or a unit above it); otherwise `parent_id` is refused like a page that does
  not exist.
