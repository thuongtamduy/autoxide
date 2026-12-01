## D-20261201-reporting-rehome-same-database · Dời kho báo cáo giữa hai gốc cùng database: một transaction, không đổi khoá chính — 2026-12-01 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: Khi job `reporting.rehome` dời số liệu giữa kho của hai khách gốc KHÁC nhau mà hai kho nằm trên CÙNG một
database (cùng placement), module xoá số liệu ở kho cũ rồi chèn ở kho mới trong MỘT transaction, qua handle mọi khách
của database đó (`ControlPlane::all_tenants_in(placement_database(…))`); mọi câu trong transaction tự lọc theo khách
gốc của nó (`tenant_id = <gốc>`). Hai kho ở hai database thì giữ cách cũ: chèn ở kho mới (trùng thì bỏ qua) rồi xoá ở
kho cũ. Khoá chính của `reporting_facts` (`id`) và các bảng không đổi; không có migration.

Lý do: khoá chính của `reporting_facts` chỉ là `id` (bằng id của số liệu cục bộ), nên khi hai kho chung một bảng, bản
chèn ở kho mới luôn trùng dòng cũ và bị bỏ qua, rồi dòng cũ bị xoá — mất số liệu ở cả hai bên, nhật ký vẫn ghi
`moved_facts` như đã dời. Ca này xảy ra được dù kernel cấm tách / gộp vào chính database của khách nguồn: khách con ở
database riêng tách một nhánh thành khách gốc mới trên database của gốc cũ (test e2e
`reporting_rehomed_between_two_roots_on_the_same_database`, SQLite và Postgres). Một transaction trên một database là
nguyên tử trên cả hai database, không cần đổi bảng.

Đã cân nhắc: đổi khoá chính thành `(tenant_id, id)` (mở rộng rồi thu hẹp theo `migration-safety`; SQLite phải dựng lại
bảng — nặng và rủi ro hơn nhiều cho một ca hiếm); cấp id mới cho bản ở kho mới (đẩy lại số liệu cục bộ sau đó sẽ đếm
hai lần, vì kho dùng id để chống trùng); xoá trước rồi chèn ở hai transaction (chết giữa hai bước là mất số liệu).
