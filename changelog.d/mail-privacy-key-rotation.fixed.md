- Modules `mail` and `privacy`: lookups by keyed hash keep working after the root key is rotated, while the old key is
  in `AUTOXIDE_SECRET_KEY_PREVIOUS`. In `mail` that covers the message log filter by address, bounce reports, the
  personal data export and the blocks of mail with a private recipient (the next hard bounce moves a block still under
  the limit to the current key with its count; keep the old key for the bounce retention). In `privacy`, a data subject found with an old key gets its hash written again with the
  current key when it is resolved again or asks for a request link by email, so it is still found after the old key
  is removed.
