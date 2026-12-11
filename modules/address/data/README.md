# Administrative units data

`vn-2025/`: the Vietnamese list in force from 1 July 2025 (Decision 19/2025/QĐ-TTg) — 34 provinces / cities (28
provinces, 6 centrally governed cities), 3,321 commune-level units (2,621 communes, 687 wards, 13 special zones). Taken
from `https://provinces.open-api.vn/api/v2/?depth=2` on 2026-11-16 (a republication of the statistics office's list; the
original site was unreachable at the time), converted to `units.csv` (`level,code,name,kind,parent_code`, codes keep
leading zeros). `autoxide task address.import` without `path` imports this set; the test
`du_lieu_goc_du_34_tinh_3321_xa` checks the counts.
