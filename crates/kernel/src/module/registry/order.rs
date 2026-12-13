//! The order modules start in: registration order, except that a module publishing a trait others use "if present"
//! (`Manifest::provides`) starts before every module using it (`Manifest::optional`).
//!
//! Registration order already puts each module after the modules it `depends_on` (the selection checks it), but a
//! provider of an optional trait may be registered anywhere - often later, from another repository through
//! `Autoxide::module`. So modules start in registration order, each one right after the modules it needs (pulled
//! forward): a program without optional traits starts exactly in registration order.

use super::ModuleError;
use crate::module::Manifest;

/// The indexes of `modules` (name, manifest) in start order. A cycle (a provider that itself needs, directly or not,
/// a module using its trait) is an error naming the modules in it.
pub(super) fn start_order(modules: &[(&'static str, Manifest)]) -> Result<Vec<usize>, ModuleError> {
    let count = modules.len();
    // `before[i]`: các module phải start trước module `i`.
    let mut before: Vec<Vec<usize>> = vec![Vec::new(); count];
    for (user, (_, manifest)) in modules.iter().enumerate() {
        for dependency in &manifest.depends_on {
            if let Some(found) = modules.iter().position(|(name, _)| name == dependency) {
                before[user].push(found);
            }
        }
        for wanted in &manifest.optional {
            for (provider, (_, other)) in modules.iter().enumerate() {
                if provider != user
                    && other.provides.iter().any(|contract| contract.id == wanted.id)
                {
                    before[user].push(provider);
                }
            }
        }
    }
    // Đi theo thứ tự đăng ký; trước khi start một module thì kéo lên mọi module nó cần (đệ quy). Module không liên
    // quan giữ nguyên chỗ; bên cung cấp đăng ký sau được kéo lên ngay trước bên dùng đầu tiên.
    let mut state = vec![Visit::New; count];
    let mut order = Vec::with_capacity(count);
    for index in 0..count {
        let mut path = Vec::new();
        visit(index, &before, &mut state, &mut order, &mut path).map_err(|cycle| {
            let names: Vec<&str> = cycle.iter().map(|&index| modules[index].0).collect();
            ModuleError(format!(
                "modules `{}` cannot start: each needs the next started first (`Manifest::depends_on`, or \
                 `Manifest::provides` of a trait another declares in `Manifest::optional`)",
                names.join("` -> `")
            ))
        })?;
    }
    Ok(order)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Visit {
    New,
    /// On the current path: meeting it again means a cycle.
    Open,
    Done,
}

/// Puts `index` in `order` after every module it needs. `Err`: a cycle, its modules in order.
fn visit(
    index: usize,
    before: &[Vec<usize>],
    state: &mut [Visit],
    order: &mut Vec<usize>,
    path: &mut Vec<usize>,
) -> Result<(), Vec<usize>> {
    match state[index] {
        Visit::Done => return Ok(()),
        Visit::Open => {
            let start = path.iter().position(|&on| on == index).unwrap_or(0);
            let mut cycle = path[start..].to_vec();
            cycle.push(index);
            return Err(cycle);
        }
        Visit::New => {}
    }
    state[index] = Visit::Open;
    path.push(index);
    let mut needed = before[index].clone();
    needed.sort_unstable();
    for needed in needed {
        visit(needed, before, state, order, path)?;
    }
    path.pop();
    state[index] = Visit::Done;
    order.push(index);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    trait Scanner: Send + Sync {}
    trait Other: Send + Sync {}

    fn order(modules: Vec<Manifest>) -> Result<Vec<&'static str>, String> {
        let modules: Vec<(&'static str, Manifest)> =
            modules.into_iter().map(|manifest| (manifest.name, manifest)).collect();
        start_order(&modules)
            .map(|order| order.into_iter().map(|index| modules[index].0).collect())
            .map_err(|error| error.message().to_owned())
    }

    #[test]
    fn khong_co_dich_vu_tuy_chon_thi_giu_thu_tu_dang_ky() {
        let modules = vec![
            Manifest::new("a", "A."),
            Manifest::new("b", "B.").depends_on(["a"]),
            Manifest::new("c", "C."),
        ];
        assert_eq!(order(modules).unwrap(), ["a", "b", "c"]);
    }

    #[test]
    fn ben_cung_cap_dang_ky_sau_van_start_truoc_ben_dung() {
        let modules = vec![
            Manifest::new("auth", "Auth."),
            Manifest::new("files", "Files.").depends_on(["auth"]).optional::<dyn Scanner>(),
            Manifest::new("notes", "Notes."),
            Manifest::new("clamav", "ClamAV.").depends_on(["auth"]).provides::<dyn Scanner>(),
        ];
        assert_eq!(order(modules).unwrap(), ["auth", "clamav", "files", "notes"]);
        // Bên dùng đăng ký sau một module không liên quan: module đó giữ chỗ.
        let modules = vec![
            Manifest::new("notes", "Notes."),
            Manifest::new("files", "Files.").optional::<dyn Scanner>(),
            Manifest::new("audit", "Audit."),
            Manifest::new("clamav", "ClamAV.").provides::<dyn Scanner>(),
        ];
        assert_eq!(order(modules).unwrap(), ["notes", "clamav", "files", "audit"]);
    }

    #[test]
    fn khong_co_ben_cung_cap_thi_ben_dung_van_start() {
        let modules = vec![
            Manifest::new("files", "Files.").optional::<dyn Scanner>(),
            Manifest::new("other", "Other.").provides::<dyn Other>(),
        ];
        assert_eq!(order(modules).unwrap(), ["files", "other"]);
    }

    #[test]
    fn vong_phu_thuoc_bi_bao_ro_ten() {
        let modules = vec![
            Manifest::new("files", "Files.").optional::<dyn Scanner>(),
            Manifest::new("clamav", "ClamAV.").depends_on(["files"]).provides::<dyn Scanner>(),
            Manifest::new("notes", "Notes."),
        ];
        let error = order(modules).unwrap_err();
        assert!(error.contains("`files` -> `clamav` -> `files`"), "{error}");
        assert!(!error.contains("notes"), "{error}");
    }

    // Vòng chỉ qua dịch vụ tuỳ chọn: mỗi bên cung cấp thứ bên kia dùng nếu có.
    #[test]
    fn vong_qua_dich_vu_tuy_chon_bi_bao_ro_ten() {
        let modules = vec![
            Manifest::new("files", "Files.").optional::<dyn Scanner>().provides::<dyn Other>(),
            Manifest::new("clamav", "ClamAV.").provides::<dyn Scanner>().optional::<dyn Other>(),
        ];
        let error = order(modules).unwrap_err();
        assert!(error.contains("`files` -> `clamav` -> `files`"), "{error}");
    }
}
