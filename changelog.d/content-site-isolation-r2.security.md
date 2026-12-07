- `content`: redirects belong to a website. A redirect has an `org_id` (default: the root unit, every website); a
  website follows only its own redirects and those of the units above it, and two shops can each redirect `/about`.
  Automatic redirects (a published address changed, an entry taken down) go to the entry's own website, a redirect
  may only point to a page of its website (`to_entry_id` … `other_website`), and an API key fenced to a branch only
  lists and changes the redirects of that branch. Redirects move with their unit when a tenant is split.
- `content`: a page can only place shared sections of its own website (its unit or a unit above it); a public page
  never shows another website's shared section.
- `content`: reading someone else's translation request needs read access to its source entry, and reading someone
  else's campaign draft set needs `content.write` in that set's unit.
- `content`: a draft page the caller may not see is reported like a parent that does not exist, also to a caller
  with only `content.write_own` or with `content.write` but no `content.read`.
- `media`: library totals, folder item counts, tag item counts and the count in `media.folder_not_empty` only count
  the items the caller can see.
- `media`: a direct upload link now writes to a temporary key; confirming copies the content to a private copy,
  checks that copy and only then moves it to the item. Sending another file to the link after confirming (the link
  stays valid until it expires) no longer replaces the checked content.
