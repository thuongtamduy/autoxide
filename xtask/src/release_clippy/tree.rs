//! Cấu trúc ngoặc của dãy token một file, và ranh giới item / câu lệnh tính từ đó.

use crate::rust_tokens::Token;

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

    /// Vùng của item / câu lệnh bắt đầu ở `start` (sau các thuộc tính): tới `;` hay `,` cùng cấp, tới hết nhóm `{…}`
    /// đầu tiên cùng cấp, hay tới hết nhóm chứa nó. Có thể ngắn hơn thật (`fn f<A, B>`, `if … {} else {}`): vùng
    /// "vắng" ngắn đi chỉ làm gate chạy nhiều hơn; không bao giờ dài hơn item.
    pub fn item_end(&self, start: usize) -> usize {
        let end = start.checked_sub(1).map_or(self.tokens.len(), |before| self.group_end(before));
        let mut i = start;
        while i < end {
            match self.text(i) {
                ";" | "," => return i + 1,
                // Tham số generic / closure mang `cfg` (`<U, #[cfg(…)] T>`, `|a, #[cfg(…)] b|`): `<>` / `||` không là
                // nhóm ngoặc, nên dừng ở dấu đóng của chúng.
                ">" | "|" => return i,
                "{" => return self.close[i].map_or(end, |close| close + 1),
                "(" | "[" => match self.close[i] {
                    Some(close) => i = close + 1,
                    None => return end,
                },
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
    fn het_item_o_dau_cham_phay_dau_phay_hay_sau_nhom_ngoac_nhon() {
        let tokens = spanned(
            "fn a() { x } impl S {} struct T { field: u8, b: u8 } let y = if c { 1 } else { 2 }; m! { z } w;",
        )
        .unwrap();
        let tree = Tree::new(&tokens).unwrap();
        let at = |text: &str| tokens.iter().position(|t| t.text == text).unwrap();
        assert_eq!(tree.text(tree.item_end(at("fn"))), "impl");
        assert_eq!(tree.text(tree.item_end(at("field")) - 1), ",");
        // `if … {}` dừng ở `{ 1 }`: ngắn hơn câu lệnh, không bao giờ dài hơn.
        assert_eq!(tree.text(tree.item_end(at("let"))), "else");
        assert_eq!(tree.text(tree.item_end(at("m"))), "w");
        assert_eq!(tree.enclosing(at("x")), (0, at("impl")));
        let generic = spanned("fn f<U, #[cfg(test)] T>(u: U) { body() }").unwrap();
        let tree = Tree::new(&generic).unwrap();
        let t = generic.iter().position(|t| t.text == "T").unwrap();
        assert_eq!(tree.text(tree.item_end(t)), ">");
    }
}
