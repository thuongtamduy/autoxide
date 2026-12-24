- Rust API for modules: `autoxide_kernel::unstable::search` moved to `autoxide_kernel::search`,
  `unstable::http::{StreamedDownload, IsHead}` to `autoxide_kernel::http`, and `unstable::template::Variable` to
  `autoxide_kernel::template`. Change the `use` lines; the old paths are gone.
- Module `notifications`, Rust `api`: `Reason::ALL` and `Channel::ALL` are slices (`&'static [Reason]`), so a new value
  does not change their type.
- Rust API for modules: `search::normalize` writes a letter with its accents one way (Unicode NFC), so two names that look
  the same give the same key.
- `FakeNotifier` refuses a notification with an invalid `dedupe_key` or `params`, as the real module does; its new
  `sent_to` lists what one tenant was sent.
