//! Bảng "migration nào có từ bản phát hành nào" nhúng trong binary (`crates/app/migration-releases.json`): `autoxide rollback --to X.Y.Z` giữ đúng các migration có trong bản X.Y.Z và gỡ phần
//! còn lại. Dựa vào TÊN migration (không đổi khi viết lại migration).
//!
//! File ghi mỗi migration một lần, kèm bản phát hành đầu tiên có nó: migration đã phát hành không bao giờ bị bỏ, nên
//! tập migration của bản X = mọi migration có bản đầu tiên ≤ X. Migration chưa có trong file là của bản đang phát
//! triển (chưa phát hành). `cargo xtask migration-releases record <X.Y.Z>` ghi thêm lúc phát hành.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::Deserialize;

/// Nội dung file, nhúng lúc biên dịch.
const EMBEDDED: &str = include_str!("../migration-releases.json");

/// Bảng đã đọc.
#[derive(Debug, Deserialize)]
pub(crate) struct MigrationReleases {
    /// Các bản phát hành có trong bảng, tăng dần.
    releases: Vec<String>,
    /// `<module>/<tên>` → bản phát hành đầu tiên có nó.
    introduced: BTreeMap<String, String>,
}

impl MigrationReleases {
    pub(crate) fn embedded() -> Result<Self, String> {
        serde_json::from_str(EMBEDDED)
            .map_err(|error| format!("crates/app/migration-releases.json: {error}"))
    }

    /// Bảng từ một chuỗi JSON (test).
    #[cfg(test)]
    pub(crate) fn parse(text: &str) -> Self {
        serde_json::from_str(text)
            .unwrap_or(MigrationReleases { releases: Vec::new(), introduced: BTreeMap::new() })
    }

    /// `version` là một bản phát hành có trong bảng.
    pub(crate) fn knows(&self, version: &str) -> bool {
        self.releases.iter().any(|release| release == version)
    }

    pub(crate) fn releases(&self) -> &[String] {
        &self.releases
    }

    /// Bảng có ghi ít nhất một migration của `module` (module chính thức). Module ghép từ ngoài (`.module(…)`) không có
    /// trong bảng: `rollback` để nguyên migration của nó, trừ khi có `--revert-untracked`.
    pub(crate) fn tracks_module(&self, module: &str) -> bool {
        let prefix = format!("{module}/");
        self.introduced
            .range(prefix.clone()..)
            .next()
            .is_some_and(|(name, _)| name.starts_with(&prefix))
    }

    /// Migration `module/name` có trong bản `target` (đã phát hành ở `target` hay trước đó).
    pub(crate) fn in_release(&self, target: &str, module: &str, name: &str) -> bool {
        self.introduced
            .get(&format!("{module}/{name}"))
            .is_some_and(|first| compare(first, target) != Ordering::Greater)
    }
}

impl MigrationReleases {
    /// Database đang ở bản nào, đoán từ `applied` (`<module>/<tên>` đã áp dụng của database đó) — `autoxide upgrade`
    /// dùng để biết đang nâng từ bản nào. Hai cận, vì module có thể tắt qua vài bản rồi bật lại (thiếu migration của
    /// các bản đó) hay nâng dở:
    /// - `newest`: bản mới nhất có ít nhất một migration đã áp dụng, kéo lên qua các bản liền sau không thêm migration
    ///   nào (database cài bằng chúng trông y hệt) — `rollback --to newest` gỡ đúng phần lượt nâng này thêm vào, và
    ///   database không thể cũ hơn bản có migration mới nhất đã áp dụng;
    /// - `complete`: bản mới nhất, không quá `newest`, mà mọi migration của nó đã có, chỉ xét module có migration đã áp
    ///   dụng (module đang tắt hay chưa từng chạy không kéo bản xuống); `None` khi thiếu cả bản cũ nhất trong bảng. Bước tay tính từ cận này:
    ///   hỏi thừa còn hơn bỏ sót.
    pub(crate) fn installed<'a>(&self, applied: impl IntoIterator<Item = &'a str>) -> Installed {
        let applied: std::collections::BTreeSet<&str> = applied.into_iter().collect();
        if applied.is_empty() {
            return Installed::Fresh;
        }
        let newest = applied
            .iter()
            .filter_map(|name| self.introduced.get(*name))
            .max_by(|left, right| compare(left, right))
            .cloned();
        let Some(mut newest) = newest else { return Installed::Unknown };
        // Bản phát hành sau `newest` mà không thêm migration nào (của bất kỳ module nào) có đúng tập migration của
        // `newest`: database cài bằng bản đó trông y hệt. Báo bản mới nhất trong chuỗi đó — database vừa cài bằng 0.1.0
        // (bản không có migration mới) là "ở 0.1.0", không phải "ở 0.0.9". `rollback --to` bản này giữ đúng cùng tập
        // migration, nên vẫn gỡ đúng phần lượt nâng thêm vào. Dừng ở bản đầu tiên có migration, kể cả của module chưa
        // cài: module bật lần đầu ở lượt nâng này thì `rollback --to newest` vẫn gỡ được migration bản mới của nó.
        for release in &self.releases {
            if compare(release, &newest) != Ordering::Greater {
                continue;
            }
            if self.introduced.values().any(|first| first == release) {
                break;
            }
            newest.clone_from(release);
        }
        let installed_modules: std::collections::BTreeSet<&str> = applied
            .iter()
            .filter_map(|name| name.split_once('/').map(|(module, _)| module))
            .collect();
        let complete_at = |release: &str| {
            self.introduced.iter().all(|(name, first)| {
                let module = name.split_once('/').map_or("", |(module, _)| module);
                compare(first, release) == Ordering::Greater
                    || !installed_modules.contains(module)
                    || applied.contains(name.as_str())
            })
        };
        // Không quá `newest`: bản sau `newest` chỉ thêm migration cho module chưa cài vẫn "đủ" theo `complete_at`, nhưng
        // không biết database đã qua bản đó chưa — bước tay của nó phải hỏi (hỏi thừa còn hơn bỏ sót).
        let complete = self
            .releases
            .iter()
            .rev()
            .filter(|release| compare(release, &newest) != Ordering::Greater)
            .find(|release| complete_at(release))
            .cloned();
        Installed::At { newest, complete }
    }
}

/// Database đang ở bản nào (xem [`MigrationReleases::installed`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Installed {
    /// Chưa có migration nào: cài mới.
    Fresh,
    /// Có migration nhưng không cái nào nằm trong bảng phát hành (cài từ trước bảng, hay chỉ có module ngoài).
    Unknown,
    At {
        newest: String,
        complete: Option<String>,
    },
}

impl Installed {
    /// Bản để báo và để lùi về (`newest`).
    pub(crate) fn release(&self) -> Option<&str> {
        match self {
            Installed::At { newest, .. } => Some(newest),
            Installed::Fresh | Installed::Unknown => None,
        }
    }
}

/// So hai phiên bản `X.Y.Z` hay `X.Y.Z-pre` theo SemVer (bản `-pre` đứng trước bản chính cùng số; hai bản `-pre`
/// so theo chuỗi). Không so chuỗi trực tiếp: "0.9.0" > "0.10.0" khi so chuỗi.
pub(crate) fn compare(left: &str, right: &str) -> Ordering {
    let parse = |version: &str| {
        let (core, pre) = match version.split_once('-') {
            Some((core, pre)) => (core, Some(pre.to_owned())),
            None => (version, None),
        };
        let numbers: Vec<u64> = core.split('.').map(|part| part.parse().unwrap_or(0)).collect();
        (numbers, pre)
    };
    let (left_numbers, left_pre) = parse(left);
    let (right_numbers, right_pre) = parse(right);
    left_numbers.cmp(&right_numbers).then_with(|| match (left_pre, right_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(left), Some(right)) => left.cmp(&right),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_phien_ban_theo_semver() {
        assert_eq!(compare("0.9.0", "0.10.0"), Ordering::Less);
        assert_eq!(compare("1.0.0-rc.1", "1.0.0"), Ordering::Less);
        assert_eq!(compare("0.19.0", "0.19.0"), Ordering::Equal);
    }

    #[test]
    fn bang_nhung_doc_duoc_va_tang_dan() {
        let table = MigrationReleases::embedded().unwrap();
        assert!(
            table.releases().windows(2).all(|pair| compare(&pair[0], &pair[1]) == Ordering::Less)
        );
        for first in table.introduced.values() {
            assert!(table.knows(first), "{first} is not in `releases`");
        }
    }

    // Bản đang build phải có trong bảng (lúc phát hành, `migration-releases record` ghi nó cùng PR đổi `version`).
    #[test]
    fn bang_nhung_biet_ban_dang_build() {
        let table = MigrationReleases::embedded().unwrap();
        assert!(
            table.knows(env!("CARGO_PKG_VERSION")),
            "run `cargo xtask migration-releases record`"
        );
        assert!(table.tracks_module("kernel") && !table.tracks_module("kerne"));
    }

    // Database không ghi bản nào đã chạy, chỉ ghi migration: bản không thêm migration nào thì database ở bản trước và ở
    // bản đó trông y hệt, nên `upgrade` không biết lượt nâng có đi qua bản đó không. Bước tay của bản như vậy sẽ bị bỏ
    // sót: bản có bước tay phải có ít nhất một migration (thêm một migration rỗng nếu cần).
    #[test]
    fn buoc_tay_chi_o_ban_co_migration() {
        let table = MigrationReleases::embedded().unwrap();
        for step in crate::compatibility::MANUAL_STEPS {
            assert!(
                !table.knows(step.since)
                    || table.introduced.values().any(|first| first == step.since),
                "manual step `{}`: release {} adds no migration",
                step.id,
                step.since
            );
        }
    }

    #[test]
    fn doan_ban_dang_cai_tu_migration_da_ap_dung() {
        let table: MigrationReleases = serde_json::from_str(
            r#"{"releases": ["0.9.0", "0.10.0", "0.11.0"],
                "introduced": {"shop/m0001": "0.9.0", "shop/m0002": "0.10.0", "blog/m0001": "0.10.0",
                               "blog/m0002": "0.11.0", "shop/m0003": "0.11.0"}}"#,
        )
        .unwrap();
        let at = |newest: &str, complete: Option<&str>| Installed::At {
            newest: newest.to_owned(),
            complete: complete.map(str::to_owned),
        };
        assert_eq!(table.installed([]), Installed::Fresh);
        assert_eq!(table.installed(["own/m0001"]), Installed::Unknown);
        assert_eq!(table.installed(["shop/m0001"]), at("0.9.0", Some("0.9.0")));
        // `blog` chưa từng chạy: không kéo bản xuống.
        assert_eq!(table.installed(["shop/m0001", "shop/m0002"]), at("0.10.0", Some("0.10.0")));
        // `blog` tắt qua 0.11.0 rồi bật lại: cận trên vẫn là 0.11.0.
        assert_eq!(
            table.installed(["shop/m0001", "shop/m0002", "shop/m0003", "blog/m0001"]),
            at("0.11.0", Some("0.10.0"))
        );
        assert_eq!(table.installed(["shop/m0002"]), at("0.10.0", None));
        // Module ghép từ ngoài (không có trong bảng) không ảnh hưởng.
        assert_eq!(table.installed(["shop/m0001", "own/m0001"]), at("0.9.0", Some("0.9.0")));
    }

    // 0.1.0 không thêm migration nào: database cài bằng 0.1.0, hay ở 0.0.9 rồi nâng lên 0.1.0, đều "ở 0.1.0" (cùng tập
    // migration). 0.1.1 chỉ thêm migration cho `blog`: database chỉ có `shop` vẫn báo 0.1.0, để `rollback --to` bản báo
    // ra gỡ được `blog` nếu lượt nâng bật nó, và bước tay của 0.1.1 vẫn được hỏi.
    #[test]
    fn ban_khong_co_migration_moi() {
        let table: MigrationReleases = serde_json::from_str(
            r#"{"releases": ["0.0.8", "0.0.9", "0.1.0", "0.1.1"],
                "introduced": {"shop/m0001": "0.0.8", "shop/m0002": "0.0.9", "blog/m0001": "0.1.1"}}"#,
        )
        .unwrap();
        let at = |newest: &str, complete: &str| Installed::At {
            newest: newest.to_owned(),
            complete: Some(complete.to_owned()),
        };
        // Database ở 0.0.8: bản kế (0.0.9) có migration, nên dừng ở 0.0.8.
        assert_eq!(table.installed(["shop/m0001"]), at("0.0.8", "0.0.8"));
        // Cài mới ở 0.1.0, hay ở 0.0.8 / 0.0.9 rồi nâng lên 0.1.0: cùng tập migration.
        assert_eq!(table.installed(["shop/m0001", "shop/m0002"]), at("0.1.0", "0.1.0"));
        assert_eq!(table.installed(["shop/m0001", "shop/m0002"]).release(), Some("0.1.0"));
        assert!(table.in_release("0.1.0", "shop", "m0002"));
        assert!(!table.in_release("0.1.0", "blog", "m0001"));
        assert_eq!(
            table.installed(["shop/m0001", "shop/m0002", "blog/m0001"]),
            at("0.1.1", "0.1.1")
        );
        // Bản cuối bảng không có migration (như bảng nhúng lúc phát hành 0.1.0).
        let table: MigrationReleases = serde_json::from_str(
            r#"{"releases": ["0.0.9", "0.1.0"], "introduced": {"shop/m0001": "0.0.9"}}"#,
        )
        .unwrap();
        assert_eq!(table.installed(["shop/m0001"]), at("0.1.0", "0.1.0"));
    }

    #[test]
    fn giu_dung_migration_cua_ban_dich() {
        let table: MigrationReleases = serde_json::from_str(
            r#"{"releases": ["0.9.0", "0.10.0"],
                "introduced": {"shop/m0001": "0.9.0", "shop/m0002": "0.10.0"}}"#,
        )
        .unwrap();
        assert!(table.in_release("0.9.0", "shop", "m0001"));
        assert!(!table.in_release("0.9.0", "shop", "m0002"));
        assert!(table.in_release("0.10.0", "shop", "m0002"));
        assert!(!table.in_release("0.10.0", "shop", "m0003"), "chưa phát hành");
    }
}
