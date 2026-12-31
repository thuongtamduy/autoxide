//! What the kernel holds for modules, until the module registry is dropped.
//!
//! A module's service often holds the very kernel service it contributed something to (every module holds
//! `dyn TenantSettings`, which holds the module's [`SettingGuard`](crate::tenancy::SettingGuard)): two `Arc`s holding each
//! other are never freed, and with them the tenant registry and every connection pool. `Modules` owns every module, so
//! dropping it [`release`](Slot::release)s these, which cuts the cycle whoever else is part of it.
//!
//! **Reading after the release is an error** (`shutting_down`, 503), never "nothing was contributed": a request still
//! running while the program stops must be refused, not go on without the check, the seed or the clean-up a module asked
//! for.

use std::sync::{PoisonError, RwLock};

use crate::error::Error;

/// A value filled once after every module has started.
//
// `T: Clone` là thứ rẻ để chép (`Arc<…>`): người đọc cầm bản của mình, không giữ khoá qua `await`, và `release` không phải
// chờ họ. Trait mà module `provide` và sổ module đã giữ bản mạnh thì dùng `WeakSlot`.
pub(crate) struct Slot<T>(RwLock<State<T>>);

enum State<T> {
    Empty,
    Filled(T),
    Released,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Slot(RwLock::new(State::Empty))
    }
}

impl<T: Clone> Slot<T> {
    /// Fills the slot (the first call wins; later calls, and one after the release, are ignored).
    pub(crate) fn fill(&self, value: T) {
        let mut state = self.0.write().unwrap_or_else(PoisonError::into_inner);
        if matches!(*state, State::Empty) {
            *state = State::Filled(value);
        }
    }

    /// `Ok(None)`: not filled.
    pub(crate) fn get(&self) -> Result<Option<T>, Error> {
        match &*self.0.read().unwrap_or_else(PoisonError::into_inner) {
            State::Empty => Ok(None),
            State::Filled(value) => Ok(Some(value.clone())),
            State::Released => Err(super::stopped()),
        }
    }

    pub(crate) fn release(&self) {
        // Giá trị cũ bị bỏ SAU khi nhả khoá: huỷ service của module có thể đọc lại chính ô này.
        let state = std::mem::replace(
            &mut *self.0.write().unwrap_or_else(PoisonError::into_inner),
            State::Released,
        );
        drop(state);
    }
}

/// What modules register one by one while they start.
pub(crate) struct Registrations<T>(RwLock<Option<T>>);

impl<T: Default> Default for Registrations<T> {
    fn default() -> Self {
        Registrations(RwLock::new(Some(T::default())))
    }
}

impl<T> Registrations<T> {
    /// Changes what is registered.
    pub(crate) fn change<O>(&self, change: impl FnOnce(&mut T) -> O) -> Result<O, Error> {
        let mut held = self.0.write().unwrap_or_else(PoisonError::into_inner);
        held.as_mut().map(change).ok_or_else(super::stopped)
    }

    /// Reads what is registered: take out what is needed (`Arc`s), do not work under the lock.
    pub(crate) fn read<O>(&self, read: impl FnOnce(&T) -> O) -> Result<O, Error> {
        let held = self.0.read().unwrap_or_else(PoisonError::into_inner);
        held.as_ref().map(read).ok_or_else(super::stopped)
    }

    pub(crate) fn release(&self) {
        let held = self.0.write().unwrap_or_else(PoisonError::into_inner).take();
        drop(held);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    // Sau khi bỏ: mọi lần đọc là lỗi, không bao giờ "chưa ai góp gì"; thứ đang giữ được giải phóng.
    #[test]
    fn bo_roi_thi_doc_la_loi_va_thu_da_gop_duoc_giai_phong() {
        let code = |error: Error| error.code().to_owned();
        let held = Arc::new(1);
        let slot = Slot::default();
        assert!(matches!(slot.get(), Ok(None)));
        slot.fill(held.clone());
        slot.fill(Arc::new(2));
        assert_eq!(slot.get().ok().flatten().as_deref(), Some(&1), "chỉ lần điền đầu");
        slot.release();
        slot.fill(Arc::new(3));
        assert_eq!(slot.get().map_err(code), Err("shutting_down".to_owned()));

        let list = Registrations::<Vec<Arc<i32>>>::default();
        assert_eq!(list.read(Vec::len).ok(), Some(0));
        assert!(list.change(|list| list.push(held.clone())).is_ok());
        assert_eq!(list.read(Vec::len).ok(), Some(1));
        list.release();
        assert_eq!(list.read(Vec::len).map_err(code), Err("shutting_down".to_owned()));
        assert!(list.change(|list| list.push(held.clone())).is_err());
        assert_eq!(Arc::strong_count(&held), 1);
    }

    // Thứ module góp, lúc bị huỷ, đọc lại chính sổ đang giữ nó: không treo vì khoá.
    #[test]
    fn huy_phan_da_gop_doc_lai_duoc_chinh_so() {
        type Book = Registrations<Vec<ReadsBack>>;
        struct ReadsBack(Arc<Book>, Arc<Mutex<Vec<String>>>);
        impl Drop for ReadsBack {
            fn drop(&mut self) {
                let answer = self.0.read(Vec::len).map_err(|error| error.code().to_owned());
                self.1.lock().unwrap().push(format!("{answer:?}"));
            }
        }
        let (book, seen) = (Arc::new(Book::default()), Arc::new(Mutex::new(Vec::new())));
        let part = ReadsBack(book.clone(), seen.clone());
        assert!(book.change(|parts| parts.push(part)).is_ok());
        book.release();
        assert_eq!(*seen.lock().unwrap(), ["Err(\"shutting_down\")"]);
    }
}
