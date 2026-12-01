- `analytics` rankings (`/pages`, `/sources`, `/campaigns`, `/types`, `/objects`, the `top_pages` and `top_objects`
  tools) use the kernel's ranked-page cursor: a `next_cursor` from an earlier version is refused with 422 on `cursor`
  (start again from the first page), and so is a cursor sent with the other `order` than the page it came from.
