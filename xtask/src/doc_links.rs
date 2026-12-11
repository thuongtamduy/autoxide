//! Luật `doc-links`: link trong tài liệu Markdown phải trỏ tới chỗ có thật.
//!
//! Quét mọi file `.md` git theo dõi (trừ `CHANGELOG.md`: link lịch sử trỏ file đã đổi tên, không sửa được). Với
//! mỗi link tương đối (`[x](docs/FOO.md)`, `[x](../a.md#muc)`, `[x](#muc)`, định nghĩa `[x]: path`):
//!
//! - file hay thư mục đích phải được git theo dõi (link bắt đầu bằng `/` tính từ gốc repo, như GitHub hiển thị);
//! - phần `#anchor` trỏ vào file `.md` phải khớp một tiêu đề của file đó, theo cách GitHub tạo slug ([`slug`]) — hay
//!   một `id` / `name` HTML viết tay trong file.
//!
//! Không gọi mạng: link có scheme (`https:`, `mailto:`…) bỏ qua. Bỏ qua khối code (```` ``` ````, `~~~`) và code
//! trong dòng (`` `…` ``): ví dụ trong đó không phải link thật. Anchor tới file không phải Markdown (`#L10` của file
//! `.rs`) không kiểm. Luật chỉ đọc file, chạy trong mọi gate — kể cả gate nhanh khi chỉ sửa tài liệu, đúng lúc cần nó.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use crate::boundaries::Violation;

const RULE: &str = "doc-links";

/// File Markdown không kiểm, kèm lý do.
const SKIPPED: &[(&str, &str)] = &[(
    "CHANGELOG.md",
    "link của các bản đã phát hành trỏ trạng thái repo lúc đó; không sửa lịch sử",
)];

pub fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let tracked = crate::rust_free::tracked_files(root)?;
    let mut documents = HashMap::new();
    for file in tracked.iter().filter(|file| file.ends_with(".md")) {
        if SKIPPED.iter().any(|(skipped, _)| skipped == file) {
            continue;
        }
        // File theo dõi mà đã xoá khỏi đĩa (chưa commit) thì bỏ: git sẽ báo.
        if let Ok(text) = fs::read_to_string(root.join(file)) {
            documents.insert(file.clone(), text);
        }
    }
    Ok(check_documents(&tracked, &documents))
}

/// Phần không đọc đĩa của [`check`]: `tracked` là mọi file git theo dõi, `documents` là các file Markdown cần kiểm.
fn check_documents(tracked: &[String], documents: &HashMap<String, String>) -> Vec<Violation> {
    let files: BTreeSet<&str> = tracked.iter().map(String::as_str).collect();
    let mut directories = BTreeSet::new();
    for file in tracked {
        let mut rest = file.as_str();
        while let Some((parent, _)) = rest.rsplit_once('/') {
            directories.insert(parent);
            rest = parent;
        }
    }
    let mut anchors: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut names: Vec<&String> = documents.keys().collect();
    names.sort();
    let mut violations = Vec::new();
    for file in names {
        let text = &documents[file];
        for link in links(text) {
            let (path, anchor) = match link.target.split_once('#') {
                Some((path, anchor)) => (path, Some(anchor)),
                None => (link.target.as_str(), None),
            };
            let target = if path.is_empty() {
                file.clone()
            } else {
                match resolve(file, &percent_decode(path)) {
                    Some(target) => target,
                    None => {
                        violations.push(violation(
                            file,
                            link.line,
                            &link.target,
                            "goes above the repository root",
                        ));
                        continue;
                    }
                }
            };
            let trimmed = target.trim_end_matches('/');
            if !files.contains(trimmed) && !directories.contains(trimmed) && !trimmed.is_empty() {
                violations.push(violation(
                    file,
                    link.line,
                    &link.target,
                    &format!("`{trimmed}` is not a file or directory tracked by git"),
                ));
                continue;
            }
            let Some(anchor) = anchor.filter(|anchor| !anchor.is_empty()) else {
                continue;
            };
            if !trimmed.ends_with(".md") {
                continue;
            }
            let Some(target_text) = documents.get(trimmed) else {
                continue;
            };
            let known =
                anchors.entry(trimmed.to_owned()).or_insert_with(|| heading_anchors(target_text));
            let wanted = percent_decode(anchor).to_lowercase();
            if !known.contains(&wanted) {
                violations.push(violation(
                    file,
                    link.line,
                    &link.target,
                    &format!("`{trimmed}` has no heading with anchor `#{wanted}`"),
                ));
            }
        }
    }
    violations
}

fn violation(file: &str, line: usize, target: &str, reason: &str) -> Violation {
    Violation {
        rule: RULE,
        location: format!("{file}:{line}"),
        message: format!("broken link `{target}`: {reason}"),
    }
}

/// Một link tương đối trong file Markdown.
#[derive(Debug, PartialEq)]
struct Link {
    line: usize,
    target: String,
}

/// Mọi link tương đối (không có scheme) ngoài khối code, kèm số dòng (đếm từ 1).
fn links(text: &str) -> Vec<Link> {
    let mut found = Vec::new();
    for (index, line) in prose_lines(text) {
        let line_text = strip_code_spans(line);
        let mut targets = Vec::new();
        // Định nghĩa link kiểu tham chiếu: `[nhãn]: đích`.
        let trimmed = line_text.trim_start();
        if line_text.len() - trimmed.len() <= 3
            && trimmed.starts_with('[')
            && let Some(end) = trimmed.find("]:")
        {
            if let Some(target) = trimmed[end + 2..].split_whitespace().next() {
                targets.push(target.trim_start_matches('<').trim_end_matches('>').to_owned());
            }
        }
        // Link trong dòng: `[chữ](đích "tiêu đề")`, kể cả ảnh `![…](…)`.
        let mut rest = line_text.as_str();
        while let Some(start) = rest.find("](") {
            let after = &rest[start + 2..];
            let mut depth = 0usize;
            let mut end = after.len();
            for (offset, character) in after.char_indices() {
                match character {
                    '(' => depth += 1,
                    ')' if depth == 0 => {
                        end = offset;
                        break;
                    }
                    ')' => depth -= 1,
                    _ => {}
                }
            }
            let inner = after[..end].trim();
            let target = if let Some(stripped) = inner.strip_prefix('<') {
                stripped.split('>').next().unwrap_or_default()
            } else {
                inner.split_whitespace().next().unwrap_or_default()
            };
            targets.push(target.to_owned());
            rest = &after[end.min(after.len())..];
        }
        for target in targets {
            if !target.is_empty() && !has_scheme(&target) {
                found.push(Link { line: index + 1, target });
            }
        }
    }
    found
}

/// Các dòng không nằm trong khối code hay front matter YAML, kèm chỉ số dòng (đếm từ 0).
fn prose_lines(text: &str) -> Vec<(usize, &str)> {
    let mut lines = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut front_matter = text.starts_with("---\n") || text.starts_with("---\r\n");
    for (index, line) in text.lines().enumerate() {
        if front_matter {
            if index > 0 && line.trim_end() == "---" {
                front_matter = false;
            }
            continue;
        }
        let trimmed = line.trim_start();
        let marker =
            trimmed.chars().next().filter(|character| *character == '`' || *character == '~');
        if let Some(character) = marker {
            let count = trimmed.chars().take_while(|c| *c == character).count();
            if count >= 3 {
                match fence {
                    None => {
                        fence = Some((character, count));
                        continue;
                    }
                    Some((open, length))
                        if open == character
                            && count >= length
                            && trimmed[count..].trim().is_empty() =>
                    {
                        fence = None;
                        continue;
                    }
                    Some(_) => {}
                }
            }
        }
        if fence.is_none() {
            lines.push((index, line));
        }
    }
    lines
}

/// Bỏ code trong dòng (`` `…` ``, cả dạng nhiều dấu huyền): ví dụ trong đó không phải link.
fn strip_code_spans(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        out.push_str(&rest[..start]);
        let ticks = rest[start..].chars().take_while(|c| *c == '`').count();
        let delimiter = "`".repeat(ticks);
        let after = &rest[start + ticks..];
        match after.find(delimiter.as_str()) {
            Some(end) => rest = &after[end + ticks..],
            None => {
                // Dấu huyền không đóng: giữ nguyên như Markdown.
                out.push_str(&rest[start..start + ticks]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Có scheme kiểu `https:`, `mailto:` (chữ cái đầu, rồi chữ / số / `+-.`, rồi `:`).
fn has_scheme(target: &str) -> bool {
    let Some((scheme, _)) = target.split_once(':') else {
        return false;
    };
    let mut characters = scheme.chars();
    characters.next().is_some_and(|c| c.is_ascii_alphabetic())
        && characters.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Ghép đường dẫn tương đối với thư mục của file chứa link; `None` khi đi lên quá gốc repo.
fn resolve(file: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = if let Some(absolute) = path.strip_prefix('/') {
        return normalize(Vec::new(), absolute);
    } else {
        file.rsplit_once('/')
            .map(|(directory, _)| directory.split('/').collect())
            .unwrap_or_default()
    };
    parts.retain(|part| !part.is_empty());
    normalize(parts, path)
}

fn normalize<'a>(mut parts: Vec<&'a str>, path: &'a str) -> Option<String> {
    let trailing = path.ends_with('/');
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    let mut joined = parts.join("/");
    if trailing && !joined.is_empty() {
        joined.push('/');
    }
    Some(joined)
}

/// Giải `%XX` (vd `%20`); chuỗi hỏng thì giữ nguyên.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(hex) = text.get(index + 1..index + 3)
            && let Ok(value) = u8::from_str_radix(hex, 16)
        {
            out.push(value);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// Mọi anchor của một file Markdown: slug của tiêu đề (trùng thì thêm `-1`, `-2`… như GitHub) và `id` / `name`
/// HTML viết tay.
fn heading_anchors(text: &str) -> BTreeSet<String> {
    let mut anchors = BTreeSet::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    let lines = prose_lines(text);
    for (position, (_, line)) in lines.iter().enumerate() {
        let heading = atx_heading(line).or_else(|| {
            // Tiêu đề setext: dòng chữ, dòng dưới toàn `=` hay `-` (dòng liền kề, không phải danh sách / bảng).
            let (next_index, next) = lines.get(position + 1)?;
            let (index, _) = lines[position];
            let underline = next.trim();
            let is_underline = !underline.is_empty()
                && (underline.chars().all(|c| c == '=') || underline.chars().all(|c| c == '-'));
            let plain = line.trim();
            let starts_block = plain.is_empty()
                || plain.starts_with(['-', '*', '+', '>', '|', '#', '<'])
                || plain.chars().next().is_some_and(|c| c.is_ascii_digit());
            (*next_index == index + 1 && is_underline && !starts_block).then(|| plain.to_owned())
        });
        if let Some(heading) = heading {
            let base = slug(&heading);
            let count = counts.entry(base.clone()).or_insert(0);
            let anchor = if *count == 0 { base.clone() } else { format!("{base}-{count}") };
            *count += 1;
            anchors.insert(anchor);
        }
        for attribute in ["id=\"", "name=\""] {
            let mut rest = *line;
            while let Some(start) = rest.find(attribute) {
                let after = &rest[start + attribute.len()..];
                if let Some(end) = after.find('"') {
                    anchors.insert(after[..end].to_lowercase());
                }
                rest = after;
            }
        }
    }
    anchors
}

/// Chữ của tiêu đề ATX (`## Chữ ##`), hay `None` nếu dòng không phải tiêu đề.
fn atx_heading(line: &str) -> Option<String> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let trimmed = &line[indent..];
    let level = trimmed.chars().take_while(|c| *c == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &trimmed[level..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let mut text = rest.trim();
    // Dãy `#` đóng ở cuối (phải cách chữ bằng khoảng trắng).
    let without = text.trim_end_matches('#');
    if without.is_empty() || without.ends_with([' ', '\t']) {
        text = without.trim_end();
    }
    Some(text.to_owned())
}

/// Slug của tiêu đề theo GitHub (`github-slugger`): lấy chữ hiển thị (bỏ định dạng Markdown, link còn chữ), chữ
/// thường, bỏ mọi ký tự không phải chữ / số / dấu kết hợp / `-` / `_` / khoảng trắng, mỗi khoảng trắng thành `-`.
/// Chữ Unicode (tiếng Việt có dấu, `đ`) giữ nguyên.
fn slug(heading: &str) -> String {
    rendered_text(heading)
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            '-' | '_' => Some(c),
            // Dấu kết hợp (U+0300–U+036F): tiếng Việt viết dạng tách dấu.
            _ if c.is_alphanumeric() || ('\u{300}'..='\u{36f}').contains(&c) => Some(c),
            _ => None,
        })
        .collect()
}

/// Chữ hiển thị của một dòng Markdown: link `[chữ](đích)` còn `chữ`, bỏ thẻ HTML, dấu nhấn `*` và dấu huyền.
fn rendered_text(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut rest = markdown;
    while let Some(character) = rest.chars().next() {
        if character == '!' && rest[1..].starts_with('[') {
            rest = &rest[1..];
            continue;
        }
        if character == '['
            && let Some(close) = rest.find("](")
            && let Some(end) = rest[close..].find(')')
        {
            out.push_str(&rendered_text(&rest[1..close]));
            rest = &rest[close + end + 1..];
            continue;
        }
        if character == '<'
            && let Some(end) = rest.find('>')
            && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '/')
        {
            rest = &rest[end + 1..];
            continue;
        }
        if !matches!(character, '*' | '`') {
            out.push(character);
        }
        rest = &rest[character.len_utf8()..];
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_theo_github() {
        assert_eq!(slug("Hello World"), "hello-world");
        assert_eq!(slug("Gate — định nghĩa \"xong\""), "gate--định-nghĩa-xong");
        assert_eq!(
            slug("Luật số một: chạy được trên CẢ SQLite và Postgres"),
            "luật-số-một-chạy-được-trên-cả-sqlite-và-postgres"
        );
        assert_eq!(slug("`cargo xtask check` (lint)"), "cargo-xtask-check-lint");
        assert_eq!(slug("See [the guide](docs/A.md) **now**"), "see-the-guide-now");
        assert_eq!(slug("snake_case & co."), "snake_case--co");
        assert_eq!(slug("1.2.0 — 2026-01-01"), "120--2026-01-01");
        // Dấu viết tách (NFD) vẫn giữ.
        assert_eq!(slug("Vie\u{302}\u{323}t"), "vie\u{302}\u{323}t");
    }

    #[test]
    fn tieu_de_trung_them_so() {
        let anchors = heading_anchors(
            "# A\n\n## Ví dụ\n\n## Ví dụ\n\n### Ví dụ ###\n\nSetext\n------\n\n<a id=\"Riêng\"></a>\n",
        );
        let expected: BTreeSet<String> = ["a", "ví-dụ", "ví-dụ-1", "ví-dụ-2", "setext", "riêng"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(anchors, expected);
    }

    #[test]
    fn bo_qua_khoi_code_va_code_trong_dong() {
        let text = "a [x](one.md) `[y](two.md)`\n```\n[z](three.md)\n```\n[w](https://example.com) [m](mailto:a@b)\n[ref]: four.md \"t\"\n";
        let targets: Vec<String> = links(text).into_iter().map(|link| link.target).collect();
        assert_eq!(targets, ["one.md", "four.md"]);
    }

    #[test]
    fn giai_duong_dan() {
        assert_eq!(resolve("docs/guides/a.md", "../B.md").as_deref(), Some("docs/B.md"));
        assert_eq!(resolve("README.md", "./docs/").as_deref(), Some("docs/"));
        assert_eq!(resolve("docs/a.md", "/README.md").as_deref(), Some("README.md"));
        assert_eq!(resolve("a.md", "../x.md"), None);
        assert_eq!(percent_decode("My%20File.md"), "My File.md");
    }

    fn run(documents: &[(&str, &str)], extra: &[&str]) -> Vec<String> {
        let mut tracked: Vec<String> =
            documents.iter().map(|(name, _)| (*name).to_owned()).collect();
        tracked.extend(extra.iter().map(|name| (*name).to_owned()));
        let documents =
            documents.iter().map(|(name, text)| ((*name).to_owned(), (*text).to_owned())).collect();
        check_documents(&tracked, &documents)
            .into_iter()
            .map(|violation| {
                format!("[{}] {}: {}", violation.rule, violation.location, violation.message)
            })
            .collect()
    }

    #[test]
    fn link_dung_khong_bao_loi() {
        let errors = run(
            &[
                (
                    "README.md",
                    "[a](docs/GUIDE.md#cài-đặt) [b](#tổng-quan) [c](docs/) [d](crates/x/src/lib.rs#L3)\n\n# Tổng quan\n",
                ),
                ("docs/GUIDE.md", "# Cài đặt\n[e](../README.md) [f](<../README.md#tổng-quan>)\n"),
            ],
            &["crates/x/src/lib.rs"],
        );
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn phat_hien_link_hong() {
        let errors = run(
            &[
                (
                    "README.md",
                    "# Đầu\n[a](docs/MISSING.md)\n[b](#không-có)\n[c](docs/GUIDE.md#sai)\n[d](../../x.md)\n",
                ),
                ("docs/GUIDE.md", "# Cài đặt\n"),
            ],
            &[],
        );
        assert_eq!(
            errors,
            [
                "[doc-links] README.md:2: broken link `docs/MISSING.md`: `docs/MISSING.md` is not a file or directory tracked by git",
                "[doc-links] README.md:3: broken link `#không-có`: `README.md` has no heading with anchor `#không-có`",
                "[doc-links] README.md:4: broken link `docs/GUIDE.md#sai`: `docs/GUIDE.md` has no heading with anchor `#sai`",
                "[doc-links] README.md:5: broken link `../../x.md`: goes above the repository root",
            ]
        );
    }
}
