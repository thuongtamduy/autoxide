# Legal review, round 2 — 2026-12-04

[Tiếng Việt (full report)](README.md)

> **Note, 2026-12-09:** this report was written while the repository still had the business modules (`compliance`, `tax`,
> `ledger`, `invoices`, `orders`, `content`, `ai`…). They were removed (their code stays in the Git history and on the
> branch `claude/archive-modules-2026-12-09`); the files `docs/COMPLIANCE.md`, `docs/TAX.md`, `docs/AI.md`… named below no
> longer exist. The report is kept as the record of the review; what still applies to the core is personal data of
> accounts, notifications and data residency.

> **Reviewed by AI on 2026-12-04 — not legal advice.** An AI session played a technology lawyer (personal data,
> e-commerce, cybersecurity, intellectual property, AI) and a Vietnamese tax and e-invoice specialist. This is the round
> before the release candidate. Most official portals refused automated access, so each point says whether the signed or
> consolidated official text, a full-text copy, or only secondary sources (law firms, press) were read. Check every
> conclusion against the original texts with a qualified professional before you rely on it.

Scope: the core and modules on `develop` on 2026-12-04 (commit `23b4012f5`). The round re-checked every round 1 finding
([`../review-2026-11-r1/`](../review-2026-11-r1/README.en.md)), the legal bases in the decision log and the dated legal
data (compliance rules, tax pack, promotion limits, restricted goods), then looked for texts issued or coming into force
around 1.0. Full table, legal bases and links: the Vietnamese report.

## Fixed in this round (data and docs; the only code change is the order of the `newsletter` footer)

- **Advertising SMS label.** Decree 91/2020/ND-CP Articles 15 and 18 (signed text) allow only `[QC]` or `[AD]` in first
  position; the rule sent `QC ` without brackets. Rule `notifications.marketing_labels` version 2 uses `[QC] `.
- **3 messages / 3 emails per 24 hours** (Article 13 clause 5) recorded in `notifications.send_windows` version 2 (no code
  enforces it yet outside `newsletter`).
- Documentation of: data localisation for Vietnamese enterprises under the Cybersecurity Law 116/2025/QH15 and Decree
  333/2026/ND-CP; the cross-border transfer assessment that small businesses are **not** exempt from (Law 91/2025/QH15
  Articles 20, 38); where and how the 72-hour breach report goes; the children's data article (Law 91/2025 Article 24);
  AI transparency under the Law on Artificial Intelligence 134/2025/QH15 and Decree 142/2026/ND-CP; the sender details and
  refusal confirmation required for advertising email.
- **Newsletter footer:** the sender's details now come right before the refusal part, as Article 19 clause 2 requires
  (they came after the unsubscribe link).

## Still open

| Id | Level | Finding |
| --- | --- | --- |
| R2-2 | **blocks 1.0** | Advertising SMS carry no refusal instructions, and no confirmation is sent after someone refuses (Decree 91/2020 Articles 16 and 20, in force). Documented for operators; needs code in `notifications` / `newsletter`. |
| R2-3 | should fix | Enforce 3 advertising SMS / emails per recipient per 24 hours across modules. |
| R2-4 | should fix | Copyright notice-and-takedown for hosted content: the case flow can hide and restore a target but lacks the counter-notice step, deadlines in hours (72 hours to remove temporarily or to restore) and the final removal after 10 working days (Decree 17/2023 as amended by Decree 134/2026, Articles 113–114, consolidated official text). |
| R2-5 | should fix | `doctor` warning when a Vietnamese tenant has no `VN` data residency; decide IP log retention (Decree 333/2026 mentions ≥ 12 months). |
| R2-6 | should fix | Processors abroad (AI, mail, SMS, storage) are not added to the processing register by themselves (code planned after 1.0). |
| R2-7 | should fix | Promotion data stricter than Decree 239/2026 (120-day cap and most notifications removed) — read the official text, import a new pack. |
| R2-8 | should fix | Review hiding reason `unrelated` goes beyond the legal exception (Consumer Protection Law 19/2023 Article 10 clause 3 point c: only reviews that break the law or social ethics). |
| R2-9 | should fix | Resolution 43/2026/QH16: 30% personal income tax reduction for 2026–2027 — check whether it applies to platform withholding. |
| R2-10 | should fix | Sensitive data under Decree 356/2025 Article 4 includes online activity history, location and bank data — reclassify, separate consent for account-linked analytics. |
| R2-11 | should fix | Special consumption tax on sugary drinks 8% from 2027-01-01, 10% from 2028 (Law 66/2025) — new tax pack category, independent review. |
| R2-12 | should fix | Labelling: Decree 37/2026 replaced Decree 43/2017 on 2026-01-23 — update the restricted-goods pack. |
| R2-13 | should fix | AI risk classification and the 2027-03-01 transition (Law 134/2025 Articles 9–10, 35). |
| R2-14 | should fix | Seller e-identification from 2027-01-01 and Decree 320/2026 (VNeID) — not confirmed in the text. |

## Checked and still right

The 2% VAT reduction ends on 2026-12-31 with no extension found (re-check on 30–31 December); e-invoices under Decree
254/2026 and Circular 91/2026 cannot be cancelled; the 1 billion VND household threshold; marketplace withholding under
Decree 252/2026; the yearly beer excise rates; Decree 248/2026 checklist and seller fields; money never held for buyers
(Decree 52/2024 unchanged); 10-year retention of accounting documents.
