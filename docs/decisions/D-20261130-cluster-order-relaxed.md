## D-20261130-cluster-order-relaxed · Chuyển module sang lớp kernel không còn theo thứ tự cụm — 2026-11-30 — agent quyết

Chủ đề: Kiến trúc module và kernel

Quyết định: từ cụm 3, module chuyển sang lớp của kernel **không cần chờ module nó dùng chuyển trước**. Ràng buộc
còn lại: (1) `shipping` và `ghn` chuyển trong cùng một PR (trait `Carrier` của `shipping::api` nhận
`axum::http::HeaderMap`); (2) module cần năng lực kernel chưa có (khảo sát `docs/research/clusters-4-7.md`: tổng hợp
theo nhóm K1 — `analytics`, `reporting`, `orders`, `catalog`, phần tài liệu của `compliance`; biểu thức K2 —
`customers`, `support`, `compliance`, `catalog`) chờ PR kernel đó; (3) không chuyển một module trong lúc một phiên khác
đang sửa nó (vd `ledger`, `invoices`, `plans`, `bookings` chờ PR G15 #690 merge). Số PR module chạy song song do phiên
điều phối chọn theo sức kiểm độc lập và máy. Mỗi PR vẫn bỏ **hết** phụ thuộc thư viện bọc của module nó chuyển, baseline
chỉ giảm.

Lý do: thứ tự cụm (D-20261128-library-layer-plan mục 7) đặt ra để `api` của bên cung cấp đã dùng handle `db` khi bên
dùng chuyển. Khảo sát ngày 30/11/2026 (đo lại bởi phiên điều phối): `api` của mọi module còn lại không lộ kiểu
database hay transaction nào (không `sea_orm`, `ConnectionTrait`, `DatabaseTransaction`); thứ còn lộ là derive
`utoipa::ToSchema` (sinh tài liệu, kernel `Schema` bọc lại), `jiff` ở `ledger::api` và `HeaderMap` ở `shipping::api`.
Vì vậy bên dùng chuyển trước bên cung cấp không phải viết lại hai lần. Giữ thứ tự cũ thì 18 module xếp hàng sau `auth`
(module lớn nhất, 4 PR nối tiếp) dù không phụ thuộc gì về kiểu.

Đã cân nhắc: giữ thứ tự cụm (an toàn nhưng chậm, phần lớn thời gian chỉ một PR module chạy); chỉ nới cho module có mọi
phụ thuộc đã chuyển (cách dùng cho `tax` — đúng nhưng vẫn chặn gần hết vì hầu như mọi module dùng `compliance` hay
`notifications`).

Thay: phần "từ cụm 3 theo thứ tự" của D-20261128-library-layer-plan mục 7
