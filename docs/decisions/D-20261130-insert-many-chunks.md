## D-20261130-insert-many-chunks · `insert_many` chia lô 10 000 giá trị mỗi câu, bọc savepoint — 2026-11-30 — agent quyết

Chủ đề: Database, dữ liệu, job, event

Quyết định: `Tx::insert_many` của lớp `db` (kể cả upsert `on_conflict_update` / `on_conflict_do_nothing`) gửi danh
sách dài thành nhiều câu `INSERT`, mỗi câu tối đa 10 000 giá trị gắn (số dòng = 10 000 / số cột, ít nhất 1). Có
từ hai câu trở lên thì chạy trong `SAVEPOINT kernel_insert_many` trên transaction của người gọi: lỗi ở câu nào thì
`ROLLBACK TO SAVEPOINT` gỡ mọi câu trước rồi trả lỗi: không dòng nào còn lại và transaction dùng tiếp được trên cả
hai database (Postgres thoát trạng thái lỗi). Upsert có điều kiện khách (`on_conflict_update` trên handle của khách)
cũng chạy trong savepoint kể cả khi chỉ một câu: câu đó chạy xong nhưng bỏ dòng va khách khác, phải gỡ cả các dòng nó
đã ghi. Danh sách thường vừa một câu thì không mở savepoint: lỗi thì không dòng nào được ghi, nhưng trên Postgres
transaction hỏng (25P02) và chỉ còn rollback được, SQLite thì vẫn dùng tiếp — như trước thay đổi này. Không chạy hai
`exec` song song trên cùng một `Tx` (savepoint trùng tên). Số dòng trả về là tổng các câu;
upsert có điều kiện khách kiểm "đổi đủ số dòng gửi" theo từng câu; dòng của khách khác bị từ chối trước khi gửi câu nào.

Lý do: một câu gom mọi dòng vượt trần tham số của SQLite (32 766) sớm hơn Postgres (65 535): cùng đầu vào, một
database lỗi 500, database kia chạy — trái Luật số một. 10 000 thấp hơn cả hai trần, chừa chỗ cho giá trị mà
`ON CONFLICT … WHERE tenant_id = …` thêm, giữ chữ câu xa trần 1 000 000 byte của SQLite, và các lô đầy lặp cùng chữ
câu nên prepared statement được dùng lại. `insert_many` chỉ có trên `Tx` (luôn là transaction ghi), nên không có ca
"tự commit từng câu"; savepoint là cái giữ tính trọn vẹn của riêng lệnh này khi người gọi bắt lỗi rồi đi tiếp.

Đã cân nhắc: trần sát giới hạn SQLite (~32 000) — ít câu hơn nhưng không chừa chỗ, đo không nhanh hơn rõ; đọc trần
lúc chạy từ database — thêm một truy vấn và khác nhau giữa bản SQLite; để module tự chia lô — mỗi module viết lại
một cách, dễ quên; mở transaction con của sea-orm — đi vòng qua chốt chặn khách lúc chạy của `Connection`.
