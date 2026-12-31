- Module `files`: `Attachments::open_cleaned` gives a file attached to a record as it may leave the system (an image without its
  metadata), with no user behind the call: for a job of the module that owns the record. Only another implementation of the trait
  has to add it.
- Module `files`: `PublicFile::alt_text`, the alternative text of a public file, comes with `Files::public_files` at no extra query
  (`PublicFile::with_alt_text` for fakes). Plain text typed by a user: escape it in HTML.
