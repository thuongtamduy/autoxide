# Thùng rác: xoá mềm trong một module

Xoá một bản ghi thường không nên là xoá hẳn: người dùng muốn hoàn tác, quản trị viên muốn khôi phục thứ đồng nghiệp
lỡ xoá. Kernel cho mọi module một cách làm duy nhất: bảng khai **thùng rác**, xoá là đưa dòng vào đó, dòng khôi phục
được, xoá vĩnh viễn bằng tay được, hay bị job hằng ngày dọn sau hạn giữ. Module mẫu `notes` dùng trọn vẹn
(`modules/notes`), module `files` cũng vậy.

Tiếng Anh: [`trash.md`](trash.md).

## Kernel làm gì

- **Đọc bỏ qua dòng trong thùng rác.** Trên bảng có thùng rác, `find`, `one`, `all`, `count`, `exists`, `page`,
  `select`, `with`, nối bảng và câu con chỉ thấy dòng còn sống. Module hỏi thùng rác một cách tường minh:
  `find::<R>().only_deleted()` (danh sách thùng rác) hay `.with_deleted()` (bản xuất dữ liệu cá nhân).
- **`update` chỉ đổi dòng còn sống** (`.only_deleted()` / `.with_deleted()` để đổi dòng khác).
- **`delete` xoá vĩnh viễn mọi dòng khớp, trong thùng rác hay không**: xoá dữ liệu của một người cũng dọn luôn thùng
  rác của họ.
- `tx.trash::<R>(by)` đưa dòng sống vào thùng rác (`deleted_at` = bây giờ, `deleted_by` = `by`), `tx.restore::<R>()`
  lấy dòng ra, `tx.purge::<R>()` xoá vĩnh viễn dòng trong thùng rác. Mỗi lệnh chỉ khớp dòng đúng trạng thái, nên hai
  request cùng lúc trên một dòng không thể cùng thành công.
- **Job dọn hằng ngày** xoá dòng nằm trong thùng rác quá `AUTOXIDE_TRASH_RETENTION_DAYS` ngày (mặc định 30, từ 1 tới
  3650). Job tìm dòng của mọi khách trên từng database, rồi gọi hàm xoá vĩnh viễn của chính module ở khách của từng
  dòng — event, file ở nơi lưu, hạn mức được xử lý y như khi người dùng bấm "xoá vĩnh viễn".
- **Giá trị duy nhất** chỉ thuộc dòng còn sống: ghi chú trong thùng rác không giữ tên. Khôi phục một dòng mà giá trị đã
  bị dòng sống khác lấy là vi phạm unique, module báo lỗi riêng (`notes.title_taken`). Tách và gộp khách cũng so các
  index này trên dòng sống.
- Xuất khách, backup, chép database, tách và gộp khách mang dòng trong thùng rác như mọi dòng khác, kể cả `deleted_at`.

## Bật thùng rác cho một module

**1. Migration.** Thêm hai cột, cho index của danh sách và của giá trị duy nhất chỉ phủ dòng sống; thêm một index cho
danh sách thùng rác (và job dọn):

```rust
plan.create_table(
    Table::new("notes_note")
        // … the other columns …
        .soft_delete(), // `deleted_at`, `deleted_by`, both nullable
);
plan.create_index(
    Index::unique("notes_note_owner_title_unique")
        .on("notes_note", ["tenant_id", "owner_id", "title"])
        .live_only(), // WHERE "deleted_at" IS NULL, on both databases
);
plan.create_index(
    Index::new("notes_note_trash_idx")
        .on("notes_note", ["tenant_id", "id", "deleted_at"])
        .trashed_only(),
);
```

Module chưa có hàng đợi job thì thêm `HelperTable::Jobs` vào bảng phụ: job dọn chạy trên đó.

**2. Record.** Khai `soft_delete` và hai trường:

```rust
#[derive(Record, Clone, Debug)]
#[record(table = "notes_note", scope = tenant, soft_delete)]
pub(crate) struct Note {
    // … the other fields …
    pub deleted_at: Option<Timestamp>,
    pub deleted_by: Option<Uuid>,
}
```

Derive từ chối `soft_delete` thiếu một trong hai trường, và trường `deleted_at` mà không khai `soft_delete`; lúc khởi
động kernel từ chối record của bảng có thùng rác mà không khai — không đường code nào lỡ đọc dòng đã xoá như dòng sống.

**3. Service.** Xoá là đưa vào thùng rác; khôi phục và xoá vĩnh viễn đọc thùng rác trong transaction ghi:

```rust
let trashed = tx.trash::<Note>(actor.user_id).filter(Note::ID.eq(id)).exec().await?;
if trashed == 0 { /* already gone: 404 */ }

let restored = tx.restore::<Note>().filter(Note::ID.eq(id)).returning().await?;
let purged = tx.purge::<Note>().filter(Note::ID.eq(id)).exec().await?;
let page = tenant.db().read().find::<Note>().only_deleted().filter(scope).page(Note::ID, page).await?;
```

Kiểm quyền trên dòng trong thùng rác như khi sửa nó, ghi một event cho mỗi bước (audit nhận:
`notes.note_deleted`, `notes.note_restored`, `notes.note_purged`), và quyết dòng trong thùng rác tính vào hạn mức thế
nào. Cả `notes` lẫn `files` vẫn tính dòng trong thùng rác tới khi xoá vĩnh viễn (nội dung file trong thùng rác còn
chiếm nơi lưu): khôi phục khi đó không bao giờ vượt hạn mức và không phải giữ chỗ mới, nên hai lần khôi phục cùng lúc
không làm lệch sổ; xoá vĩnh viễn mới trả chỗ.

**4. Job dọn.** Cài `autoxide_kernel::db::trash::Purge` (xoá vĩnh viễn các dòng được giao, kiểm lại trong transaction
ghi rằng mỗi dòng vẫn ở thùng rác từ trước `trashed_before`), rồi nối job của kernel:

```rust
// manifest
.schedules([Trash::schedule("notes.purge_trash")])
.cross_tenant([PURGE_TRASH_REASON]) // CrossTenant::new("notes.purge_trash", "…why…")

// start
let trash: Trash = context.kernel()?;
context.job(trash.purge_job::<Note>("notes.purge_trash", PURGE_TRASH_REASON, service.clone()))?;
```

**5. API.** Cùng các endpoint ở mọi module, cạnh endpoint của bản ghi:

| Endpoint | Tool | Permission |
| --- | --- | --- |
| `DELETE /api/v1/<module>/{id}` — đưa vào thùng rác | `delete_<record>` | như khi sửa bản ghi |
| `GET /api/v1/<module>/trash` — `Page` của `{ "<record>": …, "trash": { deleted_at, deleted_by, purge_after } }` | `list_trashed_<records>` | như khi đọc |
| `POST /api/v1/<module>/{id}/restore` | `restore_<record>` | như khi sửa |
| `DELETE /api/v1/<module>/trash/{id}` — xoá vĩnh viễn | `purge_<record>` | như khi sửa |

`Trash::trashed(deleted_at, deleted_by)` dựng phần `trash` (schema `Trashed`), `purge_after` tính từ hạn giữ.

## Dữ liệu cá nhân

Dòng trong thùng rác vẫn là dữ liệu bản cài đang giữ về một người: bản xuất dữ liệu cá nhân có nó (kèm `deleted_at`),
xoá tài khoản thì nó bị xoá vĩnh viễn (`delete` khớp cả dòng trong thùng rác). Xem
[`modules/notes/src/service.rs`](../../modules/notes/src/service.rs) (`export_notes`, `forget_user`).
