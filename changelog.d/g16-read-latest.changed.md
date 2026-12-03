- Modules `files`, `media` and `catalog`: reads that only needed the freshest committed data (file cleanup, direct-upload
  confirmation, user erasure, duplicate lookup, product detail after a write) now use `read_latest()` instead of
  opening a write transaction or reading from a possibly lagging read replica.
