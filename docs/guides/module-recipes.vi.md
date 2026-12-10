# Sổ công thức cho module

Các bước ngắn để mở rộng một module từng phần, bắt đầu từ [module đầu tiên](first-module.vi.md). Mỗi công thức trỏ tới
code thật trong repo mà gate build và test: chép hình dạng từ đó. Luật đằng sau ở
[`docs/MODULE_GUIDE.vi.md`](../MODULE_GUIDE.vi.md) và `CLAUDE.md`.

Tiếng Anh: [`module-recipes.md`](module-recipes.md).

## Thêm bảng hay trường

1. Một record: struct `#[derive(Record)]` có `id` (UUIDv7) và `tenant_id`, liệt kê trong `Manifest::records` —
   [`modules/notes/src/entity.rs`](../../modules/notes/src/entity.rs).
2. Một migration có `up` và `down`, bảng tên `<module>_…`, liệt kê trong `Manifest::migrations` —
   [`modules/notes/src/migration/m0001_create_note.rs`](../../modules/notes/src/migration/m0001_create_note.rs).
3. Trường mới sau một bản phát hành là một migration MỚI `m0002_…` (không sửa migration đã phát hành); thêm cột cho
   phép NULL hay có mặc định: `plan.alter_table(Alter::table("<bảng>").add_column(schema::uuid_null("<cột>")))`.
4. Đọc và ghi qua `tenant.db()` trong service, không bao giờ trong handler.

## Thêm danh sách

1. Service: `tenant.db().read().find::<T>().filter(…).page(T::ID, &page)` — `NoteService::list` trong
   [`modules/notes/src/service.rs`](../../modules/notes/src/service.rs). Cột sắp xếp cần index khớp.
2. Handler: nhận `Query<PageQuery>`, trả `Page<T>` (mọi danh sách là một trang) — `list_notes` trong
   [`modules/notes/src/http.rs`](../../modules/notes/src/http.rs).
3. Hướng dẫn cho người gọi: [pagination.vi.md](pagination.vi.md).

## Thêm permission

1. Khai `Permission::new("<module>.<việc>", "…")` và liệt kê trong `Manifest::permissions` —
   [`modules/notes/src/permissions.rs`](../../modules/notes/src/permissions.rs).
2. Trong handler nhận `principal: Principal`, gọi `principal.require(&PERMISSION)?`, và viết
   `permission = "<module>.<việc>"` trong `#[endpoint(…)]` thay cho `public`.
3. Kiểm bằng permission, không bằng tên role.

## Thêm việc nền (job)

1. Một `JobHandler` (chạy hai lần vẫn đúng: job được retry) đăng ký trong `start` bằng
   `context.job(JobRegistration::new(NAME, handler))`; việc lặp lại thì khai thêm trong `Manifest::schedules` —
   `purge::PURGE` trong [`modules/notifications/src/lib.rs`](../../modules/notifications/src/lib.rs).
2. Service xếp job khi việc chờ được, để request trả lời nhanh. Module ở repo riêng:
   [`examples/external-module/bookmarks/src/retention.rs`](../../examples/external-module/bookmarks/src/retention.rs).

## Thêm tool MCP

1. `Tool::new(…)` cùng permission với endpoint REST, gọi cùng hàm của service (không có logic riêng), đăng ký bằng
   `context.tools(…)` — [`modules/notes/src/tools.rs`](../../modules/notes/src/tools.rs).
2. Tool trả danh sách dùng cùng tham số `limit` / `cursor` và trả `pagination` như REST.
3. Chạy `cargo xtask regen` để `docs/mcp-tools.json` và `docs/openapi.json` khớp code.

## Sau mỗi công thức

Viết test cạnh thay đổi (`TestDatabase::run`, hay `TestApp::builder` cho HTTP và MCP — xem `src/tests.rs` của khuôn),
thêm câu tiếng Việt cho mỗi `code` lỗi mới trong `locales/vi.json`, và chạy `./gate.sh --quick`.
