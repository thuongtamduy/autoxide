- Module `files`: an image opened without signing in (public address, share link, address from `download-url`), or
  through a record that only borrows it, is sent without its metadata (EXIF, XMP, IPTC, comments, appended data), which
  may tell where it was taken. Images made public before are covered too; their `ETag` changes, so caches fetch the new
  copy. Pixels, rotation and colour profile do not change, and the original stays for whoever may download the file.
  An image whose metadata cannot be removed (camera raw, Photoshop, a damaged file) is refused with
  `409 files.location_not_removable`; already public, it answers `404`. With files on S3, `download-url` of an image
  with metadata leads through this API instead of the bucket.
