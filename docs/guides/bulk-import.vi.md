# Nhập dữ liệu hàng loạt: file CSV và Excel

Đưa nhiều bản ghi vào cùng lúc — khách chuyển từ hệ thống cũ sang, một bảng giá, một danh sách liên hệ — từ file CSV
hay Excel (`.xlsx`). Module nào cũng làm được theo cùng một cách: module khai một **importer** (các cột nó đọc và
permission cần có), phần còn lại do lõi lo: giữ file, đọc từng dòng ở nền, kiểm từng dòng, ghi theo lô, tiến độ, huỷ,
và lỗi của từng dòng.

Tiếng Anh: [`bulk-import.md`](bulk-import.md).

> **Trước khi bắt đầu: cần một module có importer.** Lõi đọc file, còn importer do module khai. Chưa module chính thức
> nào của binary và image phát hành khai importer, nên trên máy chủ chuẩn `GET /api/v1/kernel/imports/importers` trả
> `"data": []`. Ví dụ dưới đây dùng importer `notes.notes` của module mẫu `notes`, mặc định không đăng ký. Muốn thử thì
> build từ mã nguồn ([`BUILD-FROM-SOURCE.vi.md`](../BUILD-FROM-SOURCE.vi.md)) có đăng ký `notes`: thêm
> `Box::new(autoxide_notes::module())` vào cuối `all()` trong `crates/app/src/modules.rs`, và chuyển dòng
> `autoxide-notes.workspace = true` trong `crates/app/Cargo.toml` từ `[dev-dependencies]` sang `[dependencies]`. Module
> của bạn có importer theo cùng cách: xem [Cho module có importer](#cho-module-có-importer-cho-người-phát-triển).

## Một lượt nhập chạy thế nào

1. Bạn gửi file kèm key của importer. Chưa có gì được ghi: máy chủ giữ file và trả `201` cùng lượt nhập, trạng thái
   `queued`.
2. Một job nền đếm số dòng và kiểm dòng tiêu đề, rồi đọc file từng dòng. Mỗi dòng được kiểm trước theo kiểu cột đã
   khai, rồi bởi module đúng như endpoint của chính nó kiểm (permission của bạn ở đơn vị tổ chức của dòng, giá trị
   không trùng, hạn mức gói). Dòng hợp lệ được ghi theo lô 500 dòng, mỗi lô một transaction ngắn cùng với tiến độ của
   lượt nhập.
3. Lượt nhập kết thúc `succeeded` (đã đọc hết mọi dòng; có thể có dòng lỗi) hay `failed` (không đọc được file, thiếu
   cột bắt buộc, file quá nhiều dòng). File bị xoá ngay khi lượt nhập kết thúc.

Với `dry_run=true`, các dòng được kiểm và báo lỗi nhưng không ghi gì: kiểm file trước, sửa, rồi mới nhập thật.

Máy chủ dừng giữa chừng thì lượt nhập đi tiếp sau lô cuối đã lưu: không dòng nào bị ghi hai lần. Một lô bị module từ
chối vì một dòng (trùng, ngoài phạm vi của bạn) được ghi lại từng dòng một, nên chỉ dòng đó lỗi.

File: CSV mã UTF-8 (có hay không có BOM, như Excel lưu kiểu "CSV UTF-8"), ô cách nhau bằng `,` hoặc `;`, tên cột ở
dòng đầu; hoặc `.xlsx`, sheet đầu tiên, tên cột ở dòng không trống đầu tiên. Dòng trống bị bỏ qua. Giới hạn (cấu hình
của máy chủ): `AUTOXIDE_IMPORT_MAX_BYTES` (20 MiB), `AUTOXIDE_IMPORT_MAX_ROWS` (100 000 dòng),
`AUTOXIDE_IMPORT_MAX_ERRORS` (giữ 10 000 lỗi dòng). Lượt nhập và lỗi của nó bị xoá sau
`AUTOXIDE_IMPORT_RETENTION_DAYS` (30 ngày).

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## Bạn được chạy importer nào

Người đã đăng nhập xem được các importer mà mình có permission, mỗi importer kèm các cột nó đọc (`name`, `type`,
`required`, `max_length`, `description`):

<!-- example: list-importers -->
```bash
curl -sS "$API/api/v1/kernel/imports/importers" -H "Authorization: Bearer $TOKEN"
```

Kiểu cột: `text`, `integer` (số nguyên; tiền là số nguyên theo đơn vị nhỏ nhất), `boolean` (`true` / `false`, cả `1` /
`0`, `yes` / `no`), `date` (`YYYY-MM-DD`; ô ngày của Excel đọc thành ngày), `timestamp` (RFC 3339,
`2026-12-10T08:30:00Z`) và `uuid`. Tải file mẫu CSV có dòng tiêu đề:

```bash
curl -sS "$API/api/v1/kernel/imports/importers/notes.notes/template" -H "Authorization: Bearer $TOKEN" -o notes.csv
```

Hay tự viết một file nhỏ để thử (`org_id` để trống: đơn vị tổ chức duy nhất của bạn):

```bash
printf 'title,body,org_id\nFirst note,Imported from a file,\nSecond note,,\n' > notes.csv
```

## Bắt đầu một lượt nhập

Gửi nguyên file làm thân request (không phải form multipart). `importer` là bắt buộc; `dry_run`, `name` (giữ để bạn
tra), `format` (`csv` hay `xlsx`, bỏ trống thì đoán từ nội dung) và `mapping` là tuỳ chọn:

```bash
curl -sS -X POST "$API/api/v1/kernel/imports?importer=notes.notes&dry_run=true&name=notes.csv" \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)" \
  -H 'Content-Type: text/csv' --data-binary @notes.csv
```

File bạn đã tải lên bằng module `files` (`POST /api/v1/files/uploads`, rồi `complete`) được nhập theo id, không gửi
thân request. File chỉ được đọc khi chính bạn tải xuống được nó (file của bạn, hay có `files.manage`); file chưa quét
virus xong thì bị từ chối:

```bash
curl -sS -X POST "$API/api/v1/kernel/imports?importer=notes.notes&file_id=$FILE" \
  -H "Authorization: Bearer $TOKEN" -H "Idempotency-Key: $(uuidgen)"
```

Tiêu đề trong file khớp cột cùng tên, không phân biệt hoa thường. Khi file đặt tên cột khác, `mapping` là một object
JSON từ tiêu đề của bạn sang cột của importer, mã hoá URL: `mapping={"Note title":"title","Text":"body"}`. Mapping
nêu cột importer không có thì trả `422`.

Từ chối trước khi giữ gì: `403` `permission_denied` khi thiếu permission của importer, `404`
`import_importer_not_found` khi không module nào đang cài có importer đó, `413` `import_too_large`, `422` khi file
trống hay tham số sai. Gửi lại cùng `Idempotency-Key` sau lỗi mạng: bạn nhận lại đúng lượt nhập đó, không thành lượt
thứ hai.

## Theo dõi và đọc lỗi

```bash
curl -sS "$API/api/v1/kernel/imports/$IMPORT" -H "Authorization: Bearer $TOKEN"
```

`status` là `queued`, `running`, `succeeded`, `failed` hoặc `cancelled`; `total_rows`, `rows_read`, `rows_valid`,
`rows_failed` và `rows_written` cho biết tiến độ; `error` (`code`, `message`) cho biết vì sao cả lượt hỏng, vd
`import_missing_columns`, `import_too_many_rows`, `import_unreadable_file`.

Lỗi, theo thứ tự dòng — `row` là dòng trong file (dòng tiêu đề là dòng 1), `column` là cột của importer (`null` khi cả
dòng bị từ chối), `code` và `message` nói phải sửa gì:

```bash
curl -sS "$API/api/v1/kernel/imports/$IMPORT/errors" -H "Authorization: Bearer $TOKEN"
curl -sS "$API/api/v1/kernel/imports/$IMPORT/errors/download" -H "Authorization: Bearer $TOKEN" -o errors.csv
```

File CSV có các cột `row`, `column`, `code`, `message`. Ô mà bảng tính sẽ chạy như công thức (bắt đầu bằng `=`, `+`,
`-`, `@`, tab hay ký tự xuống dòng CR) được thêm `'` phía trước.

## Danh sách và huỷ

Bạn thấy các lượt nhập của chính mình; có `kernel.imports.manage` thì thấy mọi lượt nhập của khách mình. Không ai thấy
lượt nhập của khách khác.

<!-- example: list-imports -->
```bash
curl -sS "$API/api/v1/kernel/imports" -H "Authorization: Bearer $TOKEN"
```

Huỷ một lượt nhập chưa kết thúc: nó dừng trước lô kế tiếp. Dòng đã ghi vẫn giữ; file bị xoá. Huỷ lượt đã kết thúc thì
trả `409` `import_not_cancellable`.

```bash
curl -sS -X POST "$API/api/v1/kernel/imports/$IMPORT/cancel" -H "Authorization: Bearer $TOKEN"
```

Bắt đầu, kết thúc và huỷ lượt nhập ghi các event `kernel.import_created`, `kernel.import_finished` và
`kernel.import_cancelled`, audit log giữ lại.

## Từ agent AI (MCP)

Cùng service, cùng cách kiểm: `kernel.list_importers`, `kernel.create_import` (file CSV dạng chữ ở `content`, file
bất kỳ dạng base64 ở `content_base64` trong giới hạn kích thước request MCP, hay file đã tải lên theo `file_id`), `kernel.get_import`,
`kernel.list_imports`, `kernel.list_import_errors` và `kernel.cancel_import`.

## Cho module có importer (cho người phát triển)

Khai importer trong manifest, và đăng ký phần kiểm và ghi một dòng ở `start`. Module mẫu `notes` làm đúng như vậy
(`modules/notes/src/import.rs`):

```rust
use autoxide_kernel::unstable::imports::{
    ColumnKind, ImportBatch, ImportColumn, ImportContext, ImportHandler, ImportRow, Importer,
};

const COLUMNS: [ImportColumn; 3] = [
    ImportColumn::text("title", "Title of the note, unique among your notes.").required().max_length(200),
    ImportColumn::text("body", "Text of the note.").max_length(10_000),
    ImportColumn::new("org_id", ColumnKind::Uuid, "Organization unit of the note."),
];

pub(crate) const NOTES_IMPORT: Importer =
    Importer::new("notes.notes", "Notes, one per row.", NOTES_WRITE, &COLUMNS);

// In `manifest`:  .importers([NOTES_IMPORT])
// In `start`:     context.import_handler(&NOTES_IMPORT, Arc::new(NotesImport(service.clone())))?;

struct NotesImport(Arc<NoteService>);

#[autoxide_kernel::async_trait]
impl ImportHandler for NotesImport {
    type Row = PreparedNote;

    // One row, already typed: run the same checks as the endpoint, report every problem at once.
    async fn check(&self, context: &ImportContext, row: &ImportRow) -> Result<PreparedNote, Error> {
        let input = NewNote { title: row.text("title").unwrap_or_default().to_owned(), /* … */ };
        let note = prepare(context.tenant(), context.principal(), input, Uuid::now_v7())?; // lengths, unit
        // … then the caller's write permission at the note's unit, and a title not taken yet.
        Ok(note)
    }

    // Before the transaction: reserve quota for the batch under its stable name.
    async fn before_write(&self, context: &ImportContext, batch: &ImportBatch, rows: &[PreparedNote])
        -> Result<(), Error> { /* reserve(rows.len(), batch.reference()) */ Ok(()) }

    // In the kernel's write transaction: the same function the endpoint uses (row, event, checks).
    async fn write(&self, context: &ImportContext, transaction: &TenantTx, rows: Vec<PreparedNote>)
        -> Result<(), Error> {
        for note in rows {
            self.0.insert_in(transaction, context.tenant(), context.principal(), note).await?;
        }
        Ok(())
    }

    // After it: confirm the reservation if it committed, release it if not.
    async fn after_write(&self, context: &ImportContext, batch: &ImportBatch, committed: bool)
        -> Result<(), Error> { Ok(()) }
}
```

- Key là `<module>.<loại>`; permission là một permission của chính module; tên cột viết thường. Khai sai thì máy chủ
  không khởi động.
- `check` chạy ngoài mọi transaction; trả `Error::validation` với một `FieldError` cho mỗi cột (field là tên cột),
  hay lỗi khác cho cả dòng. Lỗi máy chủ (5xx) làm job thử lại sau.
- `write` không được commit transaction và không được gọi mạng. Ghi qua đúng các hàm service mà endpoint của module
  dùng, để nhập không làm được điều endpoint không làm được.
- `context.principal()` là người bắt đầu lượt nhập, với permission họ có lúc đó; kiểm lại permission ở đơn vị của dòng
  bên trong `write`, như endpoint làm.
- `ImportBatch::reference()` giữ nguyên khi lượt nhập bị dừng thử lại lô đó: dùng làm reference khi giữ chỗ hạn mức, để
  lần thử lại không giữ chỗ hai lần.
