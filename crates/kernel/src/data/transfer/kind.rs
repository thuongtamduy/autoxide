//! Which module owns a table, and which tables are the kernel's queues.

use super::Column;

/// The kind of a tenant-level table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TableKind {
    /// Module data.
    Data,
    /// The job queue `<module>_jobs`.
    Jobs,
    /// The outbox `<module>_events`, or the deliveries of the kernel (`kernel_event_deliveries`).
    Events,
}

/// The kind of table `name` with `columns`: a queue has the name the kernel gives it in the module that owns it, and the
/// columns of the queue. The columns alone are not enough: a module's own delivery log may have the same ones, and its
/// rows would then be treated as work to drain.
pub(super) fn of(name: &str, columns: &[Column], modules: &[&str]) -> TableKind {
    let has = |wanted: [&str; 3]| {
        wanted.iter().all(|wanted| columns.iter().any(|column| column.name == *wanted))
    };
    let owner = owner_of(name, modules).unwrap_or_default();
    if name == crate::job::table_name(owner) && has(["claimed_until", "run_at", "completed_at"]) {
        TableKind::Jobs
    } else if (name == crate::event::table_name(owner) || name == "kernel_event_deliveries")
        && has(["claimed_until", "next_attempt_at", "delivered_at"])
    {
        TableKind::Events
    } else {
        TableKind::Data
    }
}

/// The part of `table` after `<module>_`, when the name says `module` owns it.
pub(super) fn after_prefix<'a>(table: &'a str, module: &str) -> Option<&'a str> {
    table.strip_prefix(module)?.strip_prefix('_')
}

/// The module of `modules` that owns `table`: of nested names (`shop`, `shop_extra`), the longest.
pub(crate) fn owner_of<'a>(table: &str, modules: &[&'a str]) -> Option<&'a str> {
    let owners = modules.iter().copied().filter(|module| after_prefix(table, module).is_some());
    owners.max_by_key(|module| module.len())
}

#[cfg(test)]
mod tests {
    use super::super::Kind;
    use super::*;

    // Nhật ký giao hàng của module có đúng các cột của outbox vẫn là dữ liệu: coi là hàng đợi thì lượt tách bỏ nó lại
    // mà không ai biết. Tên đúng mà thiếu cột cũng là dữ liệu. Module tên lồng nhau: chủ là tên dài nhất.
    #[test]
    fn hang_doi_nhan_theo_ten_va_cot() {
        let columns = |names: &[&str]| -> Vec<Column> {
            names.iter().map(|name| Column { name: (*name).to_owned(), kind: Kind::Text }).collect()
        };
        let events = columns(&["id", "claimed_until", "next_attempt_at", "delivered_at"]);
        let jobs = columns(&["id", "claimed_until", "run_at", "completed_at"]);
        let modules = ["kernel", "shop", "shop_extra"];
        assert_eq!(of("shop_events", &events, &modules), TableKind::Events);
        assert_eq!(of("shop_jobs", &jobs, &modules), TableKind::Jobs);
        assert_eq!(of("shop_extra_jobs", &jobs, &modules), TableKind::Jobs);
        assert_eq!(of("kernel_event_deliveries", &events, &modules), TableKind::Events);
        assert_eq!(of("shop_delivery", &events, &modules), TableKind::Data);
        assert_eq!(of("shop_print_jobs", &jobs, &modules), TableKind::Data);
        assert_eq!(of("shop_events", &columns(&["id", "starts_at"]), &modules), TableKind::Data);
    }
}
