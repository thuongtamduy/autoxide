## D-20261201-sqlite-local-until-1-0 · Tới bản 1.0: trên máy chỉ test SQLite, Postgres để CI; gom một lần push — 2026-12-01 — chủ dự án quyết

Chủ đề: Quy trình, gate, lộ trình

Quyết định: Từ nay tới khi phát hành bản 1.0:

1. Agent chạy trên máy chỉ các bài test của crate đang sửa trên **SQLite**; **không** chạy chúng trên Postgres trên
   máy nữa. Postgres do CI của PR `develop` → `main` kiểm (CI chạy đủ hai database; quy trình nhánh `develop`:
   D-20261201-develop-branch). Luật số một không đổi: code vẫn phải chạy trên cả hai database, test mới vẫn phải chạy
   trên cả hai; chưa có CI xanh (gồm Postgres) thì không merge vào `main`.
2. Gom các sửa vào **một lần push** (mỗi push có CI chạy lại toàn bộ); chỉ sửa mô tả PR thì sửa qua API.
3. **Kiểm độc lập giữ nguyên** cho thay đổi chạm tiền, dữ liệu cá nhân và các nhóm D-20261129-faster-pre-1-0 đã nêu.

Gate đầy đủ (`./gate.sh`, cả hai database) vẫn bắt buộc xanh trước khi phát hành (D-300).

Lý do: CI đang nghẽn (nhiều PR song song, mỗi PR 10–20 job); chạy test Postgres trên máy cho mỗi lần sửa tốn thêm
10–20 phút mỗi PR, mà CI vẫn chạy lại đúng các bài đó. Lỗi riêng của Postgres vẫn bị CI bắt trước khi merge; giá
phải trả chỉ là phát hiện muộn hơn một lượt CI.

Đã cân nhắc: bỏ hẳn test trên máy (để CI bắt mọi lỗi) — loại: một lượt CI đỏ tốn 1–2 giờ, còn test SQLite trên máy
bắt phần lớn lỗi trong vài phút (vd lỗi khởi động của record khi chuyển `customers`). Bỏ kiểm độc lập để nhanh hơn —
loại: chủ dự án giữ nó cho tiền và dữ liệu cá nhân.

Thay: phần "Viết hay sửa code chạm database thì chạy riêng bài test đó trên Postgres trong lúc làm" của D-263; phần
"(bài chạm database thêm trên Postgres nếu nhanh)" của D-20261126-no-local-full-tests — tới bản 1.0
