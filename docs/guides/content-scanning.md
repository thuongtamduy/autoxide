# Content scanning

Read when: your module takes text or pictures from people, or you write a scanner that looks for banned goods, insults
or spam with words or an AI service.

The server scans nothing and calls no AI service. It holds the contract (`autoxide_kernel::content`, part of the
[stable Rust API](../COMPATIBILITY.md#rust-api-for-modules)): modules declare which inputs may be read, a scanner in its
own repository reads them. Without a scanner nothing runs.

## Declare your fields

Optional: a module that declares nothing is never read. Once it declares, every input field is declared once, named as
in the OpenAPI document (`<schema>.<property>`):

| Declaration | Read | Use for |
| --- | --- | --- |
| `ContentField::outside` | on this server, and by an outside service once the tenant turned that on | what the public sees anyway: product names, posts |
| `ContentField::here` | on this server only (words) | what only staff see |
| `ContentField::personal` | on this server only | personal data: private notes, file names |
| `ContentField::never(reason, …)` | never | secrets, identity papers, requests of data subjects, codes, addresses of pages |
| `ContentField::never_the_rest(reason)` | never | every other input, where none can qualify (accounts, legal records) |

```rust
const ITEM: &str = "shop.item";
const KINDS: &[ContentKind] =
    &[ContentKind::new(ITEM, "item", "/api/v1/shop/items/{id}", SHOP_READ.permission())
        .changed_by(&["shop.item_created", "shop.item_updated", "shop.item_deleted", "shop.item_restored"])
        .removed_by(&["shop.item_purged"])];
const FIELDS: &[ContentField] = &[
    ContentField::outside(ITEM, "name", &["CreateItemRequest.name", "UpdateItemRequest.name"]),
    ContentField::outside(ITEM, "photo", &["SetPhotoRequest.file_id"]),
    ContentField::here(ITEM, "sku", &["CreateItemRequest.sku"]),
    ContentField::never("A code or a fixed choice: not text people write.", &["CreateItemRequest.tax_code"]),
];

// Module::manifest
.content(KINDS.iter().copied(), FIELDS.iter().copied())
// Module::start
context.contribute::<dyn ContentSource>(Arc::new(ItemContent))?;
```

- An undeclared field is never read; a source that loads one gets an error.
- The server does not start when a name declared to be read says password, one-time code, secret, key, card, bank account
  or identity paper; when an `outside` name says email, phone, address, birth date or another word for personal data; or
  when one input is declared two ways. The names of the fields and types around a nested input
  (`card` in `payment.card.holder`) count too: the test below checks them. Only names are checked: a badly named field is yours
  to notice.
- The events of a kind have the subject `<kind>:<id>`. Moves to and from the trash are changes. So is every change of
  `ContentRecord::public`, a planned publication included: without its event a published draft is never sent to a service
  outside.
- `.owned()`: records belong to a person (`ContentRecord::owned_by`). `.personal_with(permission)`: who sees the
  personal fields unmasked; required with a `personal` field.
- Nothing to read? `.content([], [ContentField::never_the_rest("why")])`.
- Operators see every declaration in `content` of `GET /api/v1/kernel/modules` and the MCP tool `kernel.get_module`.

## Load the content

`ContentSource` has two required functions; `modules/notes/src/content.rs` is the example.

- `load(tenant, kind, ids, want)`: up to 100 records as saved now (`read_latest`), without the ones in the trash. Plain
  text only. A picture is a file attached to the record (`Attachments` of module `files`).
- `ids_after(tenant, kind, after, limit)`: ids in ascending order, to walk through what was saved before scanning was
  turned on.
- `ContentRecord::public`: everybody sees the record now. Set `ContentText::public = false` on an unpublished edit of a
  published record. What is not public never goes outside.

`concluded(tenant, kind, record, verdict)` is optional: the module receives what the scanner found in the content as it
is now, and decides (hide it, open a task, nothing). Empty `findings` do not mean clean: `verdict.is_clean()` does, when
nothing was found, everything was looked at (`verdict.coverage` is `Complete`, not `Partial`: too long, out of time, a picture
nobody read), and the outside service, if turned on, answered. Do not show a hidden record again by itself because a verdict
is empty: what is hidden is no longer sent outside, so the next verdict is empty although nothing changed
(`verdict.outside` is then `NotSent`, not `Used`). Compare the version of the record inside your write transaction before you hide it: it may have just changed.

## Ask before saving

Scanning runs after the save, from events, so a broken scanner never stops anyone from saving. To ask first, keep
`context.later::<dyn ContentChecker>()` from `start`. While serving: check the caller's write permission, build a
`ContentRecord::draft`, and call `check` with your own time limit, before the write transaction. You decide what an error, a
finding, a verdict that is neither clean nor has findings, or a missing scanner means.

## Write a scanner

Take `Contents` in `start` (`let contents: Contents = context.kernel()?;`). It already knows every module, whatever the
start order.

1. Subscribe one handler to each of `contents.events()`; `contents.change(&event)` names the record, or says it is gone.
2. `contents.load(…)` reads it. The scanner's own tables keep ids and `ContentRecord::stamp()`, never the text.
3. When a tenant turns scanning on, walk `contents.kinds()` with `ids_after` and `load` in a job, storing the
   last id after each page.
4. Send an outside service only what `contents.outside_part(kind, &record)` returns, only when the tenant turned it on, and
   declare that service as a data processor (`DataProcessors`).
5. Before showing a person a title or an excerpt, load the record again and ask `contents.may_read(…)`, on top of the
   scanner's own permission. Pass on its 401 (`step_up_required`).
6. `contents.conclude(tenant, kind, id, &stamp, &verdict)` tells the owning module. `false`: the content changed since it
   was read; its event brings you back. A verdict says `Partial` until you call `Verdict::complete()`: only when every text
   and picture was read to the end, by every means the tenant turned on.

The scanner also answers for what it keeps about people. Store `record.owner_id` with each row; on `USER_DELETED`, also
while the module is dormant, delete the rows of that person: the owning module may delete records without an event of
their own. A job that read a record just before may still store its result after that event: store only what `conclude`
answered `true` for, and walk your own rows on a schedule, dropping those whose record no longer loads. If it offers `ContentChecker`, it calls
`contents.check_fields(kind, draft)?` first.

Walk everything again (step 3) when a module declares its fields another way than the last time (an upgrade changed
`here` to `outside`): no event tells it. Also use `Manifest::after_missed_events` to scan again after being turned off.

## Test

With the test kit:

```rust
assert_eq!(app.undeclared_content("shop"), Vec::<String>::new());
// After saving a record of each kind with every field filled:
assert_eq!(app.unloaded_content(&tenant, "shop").await.unwrap(), Vec::<String>::new());
```

A new input field then fails the test until someone decides how it may be read.

`app.contents()` is the handle a scanner gets. Check what leaves the server and who may be shown the record:

```rust
let contents = app.contents();
let records = contents.load(&tenant, "shop.item", &[id], Want::TextsAndPictures).await.unwrap();
let sent = contents.outside_part("shop.item", &records[0]);   // `None`: nothing may be sent
assert!(!contents.may_read(&tenant, &clerk, "shop.item", &records[0]).await.unwrap());
```

For a scanner, after it stored a result about a record of `person`, the account was deleted and all events and jobs ran:

```rust
assert_eq!(app.left_of_person("scan", person).await.unwrap(), Vec::<String>::new());
```
