- Once `AUTOXIDE_SECRET_KEY` is set, `autoxide secrets reseal` and `autoxide keys rotate-kek` remove the root key the
  server generated earlier in the database, after checking that no stored value or key store file still needs it
  (otherwise they name where it is still needed and keep it). `autoxide doctor` warns while it stays; a start without
  `AUTOXIDE_SECRET_KEY` after the removal fails with `kernel.secret_key_required` instead of generating a new key.
- Old root keys (`AUTOXIDE_SECRET_KEY_PREVIOUS`, and the generated key until removed) keep verifying anti-spam form
  tokens and provider webhook URLs made before a rotation; new values are always signed with the current key.
  `SecretKey::verification_keys` and `verification_keys_for` give modules the same fallback.
