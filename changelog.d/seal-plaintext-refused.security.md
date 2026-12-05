- A stored secret without the `sealed:` prefix is now refused when read, instead of being used as legacy plaintext:
  anyone able to write the column could otherwise plant a secret that skips the tenant / purpose / row binding. Older
  plaintext is sealed by the data upgrades that already run before a new version serves.
