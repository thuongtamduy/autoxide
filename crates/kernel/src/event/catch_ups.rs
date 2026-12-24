//! Which modules the dispatcher owes a catch-up job (`job/catch_up.rs`) for an event they were not handed: modules turned
//! off on the server, and modules the tenant's plan keeps from the event.

use std::collections::HashMap;

use crate::database::Database;
use crate::error::Error;

/// A module and the job kind it named in `Manifest::after_missed_events`.
pub(crate) type Owed = (&'static str, &'static str);

/// The modules that named such a kind.
#[derive(Debug, Default)]
pub(crate) struct CatchUps {
    /// Modules that run: owed when the tenant's plan keeps them from an event.
    pub(crate) running: HashMap<&'static str, &'static str>,
    /// Modules turned off on this server: owed every event of a tenant whose database has their tables. What they
    /// subscribe to is not known here, because a turned-off module does not start.
    pub(crate) off: Vec<Owed>,
}

impl CatchUps {
    /// The turned-off modules whose job table exists on `database`: elsewhere the module never ran and has nothing to
    /// catch up with.
    pub(super) async fn off_on(&self, database: &Database) -> Result<Vec<Owed>, Error> {
        installed(database, &self.off).await
    }

    /// What is owed for an event the plan `withheld` from some modules and that turned-off modules `off` did not see;
    /// `subscribed`: the modules the event went to (a turned-off one gets account deletions).
    pub(super) fn owed(
        &self,
        withheld: &[&'static str],
        off: &[Owed],
        subscribed: &[&'static str],
    ) -> Vec<Owed> {
        let running = withheld.iter().filter_map(|module| self.running.get_key_value(module));
        let off = off.iter().filter(|(module, _)| !subscribed.contains(module));
        let mut owed: Vec<Owed> =
            running.map(|(module, kind)| (*module, *kind)).chain(off.copied()).collect();
        // Một thứ tự ở mọi máy chủ: hai transaction khoá dòng của cùng các module không chờ chéo nhau.
        owed.sort_unstable();
        owed
    }
}

/// Those of `modules` whose job table exists on `database`.
pub(super) async fn installed(database: &Database, modules: &[Owed]) -> Result<Vec<Owed>, Error> {
    let mut installed = Vec::new();
    for (module, kind) in modules {
        // Kết nối ghi (không bản sao trễ): bảng vừa bị gỡ mà còn tưởng là có thì lần ghi lỗi.
        let table = crate::job::table_name(module);
        if crate::migration::has_table(database.write(), &table).await? {
            installed.push((*module, *kind));
        }
    }
    Ok(installed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_dung_module_khong_nhan_event() {
        let catch_ups = CatchUps {
            running: [("shop", "shop.reconcile")].into_iter().collect(),
            off: vec![("blog", "blog.reconcile"), ("chat", "chat.reconcile")],
        };
        let off = [("blog", "blog.reconcile")];
        assert_eq!(catch_ups.owed(&[], &[], &["shop"]), []);
        // `notes` không khai job đối chiếu: không nợ gì.
        assert_eq!(
            catch_ups.owed(&["shop", "notes"], &[], &["shop"]),
            [("shop", "shop.reconcile")]
        );
        assert_eq!(catch_ups.owed(&[], &off, &["shop"]), off);
        // Module tắt vẫn nhận event xoá tài khoản: nhận rồi thì không nợ.
        assert_eq!(catch_ups.owed(&[], &off, &["shop", "blog"]), []);
    }
}
