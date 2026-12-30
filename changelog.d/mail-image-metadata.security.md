- Module `mail`: an image attached to an e-mail is sent without its metadata (EXIF, XMP, IPTC, comments…), which may tell
  where it was taken; pixels are unchanged and other files are sent as uploaded. An image it cannot be removed from (camera
  raw, Photoshop, damaged) is refused on `attachments[i]` with `mail.attachment_location_not_removable`; mail already
  queued with one fails with that code instead of sending the original.
