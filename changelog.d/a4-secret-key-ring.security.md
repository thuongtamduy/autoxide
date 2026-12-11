- Once `AUTOXIDE_SECRET_KEY` is set, `autoxide secrets reseal` and `autoxide keys rotate-kek` remove the root key the
  server generated earlier in the database, after checking that no stored value or key store file still needs it;
  otherwise they name where it is still needed and keep it (`secrets reseal` re-encrypts through each module's
  `reseal_secrets` task). `autoxide doctor` warns while it stays. After the removal, running without
  `AUTOXIDE_SECRET_KEY` fails every use of the key with `kernel.secret_key_required` (and `doctor` reports it) instead
  of generating a new key; provider webhook URLs made with the removed key must be copied again.
- Old root keys (`AUTOXIDE_SECRET_KEY_PREVIOUS`, and the generated key until removed) keep verifying anti-spam form
  tokens and provider webhook URLs made before a rotation; new values are always signed with the current key.
  `SecretKey::verification_keys` and `verification_keys_for` give modules the same fallback.
