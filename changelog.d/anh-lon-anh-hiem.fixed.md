- Module `files`: images sent without their metadata. A TIFF with many pages, a very large JPEG or PNG (over 512 MiB) and
  any image on S3 that takes long to read can now be made public, shared and attached: reading it takes far fewer requests
  to S3, and it goes on when the request that started it times out (`503`), so repeating the request succeeds. SVG stays
  limited to 20 MiB and TIFF to 1000 pages, smaller copies counted; `files.location_not_removable` names the limit.
- Module `files`: a HEIC / AVIF image with a part of an unknown type, a bare JPEG XL codestream (save it in the JPEG XL
  container instead), a TIFF with an unknown compression and an image whose metadata overlaps its picture are refused
  with `409 files.location_not_removable` instead of being sent incomplete or with data the server cannot check. Metadata
  inside WebP and JPEG 2000 tiles of a TIFF is removed.
- Module `files`: of an animated HEIC / AVIF image only the frames and what is needed to play them are sent, without the
  time it was made; one in fragments (`moof`) or with frames of an unknown type is refused.
- Module `mail`: a mail with attachments asked for while the file storage cannot be read is accepted and sent once it can,
  instead of being refused; if it never can, the mail ends as `failed` in the mail log.
