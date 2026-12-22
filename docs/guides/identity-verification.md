# Verified identity (VNeID and other methods)

The core can remember **that** the identity of an account was verified, and let any module ask. It ships no connection to
an identity provider and never stores **who** the person is. One method is built in (staff compare the documents with the
person); any other plugs in: electronic identification account, identity card chip, digital signature, or one you name. This guide is for the operator who must verify
accounts, and for whoever writes the module that does it.

## Who must do it (Vietnam)

The duty is on **whoever operates the service**, not on the software. Installing Autoxide neither creates nor meets it.

| Rule | Applies to |
| --- | --- |
| Decree 69/2024/ND-CP, Article 40.9, added by Decree 320/2026/ND-CP, Article 19 (in force 28/09/2026): electronic transaction accounts must be linked to, and authenticated with, an electronic identification account | Platforms in education, digital literacy, securities, telecommunications, banking, electronic commerce (sellers, livestream sellers, affiliates), e-invoices, transport, tourism, pharmacy, health care, and **social networks in Vietnam**. National defence, security and cross-border services: when their platform qualifies and is connected. Ministries may list more (Article 40.10) |
| Decree 320/2026/ND-CP, Article 20.3: accounts opened before 28/09/2026 | Before 31/12/2026; in banking before 30/06/2027 |
| Decree 147/2024/ND-CP, Article 23.3.e and Article 27.3.b: only verified accounts may post, comment, livestream or share | Social networks (foreign ones serving Vietnam; domestic ones) |
| E-commerce Law 122/2025/QH15 (in force 01/07/2026), Article 17.1.c, Article 22.4 and Article 25.1.a; Decree 248/2026/ND-CP, Article 18.1 and Article 52.2: verify sellers, livestream sellers and affiliates before they may act | Intermediary electronic commerce platforms, social networks with commerce, affiliate services. Sellers and livestream sellers: from 01/01/2027 |

**Which method each rule accepts.** The core records all of them and decides nothing; your module picks.

| Rule | Accepted | In code |
| --- | --- | --- |
| Decree 69/2024, Article 40.9 | Only linking to an **electronic identification account**; no level is named. The text offers no other method | `owner_linked_electronic_id()` |
| Decree 147/2024 (posting) | A **Vietnamese mobile number**. Only when the user confirms having none: the personal identification number, under the law on electronic identification | [`AccountVerification::phone`](../MODULE_GUIDE.md#other-modules), else `owner_linked_electronic_id()` |
| Decree 147/2024 (livestream with a commercial purpose) | The **personal identification number**, under the law on electronic identification; a phone number is not enough | `owner_linked_electronic_id()` |
| E-commerce Law (sellers, livestream sellers, affiliates in Vietnam) | **Electronic authentication** under the law on electronic identification. For sellers, by name, birth date and identification number (Decree 248/2026, Article 18.1.a) | `owner_linked_electronic_id()`; `IdCardChip` when your provider's service checks those data against the national database |
| E-commerce Law (foreign sellers, livestream sellers, affiliates) | **Legal documents**. For sellers, a passport or equivalent valid for 6 more months, or a business registration (Decree 248/2026, Article 18.1.b) | `InPerson` (built in), or a method you name (`Other("passport")`) |

None of these texts names a **digital signature**, or staff comparing papers for a person in Vietnam, as enough on its own:
use those methods for rules of your own (a contract, an internal policy). Decree 248/2026 lists the information for sellers
only; asking livestream sellers and affiliates for the same is our reading. Mapping an identification number check to
`owner_linked_electronic_id()` or `IdCardChip` is our reading; confirm it with your provider and counsel.

Reviewed by AI on 22/12/2026 from the signed originals of the decrees on `datafiles.chinhphu.vn` (scans, read with text
recognition) and the laws in the Official Gazette; not legal advice. Check for later amendments: a change to Decree 147 was
in draft.

## Methods: built in, or to plug in

| Method (`code`) | In the core? | What you need |
| --- | --- | --- |
| Vietnamese mobile number (`AccountVerification::phone`) | Built in: `PUT /api/v1/auth/me/phone` | An SMS provider module ([adapters](provider-adapters.md)) |
| Staff compare the documents with the person (`in_person`) | Built in: [below](#staff-check) | Staff holding `auth.identity_verifications.verify`; no provider |
| Electronic identification account, VNeID (`electronic_id_1`, `electronic_id_2`, `electronic_id`) | To plug in | A module, and a contract with an organization certified for **electronic authentication services** (Decree 69/2024, Articles 22 and 23) |
| Identity card chip and face, eKYC (`id_card_chip`) | To plug in | A module, and an eKYC service; checking the data against the national database goes through the same kind of certified organization |
| Digital signature (`digital_signature`) | To plug in | A module, and a licensed **public digital certificate** provider that lets you check the certificate |
| Your own (`other:<name>`) | To plug in | A module that records it |

## What the operator does

1. **Sign with a licensed provider.** A private company cannot connect to the national system directly: it goes through an
   organization that holds the Ministry of Public Security's certificate for electronic authentication services (Decree
   69/2024, Articles 19.3, 22 and 23; Article 18.5 as amended). The provider lists its services on the electronic
   identification portal.
2. **Install or write the module that calls it** ([below](#write-the-provider-module)). Autoxide ships none. (Steps 1 and
   2 are not needed for the staff check.)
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
| `method`: `electronic_id_1`, `electronic_id_2`, `electronic_id` (no level: foreigners, organizations), `id_card_chip`, `digital_signature`, `in_person`, `other:<name>` | Identification number, passport number |
| `by_owner`: the owner verified themselves, or someone recorded it for them | Name, birth date, sex, address, photo, face data |
| `provider` (a name the module chooses), `verified_at` | The provider's answer, tokens or certificate |
| A keyed hash of the provider's reference, bound to the account | The reference itself |
| Staff check: the kind of document (`identity_card`, `passport`, `other`) and the account of the staff member | Document number, scan |

An account has at most one verification per method; a new one by the same method replaces the old.

An identification number is personal data, in the *basic* list (Decree 356/2025/ND-CP, Article 3.7); the sign-in name and
password of an electronic identification account, and photos of identity cards, are *sensitive* (Article 4.1). None belongs
in a verification. A rule that makes **you** keep them (registration data of a social network, seller information) is met in
your own module.

- A person sees their own state: `GET /api/v1/auth/me/identity-verification` (MCP `auth.get_identity_verification`), and in
  the [export of their data](../PRIVACY.md).
- `GET /api/v1/auth/users/{id}/identity-verification` needs `auth.identity_verifications.read`; `DELETE` on it needs
  `auth.identity_verifications.manage`: `?method=` for one that is wrong, without it for all, when the person withdraws their
  consent. Both work for staff and end users.
- Removed on its own when the account is deleted, or locked out because someone else may have held it.
- Follows the account when a tenant is split or merged (Law 91/2025/QH15, Article 17.1.c). The hashed reference then no
  longer matches.
- Events `auth.identity_verified` and `auth.identity_verification_removed` (one per method) carry the kept fields, never
  the reference. A webhook receives them only when its creator holds `auth.read_personal`.

## Staff check

`PUT /api/v1/auth/users/{id}/identity-verification/in-person` with `{"document": "identity_card"}` (or `passport`, `other`);
MCP `auth.verify_user_identity_in_person`. For staff who had the person and their documents in front of them.

- Needs `auth.identity_verifications.verify`, every permission the user has, a session (an API key or an agent cannot look at
  a card) signed in or [confirmed recently](../ACCESS.md#step-up-re-confirm-before-sensitive-actions), and an account in this
  tenant. Nobody can do it for themselves, nor for an account with their own email.
- Recorded as `in_person`, `by_owner: false`, provider `autoxide` (a module cannot use that name), with the staff member's
  account. The person sees the kind of document, not who checked. Deleting the staff account clears it.
- The server trusts the staff member: it cannot tell two of them verifying each other, or one verifying their own second
  account under another email. Give the permission to few people, and read `auth.identity_verified` in the audit log.

## Write the provider module

In your own repository, registered after `auth`. Read [provider adapters](provider-adapters.md) first: credentials per
tenant, signed webhooks, no network call inside a transaction. Then record the outcome:

```rust
use autoxide_kernel::access::{
    IdentityConfirmation, IdentityMethod, IdentityRecorder, IdentityVerification,
};

// start:   let identities = context.require::<dyn IdentityRecorder>()?;
// The person starts, signed in: store `principal.snapshot()` with a single-use value (hashed) sent to the provider.
// The provider answers. Once its signature was checked, and the stored value found and used up:
let identity = IdentityVerification::by_owner(IdentityMethod::ElectronicId2, "acme-id", answer.verified_at)?;
let from = IdentityConfirmation::begun_by(&stored.snapshot).reference(&answer.transaction_id);
identities.record(&tenant, Actor::user(user_id), user_id, identity, from).await?;
```

- **Tie the answer to the account.** Create a random single-use value when a signed-in person starts, store it (hashed) with
  their account id, and accept an answer only for it. Without that, one person can verify another person's account.
- **Keep the session with it.** `begun_by` (or `by(&principal)` in the same request) lets the core refuse an answer that arrives
  after the session ended (`auth.session_ended`): otherwise someone who held the account for a moment could still attach their
  own identity after its owner locked them out. `unattended()` is for imports, never for something a person began.
- **Call `record` once per confirmation.** The same answer replayed after an administrator removed the verification would
  bring it back: use up the single-use value in your own transaction.
- **Tell the method as it was.** Electronic identification account with an unknown level: `ElectronicId`. Never report a
  scanned card or a bank check as one: name it, `IdentityMethod::Other("bank".into())`. Staff checked papers: `InPerson` with
  `by_operator`, not `by_owner`.
- **Drop the rest of the answer.** Do not store, log or return the identification number, name or birth date. `reference`
  is the provider's transaction code, never an identification number.
- `remove(&tenant, actor, user_id, "acme-id")` when the provider withdraws the link; it leaves other providers'
  verifications alone. `matches_reference` answers "was this account verified by that transaction?" without storing the code.

## Ask for it in another module

```rust
// start:   let accounts = context.require::<dyn AccountVerification>()?;
const ENOUGH: &[IdentityMethod] =
    &[IdentityMethod::ElectronicId1, IdentityMethod::ElectronicId2, IdentityMethod::IdCardChip];

let identities = accounts.identities(&tenant, principal.user_id()).await?;
if !identities.iter().any(|identity| identity.is_by_owner() && identity.used_any_of(ENOUGH)) {
    return Err(Error::forbidden("forum.identity_not_verified", "Verify your identity first …"));
}
```

An empty list is "not verified". For the electronic identification rule,
`identities.iter().any(IdentityVerification::owner_linked_electronic_id)` accepts every level. Without `is_by_owner()`, a
verification staff recorded counts too. Ask right before the write, and do not keep the answer. To react when an account
stops being verified, subscribe to both events and `privacy::USER_DELETED`, and **ask again** for the account in the event's
subject (`auth.user:<id>`). In tests, `FakeAccountVerification` implements both contracts.
