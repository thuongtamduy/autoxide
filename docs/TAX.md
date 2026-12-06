# Taxes

[Tiếng Việt](TAX.vi.md)

The `tax` module computes taxes from **data**: tax categories and rates with their effective dates,
withholding rates for platforms, and rules (such as when cash register invoices are required) come
in a tax data pack, not in the code. The server ships with a pack for Vietnam. Other modules (sales,
invoices, the ledger) compute taxes through `autoxide_tax::api::TaxEngine`.

> Every rate and rule in the shipped pack carries its legal basis. Version 8 of the Vietnam pack was
> reviewed by AI on 2026-12-03 against the texts in the Official Gazette (Công báo) and the consolidated
> laws, as each legal basis says. It is not legal advice: you answer for the taxes you charge.

## The Vietnam pack

| Category | Rate | Notes |
|---|---|---|
| `vat.standard` | 10% | Law on VAT 48/2024/QH15 |
| `vat.standard_reducible` | 8% until 2026-12-31, then 10% | the 2% reduction; goods excluded from it use `vat.standard` |
| `vat.reduced_5` | 5% | |
| `vat.zero` | 0% | exports |
| `vat.exempt` | not subject | shown as "not subject to VAT", not as 0% |
| `vat.farm_produce_trade` | 5%; **not declared** when sold to an `enterprise` from 2026-01-01 | raw farm products an enterprise or cooperative buys and resells, except wood and bamboo shoots (see below) |
| `excise.beer` | special consumption tax — 65% from 2025-07-01 (Law 27/2008/QH12 as amended), then by year: 65% in 2026, 70% in 2027, 75% in 2028, 80% in 2029, 85% in 2030, 90% from 2031 — then 10% VAT on the price including it | for the producer's or importer's sales, who pay this tax (Law 66/2025/QH15 Articles 4 and 8) |

**Raw farm products resold between enterprises** (pack `vn` version 6, legal basis updated in version 7; Law
149/2025/QH15 and Decree 359/2025/ND-CP, in force 2026-01-01; reviewed by AI on 2026-12-03 against the original
texts). An enterprise, cooperative or union of cooperatives declaring VAT by credit that buys unprocessed (or
only usually pre-processed) crops, planted-forest products, livestock or aquatic products and sells them to another
enterprise, cooperative or union of cooperatives neither declares nor pays VAT on that sale; sold to anyone else it
is 5%. Put such products in `vat.farm_produce_trade` (a seller that is not an enterprise or cooperative uses
`vat.reduced_5`; a producer selling its own products uses `vat.exempt`). The pack rule `vat.not_declared` (dated
data, not code) then gives the line a VAT component with `not_declared: true`, rate `"0"` and amount 0 — neither
"not subject" nor 0% — but **only when the buyer is marked `enterprise`** (`buyer_kind` of `POST /tax/quote`,
`buyer.kind` of an invoice, `invoice_request.kind` of an order with the enterprise's 10- or 13-digit tax code).
`business` (a household business, a state agency, a buyer of unknown kind) and `consumer` pay 5%: tax not charged is
the seller's to pay, so mark a buyer `enterprise` only when certain. Totals per rate keep these lines apart; invoice
lines carry `vat_not_declared: true` and print `KKKNT`, and the SePay connector sends tax rate `-1` (`KKKNT` is the
"not declared, not paid" value of the e-invoice data standard; SePay names `-1` the same way). In `orders`, a buyer's own claim is
not proof (a 10-digit code also belongs to household businesses and state agencies), so it changes the tax only when
the shop turns on the unit setting `orders.enterprise_buyers` (off by default: such orders pay 5% like any `business`).
With it on, a shop shows the enterprise price with `GET /api/v1/orders/carts/{id}?buyer_kind=enterprise` and checks out
with `invoice_request: {"kind": "enterprise", "tax_code": …, "name": …}`; the order's invoice is taxed for the same
buyer kind, and asking for that invoice again with another kind is refused. Point-of-sale orders are taxed for a
consumer.

Withholding by marketplaces with ordering and payment, for household businesses (pack `vn` version 5, legal basis updated in
version 7; reviewed by AI on 2026-12-03 against the Official Gazette texts). Until 2026-06-30 under Decree
117/2025/ND-CP (kept by Decree 68/2026/ND-CP Article 11); from 2026-07-01 under Decree 252/2026/ND-CP Articles 43 and
44 (which replace Decree 117/2025), at the rates of the Law on VAT and the Law on personal income tax 109/2025/QH15:

| `business_line` | VAT | PIT | From |
|---|---|---|---|
| `goods` | 1% | 0.5% | 2025-07-01 |
| `services` | 5% | 2% | 2025-07-01 |
| `production_transport` (production, transport, services tied to goods) | 3% | 1.5% | 2025-07-01 |
| `other` (other business) | 2% | 1% | 2026-07-01 |
| `digital_content` (entertainment, games, films, photos, music, digital advertising) | 5% | 5% | 2026-07-01 |

Before 2026-07-01 Decree 117/2025/ND-CP has only the first three groups; a transaction outside them is withheld at
the highest rates (Article 5 clause 2 point c), so `other` and `digital_content` withhold 5% VAT and 2% PIT until
2026-06-30. Asset leasing and insurance, lottery and multi-level sales agents (PIT 5%) are not in the pack yet: do
not withhold them as `services`. A business line not in the table withholds
nothing; a platform that cannot tell the business line must withhold the
highest rate — pass that line. Businesses declare themselves: nothing is withheld.

**30% PIT reduction (2026 and 2027 tax years).** From 2026-10-29 to 2027-12-31 the PIT withheld from a
resident household business is reduced by 30% while its revenue for the calendar year in the platform's withholding
scope, this payment included, is at most 10 billion VND (Resolution 43/2026/QH16; Decree 398/2026/ND-CP Article 2
clause 4 point b, checked by AI on 2026-12-05 against the signed texts on vanban.chinhphu.vn; pack rule
`withholding.reduction`; VAT is not reduced). `POST /api/v1/tax/withholding` returns the full
components plus `reductions`, each with its `annual_revenue_cap`: the caller that tracks the seller's yearly revenue
applies it. `ledger` does: it adds every `TaxWithheld` revenue to the seller's yearly total on the platform's book
and reduces only while the total stays within the cap; the payment that goes above it and every later one that year
withhold in full, and the reduction the seller got earlier that year is theirs to pay back (Form 03). A tax profile
with `tax_resident: false` gets no reduction (a `PUT` without the field keeps the value it had). Revenue in another
currency than the year's first withholding makes the yearly total unknown: no reduction for the rest of that year. PIT withheld at the full rate before 2026-10-29 is not refunded by the
platform: the decree has no transition rule for it, and the seller adjusts their own declaration or claims the
reduction at the yearly settlement (Article 2 clause 4 point d). When the ledger starts counting (on upgrade), a seller who
already has withholding entries in the current year has an unknown yearly revenue, so nothing is reduced for them
that year (`revenue_unknown`); the next year starts clean. Stop every server of the old version before starting
this release (no rolling update): an old server books withholding without counting it, so the yearly total would
come out short ([`DEPLOY.md`](DEPLOY.md#updating-while-two-versions-run)). What revenue counts (Decree 398/2026/ND-CP
Article 2 clause 3 refers to Decree 68/2026/ND-CP Articles 4 and 5; Decree 141/2026/ND-CP changes only the 500
million threshold in Article 4, not Article 5; checked by AI on 2026-12-05 against the signed texts): the whole price
of the goods or services including surcharges, extra fees, payment discounts, rewards and sales support (also in
kind) and compensation the seller gets, whether paid yet or not, but **not** trade discounts, price reductions or
returned goods (Article 5 clause 1); instalment and deferred sales count the one-off price without interest
(clause 2 point b). The marketplace fee is not deducted. The `revenue` a caller passes with `TaxWithheld` should be
that amount; the ledger does not take refunds off the yearly total (it overstates revenue, so fewer reductions —
the safe side for the platform; the seller gets the difference back in their own settlement under Decree 68/2026
Article 12). Revenue belongs to the year goods change hands or a service is completed (Article 5 clause 3): when that
day differs from the day of the settlement, pass it as the settlement's effective date. Decree 68/2026 says nothing
about foreign-currency revenue, so the ledger does not convert it (see above: no reduction). Each ledger book is its own withholding
scope: the yearly total belongs to (book, seller, year), so a platform that moves to another book mid-year starts
that seller from zero there and does not add the old book's revenue. What core does today: computes the amount (`POST /api/v1/tax/withholding`) and books it
when a settlement asks for it (`ledger`, entry `TaxWithheld`). What it does **not** do yet (with the
marketplace module, after 1.0): withhold by itself on every payout to a household seller, issue the
withholding certificate (`withholding_certificate` exists as a document kind, nothing creates it), and
prepare the data of the declaration on the seller's behalf — a marketplace does these itself until then.

The pack is imported by itself within an hour after the server starts (and whenever an update ships a
newer one). To import it at once, or another pack:

```bash
autoxide task tax.import_pack
autoxide task tax.import_pack path=/path/to/pack.json
```

or `POST /api/v1/tax/packs` (platform staff with `tax.packs_manage`). Only a higher `version` than the
imported one is accepted; the same pack again changes nothing. `autoxide doctor` warns when a rate ends
within `AUTOXIDE_TAX_EXPIRY_WARNING_DAYS` (60) days with no rate after it — for example if the 8% rate
is extended past 2026, import a pack that says so.

## Compute taxes

```bash
curl -X POST https://api.example.com/api/v1/tax/quote \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" -H 'Content-Type: application/json' \
  -d '{"jurisdiction": "VN", "tax_point": "2026-11-17", "price_mode": "inclusive", "currency": "VND",
       "lines": [{"line_id": "1", "category": "vat.standard_reducible", "amount": {"amount": "108000", "currency": "VND"}}]}'
```

- `price_mode`: `exclusive` (amounts before taxes) or `inclusive` (taxes are split out).
- Taxes are rounded **once per rate on the whole document**, then shared between the lines: the lines
  always add up to the totals. A later stage (VAT) is computed on the price plus earlier stages
  (special consumption tax).
- `tax_point` is a calendar day, not an instant. Orders and invoices compute it with `TaxEngine::tax_date`:
  the day in the time zone of the seller's tax jurisdiction (pack rule `tax_date.time_zone`; Vietnam:
  `Asia/Ho_Chi_Minh`), else in the unit's `organizations.timezone`, else in UTC. So an order placed at
  00:30 on 1 January 2027 Vietnam time (17:30 UTC on 31 December) is taxed at the rate of 1 January. No
  rate on that day: `422 tax.rate_missing` — the engine never guesses.
- **The order's tax is an estimate; the invoice decides.** The law ties the VAT tax point to the transfer of
  ownership of goods (delivery) or the completion of a service. An order taxes at the day it is placed; its
  invoice taxes at its own issue date (`orders.invoice_timing`, `on_delivered` by default). When a rate
  changes in between, the invoice uses the new rate and the order's documents
  (`GET …/orders/me/orders/{id}/documents`) show `differs_from_order: true` — settle the difference with the
  buyer. The flag compares the tax of each line and the total, ignoring one minor unit per line of rounding (two for a line partly cancelled, which the invoice rounds again): an order
  priced without tax carries its shipping fee on the invoice as a tax-inclusive line with the tax the order already
  computed (`fixed_tax`), and an order mixing tax-inclusive and tax-exclusive prices gets an invoice whose lines keep
  their own price mode, so the invoice matches the order to the unit. When the flag is `true`, correct the
  invoice with an adjustment (`POST /api/v1/invoices/documents/{id}/adjust`) or a replacement
  (`POST /api/v1/invoices/documents/{id}/replace`). A draft invoice is re-taxed at issue
  when it was computed on another day. Adjustments and replacements keep the tax date (rate) of the invoice
  they correct. Ledger entries of orders and invoices are dated with the same tax date. `autoxide doctor`
  warns when an imported tax jurisdiction declares no `tax_date.time_zone`. Vietnam's rule cites Decree 123/2020/ND-CP
  until 2026-06-30 and Decree 254/2026/ND-CP Article 9 (time of issuing invoices) from 2026-07-01; the zone is the same.
  Article 9 clause 5 (a seller without automatic invoicing software may issue the invoice for a night sale by the next
  working day) is a deadline, not another date: core issues invoices itself, so the pack has no rule for it.
- **Cancelling a submitted e-invoice** is forbidden in Vietnam (pack rule `einvoice.cancel_after_submission`): Decree
  123/2020/ND-CP Article 19 as amended by Decree 70/2025/ND-CP until 2026-06-30, then Circular 91/2026/TT-BTC Article
  10 under Decree 254/2026/ND-CP — fix an invoice by an adjustment or a replacement (a cash register invoice only by a
  replacement). This includes an invoice with the tax authority's code that was never sent to the buyer: Article 10
  clause 1 covers every invoice with a code and offers no cancellation.
- The answer has a `snapshot` (rates and their ids, pack version, rounding, `buyer_kind`, and the pack `rules` that
  changed a tax with their legal basis): keep it with the document.
- **Invoice lines: price mode and fixed tax.** A document has a default price mode (`prices_include_tax`); a
  line can set its own (`lines[].prices_include_tax`), so one invoice can mix both. A line of a sales document can
  carry the tax its selling module already computed (`lines[].fixed_tax`, e.g. an order's shipping fee): it is kept
  when the tax computed for the line on the invoice's tax date is above zero and within one minor unit of it, and the
  fixed taxes of all such lines at that rate add up to within one minor unit of the computed ones; otherwise the
  computed tax is used (the rate changed since the sale). An exempt, non-taxable or 0% line never keeps a
  fixed tax. Lines are taxed in groups of the same price mode, rounding once per
  rate in each group; the invoice still shows, for every line, the amount before tax, the rate and the tax
  (Decree 123/2020/ND-CP Article 10 as amended by Decree 70/2025/ND-CP — check the originals). An e-invoice provider
  always receives the unit price **before tax**: for a tax-inclusive line it is the pre-tax amount divided by the
  quantity, rounded up, and the remainder (less than one minor unit per unit of quantity) is sent as the line's
  discount, so the line's pre-tax amount stays exact.

`POST /api/v1/tax/withholding` computes what a platform withholds from a payment to a seller.
MCP tools: `tax.quote`, `tax.rates`.

## Tax profiles

Each organization unit can have a tax profile — tax code (10 or 13 digits, `0101234567-001` for a
branch, or a 12-digit personal id), regime, business lines, estimated yearly revenue, legal name and
address: `PUT /api/v1/tax/profiles/{org_id}` (`tax.profiles_manage` on the unit). A unit without its own
profile uses the nearest one above it. The regime decides the invoice: `vat_credit` → VAT invoice;
`vat_direct`, `household` → sales invoice without VAT per line; `exempt` → no tax. A household business
with revenue above 1 billion VND a year issues cash register invoices at the counter until 2026-06-30
(`TaxEngine::invoice_requirements`; Decree 70/2025/ND-CP, with the threshold of Decree 68/2026/ND-CP Article 8 clause 5
as amended by Decree 141/2026/ND-CP from 2026-03-05 — "from 1 billion" before that day). From 2026-07-01 Decree
254/2026/ND-CP replaces Decrees 123/2020 and 70/2025: such a household must still use e-invoices but chooses between
invoices with the tax authority's code and cash register invoices (Article 6 clause 1 point d), so the pack no longer
requires the cash register (reviewed by AI on 2026-12-03 against the Official Gazette text).

Household businesses under Decree 68/2026/ND-CP as amended by Decree 141/2026/ND-CP (in force 2026-01-01; pack `vn`
version 5; reviewed by AI on 2026-12-03 against the Official Gazette texts; the laws let the Government set this
threshold since Law 09/2026/QH16): revenue up
to and including 1 billion VND a year pays no VAT or personal income tax for the whole 2026 tax year (rule
`household.tax_free_revenue`, from 2026-01-01, counted once per household; tax already paid or withheld by a platform
is offset or refunded — core does not do this yet), and up to 1 billion VND e-invoices are not mandatory (rule
`einvoice.not_required_below`, from 2026-03-05; its value is 1 billion VND plus one đồng because the rule compares
"below"). The 500 million VND threshold of pack version 4 was replaced from the start of the year by Decree
141/2026/ND-CP. `TaxEngine::invoice_advice` turns the profile and these rules into what to issue for a sale;
`orders` follows it: no automatic e-invoice when not required (the seller may still issue one by hand), a sales
invoice for a seller outside the VAT credit method, a cash register invoice at the counter when required, and
otherwise its own default (cash register invoice at the counter, `orders.invoice_kind` elsewhere). Unknown revenue counts as required.

## Read the data

`GET /api/v1/tax/jurisdictions`, `/categories`, `/rates?on=YYYY-MM-DD`, `/withholding-rates`, `/rules`,
`/packs` (`tax.read`).
