//! Rows that belong together ([`Importer::grouped_by`](super::Importer::grouped_by)): which rows form a group, what the file
//! must respect, and refusing a group as a whole.

use std::collections::HashSet;

use super::handler::AnyRow;
use super::run::{Entry, Outcome, RowError};
use super::source::SourceRow;
use super::{CatalogImporter, Erased, ImportContext};
use crate::error::Error;

/// The most rows of one group: they are held in memory and written in one transaction.
pub(super) const MAX_GROUP_ROWS: usize = 1000;

/// The grouping of an importer over one file: the column, and where the file has it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Grouping {
    column: &'static str,
    at: usize,
}

impl Grouping {
    /// The grouping of `found`, `columns` being the place of each declared column in the file.
    pub(super) fn of(found: &CatalogImporter, columns: &[Option<usize>]) -> Option<Self> {
        let column = found.declared.group_column()?;
        let position =
            found.declared.columns().iter().position(|declared| declared.name() == column)?;
        // Cột bắt buộc: file thiếu nó đã bị từ chối lúc đọc tiêu đề.
        Some(Grouping { column, at: columns.get(position).copied().flatten()? })
    }

    /// The value that names the group of `row`, read as the importer reads the cell.
    fn key(&self, row: &SourceRow) -> String {
        let cell = row.1.get(self.at).map(String::as_str).unwrap_or_default();
        super::csv::unguarded(cell.trim_start()).trim().to_owned()
    }

    /// Whether `row` belongs to the group of the row before it, `previous`.
    pub(super) fn joins(&self, previous: &SourceRow, row: &SourceRow) -> bool {
        self.key(previous) == self.key(row)
    }
}

/// Checks, over the whole file and before any row is written, that it can be imported group by group.
//
// Sai một điều ở đây là một chứng từ bị ghi thiếu dòng mà không ai biết, nên cả lượt dừng thay vì báo lỗi từng dòng.
pub(super) struct GroupScan {
    grouping: Grouping,
    ended: HashSet<String>,
    current: Option<(String, u64, usize)>,
}

impl GroupScan {
    pub(super) fn new(grouping: Grouping) -> Self {
        GroupScan { grouping, ended: HashSet::new(), current: None }
    }

    pub(super) fn add(&mut self, row: &SourceRow) -> Result<(), Error> {
        let (column, number) = (self.grouping.column, row.0);
        let key = self.grouping.key(row);
        if key.is_empty() {
            return Err(Error::conflict(
                "import_group_missing",
                "Row {row} has no value in `{column}`, which says which rows belong together: nothing was imported.",
            )
            .with_param("row", number)
            .with_param("column", column));
        }
        if let Some((current, first, rows)) = &mut self.current {
            if *current == key {
                *rows += 1;
                if *rows > MAX_GROUP_ROWS {
                    return Err(Error::conflict(
                        "import_group_too_large",
                        "The group of rows that starts at row {row} (the same value in `{column}`) has more than {max} \
                         rows: nothing was imported.",
                    )
                    .with_param("row", *first)
                    .with_param("column", column)
                    .with_param("max", MAX_GROUP_ROWS));
                }
                return Ok(());
            }
            self.ended.insert(std::mem::take(current));
        }
        if self.ended.contains(&key) {
            return Err(Error::conflict(
                "import_group_split",
                "Row {row} belongs to a group (the same value in `{column}`) whose other rows are further up, apart from \
                 it: sort the file by `{column}`. Nothing was imported.",
            )
            .with_param("row", number)
            .with_param("column", column));
        }
        self.current = Some((key, number, 1));
        Ok(())
    }
}

/// The errors of every row of the group `rows` (their numbers) refused because of `errors` at row `culprit`.
pub(super) fn refused(
    rows: impl IntoIterator<Item = u64>,
    culprit: u64,
    errors: &[RowError],
) -> Result<Vec<(u64, Vec<RowError>)>, Error> {
    let follows = RowError::from_error(&with_row(culprit))?;
    let error_of = |row| if row == culprit { errors.to_vec() } else { follows.clone() };
    Ok(rows.into_iter().map(|row| (row, error_of(row))).collect())
}

fn with_row(culprit: u64) -> Error {
    Error::conflict(
        "import_group_refused",
        "Not imported: row {row}, which belongs to the same group, has an error.",
    )
    .with_param("row", culprit)
}

/// Checks the groups of `entries` (whole groups, each row checked alone): a group with a bad row, or that the importer
/// refuses, becomes invalid as a whole. Fails only with a server error.
pub(super) async fn check(
    handler: &dyn Erased,
    context: &ImportContext,
    entries: &mut [Entry],
) -> Result<(), Error> {
    for group in entries.chunk_by_mut(|one, next| one.group == next.group) {
        let bad = group.iter().find(|entry| matches!(entry.outcome, Outcome::Invalid(_)));
        let (culprit, errors) = match bad {
            Some(entry) => (entry.number, Vec::new()),
            None => {
                let rows: Vec<&AnyRow> = group.iter().filter_map(Entry::valid).collect();
                match handler.check_group(context, &rows).await {
                    Ok(()) => continue,
                    Err(error) if super::run::is_server_error(&error) => return Err(error),
                    Err(error) => (group[0].number, RowError::from_error(&error)?),
                }
            }
        };
        let valid = group.iter().filter(|entry| entry.valid().is_some()).map(|entry| entry.number);
        let mut refused = refused(valid, culprit, &errors)?.into_iter();
        for entry in group.iter_mut().filter(|entry| entry.valid().is_some()) {
            if let Some((_, errors)) = refused.next() {
                entry.outcome = Outcome::Invalid(errors);
            }
        }
    }
    Ok(())
}
