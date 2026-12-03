- Module `tax`: pack `vn` version 8 raises the special consumption tax on beer by year as Law 66/2025/QH15
  sets it (70% in 2027 up to 90% from 2031); version 7 kept 65% with no end date.
- Module `catalog`: the restricted-goods pack `vn` follows the Law on Investment 143/2025/QH15 from 2026-03-01
  (e-cigarettes and heated tobacco, banned since 2025, national treasures and the export of antiques prohibited) and
  Law 24/2026/QH16 (nitrous oxide for inhaling prohibited from 2027-01-01); alcohol no longer needs a retail licence from 2026-07-01 and tobacco needs none from
  2026-05-20 to 2027-02-28 (Government Resolution 66.18/2026/NQ-CP); selling tobacco on e-commerce
  platforms is prohibited from 2027-07-01. Reload it with `autoxide task catalog.load_restrictions`.
- Module `compliance`: rules `moit.checklist.sales` / `.platform` version 4 cite Decree 248/2026/ND-CP as published in the
  Official Gazette (selling before the website is confirmed: Articles 23 and 25) instead of the repealed Decree 52/2013/ND-CP.
