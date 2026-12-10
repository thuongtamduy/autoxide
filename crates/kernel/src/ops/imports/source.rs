//! Reading the rows of an uploaded file, one at a time: CSV straight from the pieces kept in the database (one piece
//! in memory at a time), `.xlsx` (first sheet) from a temporary file the run writes and deletes, read cell by cell
//! on a blocking thread.

use std::io::Write as _;

use calamine::{DataRef, Reader as _};
use tokio::sync::mpsc;
use uuid::Uuid;

use super::csv::CsvReader;
use super::rows::ChunkRow;
use crate::db::Queries as _;
use crate::error::Error;
use crate::tenancy::TenantContext;

/// Size of one piece of an uploaded file in `kernel_import_chunks`.
pub(crate) const CHUNK_BYTES: usize = 256 * 1024;

/// Kinds of file an import reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Csv,
    Xlsx,
}

impl Format {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Xlsx => "xlsx",
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "csv" => Some(Format::Csv),
            "xlsx" => Some(Format::Xlsx),
            _ => None,
        }
    }

    /// The format of a file starting with `head`: a ZIP archive is `.xlsx`, anything else is read as CSV.
    pub(crate) fn sniff(head: &[u8]) -> Self {
        if head.starts_with(b"PK\x03\x04") { Format::Xlsx } else { Format::Csv }
    }
}

/// A row of the file: its number (the sheet's row number; for CSV, the record number) and its cells.
pub(crate) type SourceRow = (u64, Vec<String>);

/// The rows of one uploaded file, in order.
pub(crate) struct RowReader(Inner);

enum Inner {
    Csv { tenant: TenantContext, import_id: Uuid, next_seq: i32, reader: CsvReader, done: bool },
    // Luồng chặn đọc file tạm gửi dòng qua kênh có giới hạn: bỏ `RowReader` (huỷ, lỗi) thì luồng dừng và xoá file.
    Xlsx { rows: mpsc::Receiver<Result<SourceRow, Error>> },
}

impl RowReader {
    /// Opens the file of run `import_id` of `tenant`.
    /// `max_bytes` (`AUTOXIDE_IMPORT_MAX_BYTES`) bounds what an `.xlsx` may unpack to.
    pub(crate) async fn open(
        tenant: &TenantContext,
        import_id: Uuid,
        format: Format,
        max_bytes: usize,
    ) -> Result<Self, Error> {
        match format {
            Format::Csv => Ok(RowReader(Inner::Csv {
                tenant: tenant.clone(),
                import_id,
                next_seq: 0,
                reader: CsvReader::new(),
                done: false,
            })),
            Format::Xlsx => open_xlsx(tenant, import_id, max_bytes).await,
        }
    }

    /// The next row, `None` at the end of the file.
    pub(crate) async fn next(&mut self) -> Result<Option<SourceRow>, Error> {
        match &mut self.0 {
            Inner::Csv { tenant, import_id, next_seq, reader, done } => loop {
                if let Some(row) = reader.pop() {
                    return Ok(Some(row));
                }
                if *done {
                    return Ok(None);
                }
                match chunk(tenant, *import_id, *next_seq).await? {
                    Some(data) => {
                        reader.feed(&data)?;
                        *next_seq += 1;
                    }
                    None => {
                        reader.finish()?;
                        *done = true;
                    }
                }
            },
            Inner::Xlsx { rows } => rows.recv().await.transpose(),
        }
    }
}

/// Piece `seq` of the file of run `import_id`.
async fn chunk(
    tenant: &TenantContext,
    import_id: Uuid,
    seq: i32,
) -> Result<Option<Vec<u8>>, Error> {
    // `read_latest`: khối vừa ghi lúc tải lên phải thấy ngay, bản sao trễ có thể chưa có.
    let row = tenant
        .db()
        .read_latest()
        .find::<ChunkRow>()
        .filter(ChunkRow::IMPORT_ID.eq(import_id))
        .filter(ChunkRow::SEQ.eq(seq))
        .one()
        .await?;
    Ok(row.map(|row| row.data))
}

/// The file cannot be read as `.xlsx`.
fn not_xlsx(detail: impl std::fmt::Display) -> Error {
    Error::validation(vec![
        crate::error::FieldError::new(
            "file",
            "xlsx_unreadable",
            "is not a readable .xlsx file: {detail}",
        )
        .with_param("detail", detail),
    ])
}

/// Deletes the temporary file when dropped.
struct TempFile(std::path::PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.0) {
            tracing::warn!(error = %error, "cannot delete the temporary file of an import");
        }
    }
}

async fn open_xlsx(
    tenant: &TenantContext,
    import_id: Uuid,
    max_bytes: usize,
) -> Result<RowReader, Error> {
    // `.xlsx` là file ZIP: thư viện đọc cần nhảy tới cuối file (`Seek`), nên chép các khối ra file tạm trước, rồi đọc
    // ô theo luồng — không giữ cả file hay cả bảng trong bộ nhớ.
    let path =
        std::env::temp_dir().join(format!("autoxide-import-{import_id}-{}.xlsx", Uuid::now_v7()));
    let file = TempFile(path);
    let mut writer = {
        let path = file.0.clone();
        tokio::task::spawn_blocking(move || std::fs::File::create(path))
            .await
            .map_err(Error::internal)?
            .map_err(Error::internal)?
    };
    let mut seq = 0;
    while let Some(data) = chunk(tenant, import_id, seq).await? {
        writer = tokio::task::spawn_blocking(move || writer.write_all(&data).map(|()| writer))
            .await
            .map_err(Error::internal)?
            .map_err(Error::internal)?;
        seq += 1;
    }
    drop(writer);
    let (sender, receiver) = mpsc::channel(256);
    tokio::task::spawn_blocking(move || {
        let file = file;
        let checked = check_archive(&file.0, max_bytes).and_then(|()| read_xlsx(&file.0, &sender));
        if let Err(error) = checked {
            let _ = sender.blocking_send(Err(error));
        }
    });
    Ok(RowReader(Inner::Xlsx { rows: receiver }))
}

/// What an `.xlsx` may unpack to, as a multiple of `AUTOXIDE_IMPORT_MAX_BYTES`: the whole archive, and the shared
/// strings (which the reader keeps in memory).
const UNPACKED_TIMES: usize = 10;
const SHARED_STRINGS_TIMES: usize = 2;

/// The longest cell of an `.xlsx`, in bytes (Excel's own limit is 32 767 characters).
const MAX_CELL_BYTES: usize = 128 * 1024;

/// Refuses an `.xlsx` that unpacks to more than the limits (a "zip bomb": a small file that inflates to gigabytes
/// in memory). Every entry is really inflated and counted, so a size the archive lies about changes nothing.
fn check_archive(path: &std::path::Path, max_bytes: usize) -> Result<(), Error> {
    let file = std::fs::File::open(path).map_err(Error::internal)?;
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(not_xlsx)?;
    let total_limit = max_bytes.saturating_mul(UNPACKED_TIMES);
    let strings_limit = max_bytes.saturating_mul(SHARED_STRINGS_TIMES);
    let mut total: u64 = 0;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(not_xlsx)?;
        let strings =
            entry.name().map_err(not_xlsx)?.to_ascii_lowercase().ends_with("sharedstrings.xml");
        let limit = if strings { strings_limit } else { total_limit };
        let limit = u64::try_from(limit).unwrap_or(u64::MAX);
        let mut capped = std::io::Read::take(&mut entry, limit.saturating_add(1));
        let unpacked = std::io::copy(&mut capped, &mut std::io::sink()).map_err(not_xlsx)?;
        total = total.saturating_add(unpacked);
        if unpacked > limit || total > u64::try_from(total_limit).unwrap_or(u64::MAX) {
            return Err(not_xlsx(format!(
                "it unpacks to more than {} times `AUTOXIDE_IMPORT_MAX_BYTES`",
                if strings { SHARED_STRINGS_TIMES } else { UNPACKED_TIMES }
            )));
        }
    }
    Ok(())
}

/// Sends the non-empty rows of the first sheet of the `.xlsx` file at `path`, until the end or until the receiver
/// is gone.
fn read_xlsx(
    path: &std::path::Path,
    sender: &mpsc::Sender<Result<SourceRow, Error>>,
) -> Result<(), Error> {
    let file = std::fs::File::open(path).map_err(Error::internal)?;
    let mut workbook = calamine::Xlsx::new(std::io::BufReader::new(file)).map_err(not_xlsx)?;
    let Some(first) = workbook.sheet_names().into_iter().next() else {
        return Err(not_xlsx("the workbook has no sheet"));
    };
    let mut cells = workbook.worksheet_cells_reader(&first).map_err(not_xlsx)?;
    let mut current: Option<(u32, Vec<String>)> = None;
    while let Some(cell) = cells.next_cell().map_err(not_xlsx)? {
        let (row, column) = cell.get_position();
        let value = text(cell.get_value());
        if value.is_empty() {
            continue;
        }
        if value.len() > MAX_CELL_BYTES {
            return Err(not_xlsx(format!(
                "a cell in row {} is longer than 128 KiB",
                u64::from(row) + 1
            )));
        }
        if current.as_ref().is_some_and(|(at, _)| *at != row) {
            let (at, values) = current.take().unwrap_or_default();
            if sender.blocking_send(Ok((u64::from(at) + 1, values))).is_err() {
                return Ok(());
            }
        }
        let (_, values) = current.get_or_insert_with(|| (row, Vec::new()));
        let column = column as usize;
        if column >= 1000 {
            return Err(not_xlsx(format!("row {} has more than 1000 columns", u64::from(row) + 1)));
        }
        if values.len() <= column {
            values.resize(column + 1, String::new());
        }
        values[column] = value;
    }
    if let Some((at, values)) = current {
        let _ = sender.blocking_send(Ok((u64::from(at) + 1, values)));
    }
    Ok(())
}

/// The text of an Excel cell: numbers as written (a whole number without `.0`), a date cell as `YYYY-MM-DD` (with
/// `THH:MM:SS` when it has a time), `true` / `false`.
fn text(value: &DataRef<'_>) -> String {
    match value {
        DataRef::Int(number) => number.to_string(),
        DataRef::Float(number) => {
            if number.fract() == 0.0 && number.abs() < 1e15 {
                // Số nguyên lưu dạng số thực (Excel lưu mọi số như vậy): bỏ `.0`; nhỏ hơn 1e15 nên ép không mất số.
                format!("{number:.0}")
            } else {
                number.to_string()
            }
        }
        DataRef::String(text) => text.clone(),
        DataRef::SharedString(text) => (*text).to_owned(),
        DataRef::Bool(value) => value.to_string(),
        DataRef::DateTime(moment) if moment.is_datetime() => {
            let (year, month, day, hour, minute, second, _) = moment.to_ymd_hms_milli();
            if (hour, minute, second) == (0, 0, 0) {
                format!("{year:04}-{month:02}-{day:02}")
            } else {
                format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}")
            }
        }
        DataRef::DateTime(moment) => moment.as_f64().to_string(),
        DataRef::DateTimeIso(text) | DataRef::DurationIso(text) => text.clone(),
        DataRef::Error(error) => error.to_string(),
        DataRef::Empty => String::new(),
    }
}
