# Verified identity (VNeID and other electronic identification)

The core can remember **that** the identity of an account was verified, and let any module ask. It ships no connection to
an identity provider, and it never stores **who** the person is. This guide is for the operator who must link accounts to
electronic identification, and for whoever writes the module that does it.

## Who must do it (Vietnam)

The duty is on **whoever operates the service**, not on the software. Installing Autoxide neither creates nor meets it.

| Rule | Applies to |
| --- | --- |
| Decree 69/2024/ND-CP, Article 40.9, added by Decree 320/2026/ND-CP, Article 19 (in force 28/09/2026): electronic transaction accounts must be linked to, and authenticated with, an electronic identification account | Platforms in education, digital literacy, securities, telecommunications, banking, electronic commerce (sellers, livestream sellers, affiliates), e-invoices, transport, tourism, pharmacy, health care, and **social networks in Vietnam**. National defence, security and cross-border services: when their platform qualifies and is connected. Ministries may list more (Article 40.10) |
| Decree 320/2026/ND-CP, Article 20.3: accounts opened before 28/09/2026 | Before 31/12/2026; in banking before 30/06/2027 |
| Decree 147/2024/ND-CP, Article 23.3.e and Article 27.3.b: only verified accounts may post, comment, livestream or share. Verified by a Vietnamese mobile number; by personal identification number when the user confirms having none, and always for livestreams with a commercial purpose | Social networks (foreign ones serving Vietnam; domestic ones). See [`AccountVerification::phone`](../MODULE_GUIDE.md#other-modules) |

Reviewed by AI on 22/12/2026 from the signed originals of the three decrees on `datafiles.chinhphu.vn` (scans, read with
text recognition); not legal advice. Check for later amendments: a change to Decree 147 was in draft.

## What the operator does

1. **Sign with a licensed provider.** A private company cannot connect to the national system directly: it goes through an
   organization that holds the Ministry of Public Security's certificate for electronic authentication services (Decree
   69/2024, Articles 19.3, 22 and 23; Article 18.5 as amended). The provider lists its services on the electronic
   identification portal.
2. **Install or write the module that calls it** ([below](#write-the-provider-module)). Autoxide ships none.
3. **Have the person's agreement.** The person confirms each authentication in the national app or by SMS (Decree 69/2024,
   Article 19.3). Your notice still has to say what you keep and why ([personal data](../PRIVACY.md)).
4. **Do not pass results on.** An authentication result may not be given to another organization or person, except where the
   data protection law, or a request from the data subject, allows it (Decree 69/2024, Article 19.4; Article 18.7 as
   amended). So do not subscribe another company's webhook to the two events below.
5. **Do not use a result to authenticate something else.** It has no value as an authentication factor in other
   transactions (Article 19.4). Autoxide never signs anyone in, recovers an account or skips a second factor with it.
6. **Keep the usage history** the authority may ask for: what was used, for what purpose, how many times, when, by whom
   (Article 18.6 as amended). Agree with the provider who keeps it; the audit log keeps when each verification was
   recorded and removed.
7. **A social network also stores registration data** (full name, birth date, and mobile or identification number: Decree
   147/2024, Article 23.3.đ and Article 27.3.a). The core does not: keep it in your own module, as personal data.

## What the core keeps

| Kept | Not kept |
| --- | --- |
| `level`: `electronic_1`, `electronic_2` (identification account of level 1 or 2), `electronic` (no level: foreigners, organizations), `other` | Identification number, passport number |
| `by_owner`: the owner confirmed it, or someone recorded it for them | Name, birth date, sex, address, photo |
| `provider` (a name the module chooses), `verified_at` | The provider's answer or tokens |
| A keyed hash of the provider's reference, bound to the account | The reference itself |

An identification number is personal data, in the *basic* list (Decree 356/2025/ND-CP, Article 3.7); the sign-in name and
password of an electronic identification account, and photos of identity cards, are *sensitive* (Article 4.1). None belongs
in a verification: no decree above asks the platform to keep them as proof of the link.

- A person sees their own state: `GET /api/v1/auth/me/identity-verification` (MCP `auth.get_identity_verification`), and in
  the [export of their data](../PRIVACY.md).
- `GET /api/v1/auth/users/{id}/identity-verification` needs `auth.identity_verifications.read`; `DELETE` on it needs
  `auth.identity_verifications.manage`. Use it when a verification is wrong or the person withdraws their consent. Both
  work for staff and end users.
- Removed on its own when the account is deleted, or locked out because someone else may have held it.
- Follows the account when a tenant is split or merged (Law 91/2025/QH15, Article 17.1.c). The hashed reference then no
  longer matches.
- Events `auth.identity_verified` and `auth.identity_verification_removed` carry the kept fields, never the reference. A
  webhook receives them only when its creator holds `auth.read_personal`.

## Write the provider module

In your own repository, registered after `auth`. Read [provider adapters](provider-adapters.md) first: credentials per
tenant, signed webhooks, no network call inside a transaction. Then record the outcome:

```rust
use autoxide_kernel::access::{IdentityLevel, IdentityRecorder, IdentityVerification};

// start:   let identities = context.require::<dyn IdentityRecorder>()?;
// Once the provider's signature AND the single-use value you gave this account at the start were checked:
let identity = IdentityVerification::by_owner(IdentityLevel::Electronic2, "acme-id", answer.verified_at)?;
identities.record(&tenant, Actor::user(user_id), user_id, identity, Some(&answer.transaction_id)).await?;
```

- **Tie the answer to the account.** Create a random single-use value when a signed-in person starts, store it (hashed) with
  their account id, and accept an answer only for it. Without that, one person can verify another person's account.
- **Call `record` once per confirmation.** The same answer replayed after an administrator removed the verification would
  bring it back: use up the single-use value in your own transaction.
- **Read the level from the answer.** Unknown or absent: `IdentityLevel::Electronic`. Not an electronic identification
  account (a scanned card, a bank check): `IdentityLevel::Other`. Staff checked papers: `by_operator`, not `by_owner`.
- **Drop the rest of the answer.** Do not store, log or return the identification number, name or birth date. `reference`
  is the provider's transaction code, never an identification number.
- `remove(&tenant, actor, user_id, "acme-id")` when the provider withdraws the link; it leaves another provider's
  verification alone. `matches_reference` answers "was this account verified by that transaction?" without storing the code.

## Ask for it in another module

```rust
// start:   let accounts = context.require::<dyn AccountVerification>()?;
let identity = accounts.identity(&tenant, principal.user_id()).await?;
if !identity.is_some_and(|identity| identity.owner_linked_electronic_id()) {
    return Err(Error::forbidden("forum.identity_not_verified", "Link your electronic identification first …"));
}
```

`None` is "not verified". `owner_linked_electronic_id()` accepts every electronic level, since the law names none; check
`level()` when your own rule needs level 2. Ask right before the write, and do not keep the answer. To react when an account
stops being verified, subscribe to both events and `privacy::USER_DELETED`, and **ask again** for the account in the event's
subject (`auth.user:<id>`). In tests, `FakeAccountVerification` implements both contracts.
