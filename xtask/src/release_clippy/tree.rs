//! Cấu trúc ngoặc của dãy token một file, và ranh giới item / câu lệnh tính từ đó.

use crate::rust_tokens::Token;

/// Token mở đầu một item hay câu lệnh mới: sau nhóm `{…}` mà gặp chúng thì item trước đã hết.
const ITEM_STARTS: &[&str] = &[
    "#",
    "pub",
    "fn",
    "impl",
    "struct",
    "enum",
    "trait",
    "mod",
    "use",
    "const",
    "static",
    "type",
    "let",
    "async",
    "unsafe",
    "extern",
    "macro_rules",
    "union",
];

pub struct Tree<'a> {
    pub tokens: &'a [Token],
    /// Vị trí dấu đóng của mỗi dấu mở.
    pub close: Vec<Option<usize>>,
    /// Vị trí dấu đóng → dấu mở.
    open: Vec<Option<usize>>,
    /// Dấu mở của nhóm trong cùng chứa token (dấu mở / đóng thuộc nhóm bên ngoài).
    pub parent: Vec<Option<usize>>,
}

impl<'a> Tree<'a> {
    /// `None`: ngoặc không khớp.
    pub fn new(tokens: &'a [Token]) -> Option<Tree<'a>> {
        let mut close = vec![None; tokens.len()];
        let mut open = vec![None; tokens.len()];
        let mut parent = vec![None; tokens.len()];
        let mut stack: Vec<usize> = Vec::new();
        for (i, token) in tokens.iter().enumerate() {
            parent[i] = stack.last().copied();
            match token.text.as_str() {
                "(" | "[" | "{" => stack.push(i),
                ")" | "]" | "}" => {
                    let start = stack.pop()?;
                    let pair = (tokens[start].text.as_str(), token.text.as_str());
                    if !matches!(pair, ("(", ")") | ("[", "]") | ("{", "}")) {
                        return None;
                    }
                    close[start] = Some(i);
                    open[i] = Some(start);
                    parent[i] = stack.last().copied();
                }
                _ => {}
            }
        }
        stack.is_empty().then_some(Tree { tokens, close, open, parent })
    }

    pub fn text(&self, i: usize) -> &str {
        self.tokens.get(i).map_or("", |token| token.text.as_str())
    }

    /// Hết nhóm chứa `i` (vị trí dấu đóng, hay cuối file).
    fn group_end(&self, i: usize) -> usize {
        self.parent[i].and_then(|open| self.close[open]).unwrap_or(self.tokens.len())
    }

    /// Vùng của item / câu lệnh bắt đầu ở `start` (sau các thuộc tính): tới `;` hay `,` cùng cấp, tới hết nhóm chứa
    /// nó, hay tới sau nhóm `{…}` cùng cấp mà token kế mở item mới. Thừa thì không sao (chỉ bảo thủ hơn).
    ///
    /// `,` chỉ kết thúc item trong thân `struct` / `enum` / `union` (trường, biến thể; không tính `,` trong `<…>`) và
    /// trong thân hàm / biểu thức; ở cấp item (`mod`, file, `impl`, `trait`) `,` nằm trong generic hay `where`.
    pub fn item_end(&self, start: usize) -> usize {
        let end = start.checked_sub(1).map_or(self.tokens.len(), |before| self.group_end(before));
        let parent = start.checked_sub(1).and_then(|before| {
            // Nhóm chứa `start`: cùng nhóm với token ngay trước, trừ khi token đó là dấu mở của nhóm.
            if matches!(self.text(before), "(" | "[" | "{") {
                Some(before)
            } else {
                self.parent[before]
            }
        });
        let owner = parent.and_then(|open| self.owner(open));
        let item_level = parent.is_none() || matches!(owner, Some("mod" | "impl" | "trait"));
        let fields = matches!(owner, Some("struct" | "enum" | "union"));
        let mut angle = 0i32;
        let mut i = start;
        while i < end {
            match self.text(i) {
                "<" if fields => {
                    angle += 1;
                    i += 1;
                }
                ">" if fields && angle > 0 => {
                    angle -= 1;
                    i += 1;
                }
                ";" => return i + 1,
                "," if !item_level && angle == 0 => return i + 1,
                "(" | "[" | "{" => {
                    let Some(close) = self.close[i] else { return end };
                    if self.text(i) == "{"
                        && (close + 1 >= end || ITEM_STARTS.contains(&self.text(close + 1)))
                    {
                        return close + 1;
                    }
                    i = close + 1;
                }
                _ => i += 1,
            }
        }
        end
    }

    /// Đầu item / câu lệnh chứa token `i`: lùi tới sau `;`, `,`, `}` hay dấu mở cùng cấp.
    pub fn item_start(&self, i: usize) -> usize {
        let mut j = i;
        while let Some(previous) = j.checked_sub(1) {
            if self.parent[previous] != self.parent[i] {
                break;
            }
            match self.text(previous) {
                ";" | "," | "}" => break,
                ")" | "]" => j = self.open[previous].unwrap_or(previous),
                _ => j = previous,
            }
        }
        j
    }

    /// Item sở hữu nhóm ngoặc chứa token `i` (từ đầu item tới hết dấu đóng), hay cả file khi `i` ở cấp ngoài cùng.
    pub fn enclosing(&self, i: usize) -> (usize, usize) {
        match self.parent[i] {
            Some(open) => {
                (self.item_start(open), self.close[open].map_or(self.tokens.len(), |c| c + 1))
            }
            None => (0, self.tokens.len()),
        }
    }

    /// Từ khoá của item sở hữu nhóm mở ở `open` (`struct`, `enum`, `union`, `mod`, `impl`, `trait`), `None` với thân
    /// hàm, khối lệnh, biểu thức.
    pub fn owner(&self, open: usize) -> Option<&str> {
        (self.item_start(open)..open)
            .map(|i| self.text(i))
            .find(|text| {
                matches!(*text, "struct" | "enum" | "union" | "mod" | "impl" | "trait" | "fn")
            })
            .filter(|text| *text != "fn")
    }

    /// Dòng (đầu, cuối) của token `[start, end)`, kể cả comment / tài liệu ngay trước token đầu.
    pub fn lines(&self, start: usize, end: usize) -> (usize, usize) {
        let first = match start.checked_sub(1) {
            Some(previous) => self
                .tokens
                .get(start)
                .map_or(usize::MAX, |t| t.first_line)
                .min(self.tokens[previous].last_line + 1),
            None => 1,
        };
        let last = end
            .checked_sub(1)
            .and_then(|last| self.tokens.get(last))
            .map_or(first, |token| token.last_line);
        (first, last.max(first))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rust_tokens::spanned;

    #[test]
    fn het_item_theo_dau_cham_phay_dau_phay_hay_item_moi() {
        let tokens = spanned(
            "fn a() { x } impl S {} struct T { field: u8, b: u8 } let y = if c { 1 } else { 2 };",
        )
        .unwrap();
        let tree = Tree::new(&tokens).unwrap();
        let at = |text: &str| tokens.iter().position(|t| t.text == text).unwrap();
        // `fn a() { x }` hết ngay trước `impl`.
        assert_eq!(tree.text(tree.item_end(at("fn"))), "impl");
        // Trường `a: u8,` hết ở dấu phẩy.
        assert_eq!(tree.text(tree.item_end(at("field")) - 1), ",");
        // `let … else { 2 };` đi qua `else`.
        assert_eq!(tree.item_end(at("let")), tokens.len());
        assert_eq!(tree.enclosing(at("x")), (0, at("impl")));
        // Ở cấp item, `,` trong generic không cắt item; trong thân struct, `,` trong `<…>` cũng không.
        let generic =
            spanned("fn f<A: Copy, B>() { g() } struct S { m: Map<A, B>, n: u8 }").unwrap();
        let tree = Tree::new(&generic).unwrap();
        let at = |text: &str| generic.iter().position(|t| t.text == text).unwrap();
        assert_eq!(tree.text(tree.item_end(0)), "struct");
        assert_eq!(tree.text(tree.item_end(at("m"))), "n");
    }
}
