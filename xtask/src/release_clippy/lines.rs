//! So hai bản của một file theo dòng (dãy con chung dài nhất): dòng đổi ở mỗi bên và các cặp dòng giữ nguyên.

use std::collections::BTreeSet;

/// Trên mức này (số ô của bảng) không so chi tiết: coi cả phần giữa là đổi — thừa chỉ làm gate chạy bước kiểm.
const MAX_CELLS: usize = 25_000_000;

/// Kết quả so: số dòng đánh từ 1.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LineDiff {
    pub old_changed: BTreeSet<usize>,
    pub new_changed: BTreeSet<usize>,
    /// (dòng cũ, dòng mới) giữ nguyên.
    pub kept: Vec<(usize, usize)>,
}

/// So hai dãy dòng; mỗi dòng là một khoá (chữ của dòng, có thể kèm thông tin khác: hai dòng cùng chữ mà khác khoá
/// là dòng đổi).
pub fn diff<K: PartialEq>(old: &[K], new: &[K]) -> LineDiff {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut result = LineDiff::default();
    result.kept.extend((0..prefix).map(|i| (i + 1, i + 1)));
    let (a, b) = (&old[prefix..old.len() - suffix], &new[prefix..new.len() - suffix]);
    if (a.len() + 1).saturating_mul(b.len() + 1) > MAX_CELLS {
        result.old_changed.extend((0..a.len()).map(|i| prefix + i + 1));
        result.new_changed.extend((0..b.len()).map(|i| prefix + i + 1));
    } else {
        // `table[i][j]`: độ dài dãy con chung dài nhất của `a[i..]` và `b[j..]`, lưu phẳng.
        let width = b.len() + 1;
        let mut table = vec![0u32; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                table[i * width + j] = if a[i] == b[j] {
                    table[(i + 1) * width + j + 1] + 1
                } else {
                    table[(i + 1) * width + j].max(table[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                result.kept.push((prefix + i + 1, prefix + j + 1));
                i += 1;
                j += 1;
            } else if j >= b.len()
                || (i < a.len() && table[(i + 1) * width + j] >= table[i * width + j + 1])
            {
                result.old_changed.insert(prefix + i + 1);
                i += 1;
            } else {
                result.new_changed.insert(prefix + j + 1);
                j += 1;
            }
        }
    }
    let tail = old.len() - suffix;
    result.kept.extend((0..suffix).map(|k| (tail + k + 1, new.len() - suffix + k + 1)));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dong_them_xoa_sua_va_dong_giu_nguyen() {
        let found = diff(&["a", "b", "c", "d", "e"], &["a", "x", "c", "d", "y", "e"]);
        assert_eq!(found.old_changed, [2].into());
        assert_eq!(found.new_changed, [2, 5].into());
        assert_eq!(found.kept, [(1, 1), (3, 3), (4, 4), (5, 6)]);
    }

    #[test]
    fn giong_nhau_hay_rong() {
        let found = diff(&["a", "b"], &["a", "b"]);
        assert!(found.old_changed.is_empty() && found.new_changed.is_empty());
        assert_eq!(found.kept.len(), 2);
        let added = diff(&[], &["a"]);
        // Cùng chữ, khác khoá (dòng vào vùng `#[cfg]`): là dòng đổi.
        let moved = diff(&[("}", false)], &[("}", true)]);
        assert_eq!((moved.old_changed, moved.new_changed), ([1].into(), [1].into()));
        assert_eq!(added.new_changed, [1].into());
    }
}
