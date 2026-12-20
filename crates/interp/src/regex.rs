//! 最小正则/字符串扫描原语（T-DM4-03，DM3/DM4 缺口 P2）
//!
//! 隐私 P2 数字串扫描等场景此前需用 `String.codepoints()` 手写状态机；
//! 本模块提供零外部依赖的正则子集，interp/vm 共享同一实现（parity）：
//! - 字面量、`.`、字符类 `[abc]` / `[a-z]` / `[^...]`
//! - 转义 `\d \D \w \W \s \S \b \B` 与 `\n \r \t`、任意标点转义
//! - 量词 `* + ? {m} {m,} {m,n}`（贪心；尾随 `?` 为惰性）
//! - 分组 `(...)`、或 `|`、锚点 `^ $`
//! 不支持：捕获组回溯引用、Unicode 属性类、内联标志。非法模式 → Err(String)，
//! 调用方统一转 `Flow::Panic`（与 String.split 空分隔符口径一致）。
//! `find_all` 跳过零长度匹配（避免死循环；返回全部非空匹配，左到右不重叠）。

#[derive(Debug, Clone)]
enum Pred {
    Digit,
    NotDigit,
    Word,
    NotWord,
    Space,
    NotSpace,
}

impl Pred {
    fn matches(&self, c: char) -> bool {
        match self {
            Pred::Digit => c.is_ascii_digit(),
            Pred::NotDigit => !c.is_ascii_digit(),
            Pred::Word => c.is_alphanumeric() || c == '_',
            Pred::NotWord => !(c.is_alphanumeric() || c == '_'),
            Pred::Space => c.is_whitespace(),
            Pred::NotSpace => !c.is_whitespace(),
        }
    }
}

#[derive(Debug, Clone)]
enum ClassItem {
    Char(char),
    Range(char, char),
    Pred(Pred),
}

impl ClassItem {
    fn matches(&self, c: char) -> bool {
        match self {
            ClassItem::Char(x) => *x == c,
            ClassItem::Range(a, b) => *a <= c && c <= *b,
            ClassItem::Pred(p) => p.matches(c),
        }
    }
}

#[derive(Debug, Clone)]
enum Node {
    Alt(Vec<Vec<Node>>),
    Char(char),
    Any,
    Class {
        neg: bool,
        items: Vec<ClassItem>,
    },
    Start,
    End,
    WordBoundary(bool),
    Repeat {
        inner: Box<Node>,
        min: usize,
        max: Option<usize>,
        greedy: bool,
    },
    Group(Box<Node>),
}

struct Parser<'a> {
    cs: &'a [char],
    i: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<char> {
        self.cs.get(self.i).copied()
    }
    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.i += 1;
        Some(c)
    }
    fn err(&self, msg: &str) -> String {
        format!("regex 语法错误：{msg}（偏移 {}）", self.i)
    }

    fn parse_alt(&mut self) -> Result<Node, String> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.i += 1;
            branches.push(self.parse_seq()?);
        }
        if branches.len() == 1 {
            let mut b = branches.pop().unwrap();
            if b.len() == 1 {
                return Ok(b.pop().unwrap());
            }
            return Ok(Node::Alt(vec![b]));
        }
        Ok(Node::Alt(branches))
    }

    fn parse_seq(&mut self) -> Result<Vec<Node>, String> {
        let mut seq = Vec::new();
        while let Some(c) = self.peek() {
            if c == ')' || c == '|' {
                break;
            }
            seq.push(self.parse_piece()?);
        }
        Ok(seq)
    }

    fn parse_piece(&mut self) -> Result<Node, String> {
        let atom = self.parse_atom()?;
        let Some(q) = self.peek() else {
            return Ok(atom);
        };
        let (min, max) = match q {
            '*' => {
                self.i += 1;
                (0, None)
            }
            '+' => {
                self.i += 1;
                (1, None)
            }
            '?' => {
                self.i += 1;
                (0, Some(1))
            }
            '{' => match self.try_brace_quantifier() {
                Some((min, max)) => (min, max),
                None => return Ok(atom),
            },
            _ => return Ok(atom),
        };
        let mut greedy = true;
        if self.peek() == Some('?') {
            self.i += 1;
            greedy = false;
        }
        Ok(Node::Repeat {
            inner: Box::new(atom),
            min,
            max,
            greedy,
        })
    }

    /// 尝试解析 `{m}` / `{m,}` / `{m,n}`；不合法返回 None（不消费，按字面量处理）
    fn try_brace_quantifier(&mut self) -> Option<(usize, Option<usize>)> {
        let save = self.i;
        self.i += 1; // '{'
        let mut m = String::new();
        while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            m.push(self.next().unwrap());
        }
        if m.is_empty() {
            self.i = save;
            return None;
        }
        let min: usize = m.parse().ok()?;
        let max = match self.peek() {
            Some('}') => {
                self.i += 1;
                Some(min)
            }
            Some(',') => {
                self.i += 1;
                let mut n = String::new();
                while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                    n.push(self.next().unwrap());
                }
                if self.peek() != Some('}') {
                    self.i = save;
                    return None;
                }
                self.i += 1;
                if n.is_empty() {
                    None
                } else {
                    Some(n.parse().ok()?)
                }
            }
            _ => {
                self.i = save;
                return None;
            }
        };
        if let Some(mx) = max {
            if mx < min {
                self.i = save;
                return None;
            }
        }
        if min > 10000 || max.map_or(false, |mx| mx > 10000) {
            self.i = save;
            return None;
        }
        Some((min, max))
    }

    fn parse_atom(&mut self) -> Result<Node, String> {
        let Some(c) = self.next() else {
            return Err(self.err("意外结束"));
        };
        match c {
            '(' => {
                let inner = self.parse_alt()?;
                if self.next() != Some(')') {
                    return Err(self.err("缺少 ')'"));
                }
                Ok(Node::Group(Box::new(inner)))
            }
            '[' => self.parse_class(),
            '.' => Ok(Node::Any),
            '^' => Ok(Node::Start),
            '$' => Ok(Node::End),
            '\\' => self.parse_escape_atom(),
            '*' | '+' | '?' => Err(self.err("量词缺少目标")),
            _ => Ok(Node::Char(c)),
        }
    }

    fn parse_escape_atom(&mut self) -> Result<Node, String> {
        let Some(c) = self.next() else {
            return Err(self.err("反斜杠后缺少字符"));
        };
        Ok(match c {
            'd' => Node::Class {
                neg: false,
                items: vec![ClassItem::Pred(Pred::Digit)],
            },
            'D' => Node::Class {
                neg: false,
                items: vec![ClassItem::Pred(Pred::NotDigit)],
            },
            'w' => Node::Class {
                neg: false,
                items: vec![ClassItem::Pred(Pred::Word)],
            },
            'W' => Node::Class {
                neg: false,
                items: vec![ClassItem::Pred(Pred::NotWord)],
            },
            's' => Node::Class {
                neg: false,
                items: vec![ClassItem::Pred(Pred::Space)],
            },
            'S' => Node::Class {
                neg: false,
                items: vec![ClassItem::Pred(Pred::NotSpace)],
            },
            'b' => Node::WordBoundary(true),
            'B' => Node::WordBoundary(false),
            'n' => Node::Char('\n'),
            'r' => Node::Char('\r'),
            't' => Node::Char('\t'),
            other => Node::Char(other),
        })
    }

    fn parse_class_char(&mut self) -> Result<Option<ClassItem>, String> {
        let Some(c) = self.next() else {
            return Err(self.err("字符类未闭合"));
        };
        if c == '\\' {
            let Some(e) = self.next() else {
                return Err(self.err("反斜杠后缺少字符"));
            };
            return Ok(Some(match e {
                'd' => ClassItem::Pred(Pred::Digit),
                'D' => ClassItem::Pred(Pred::NotDigit),
                'w' => ClassItem::Pred(Pred::Word),
                'W' => ClassItem::Pred(Pred::NotWord),
                's' => ClassItem::Pred(Pred::Space),
                'S' => ClassItem::Pred(Pred::NotSpace),
                'n' => ClassItem::Char('\n'),
                'r' => ClassItem::Char('\r'),
                't' => ClassItem::Char('\t'),
                other => ClassItem::Char(other),
            }));
        }
        Ok(Some(ClassItem::Char(c)))
    }

    fn parse_class(&mut self) -> Result<Node, String> {
        let neg = if self.peek() == Some('^') {
            self.i += 1;
            true
        } else {
            false
        };
        let mut items = Vec::new();
        let mut first = true;
        loop {
            match self.peek() {
                None => return Err(self.err("字符类未闭合")),
                Some(']') if !first => {
                    self.i += 1;
                    break;
                }
                _ => {}
            }
            first = false;
            let item = self.parse_class_char()?.unwrap();
            if let ClassItem::Char(start) = item {
                if self.peek() == Some('-') && self.cs.get(self.i + 1) != Some(&']') {
                    self.i += 1; // '-'
                    let Some(ClassItem::Char(end)) = self.parse_class_char()? else {
                        return Err(self.err("字符类区间端点非法"));
                    };
                    if end < start {
                        return Err(self.err("字符类区间逆序"));
                    }
                    items.push(ClassItem::Range(start, end));
                    continue;
                }
                items.push(ClassItem::Char(start));
            } else {
                items.push(item);
            }
        }
        Ok(Node::Class { neg, items })
    }
}

fn parse(pattern: &str) -> Result<Node, String> {
    let cs: Vec<char> = pattern.chars().collect();
    let mut p = Parser { cs: &cs, i: 0 };
    let ast = p.parse_alt()?;
    if p.i != cs.len() {
        return Err(p.err("多余的 ')'"));
    }
    Ok(ast)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn push_unique(out: &mut Vec<usize>, v: usize) {
    if !out.contains(&v) {
        out.push(v);
    }
}

fn match_seq(nodes: &[Node], chars: &[char], i: usize) -> Vec<usize> {
    if nodes.is_empty() {
        return vec![i];
    }
    let mut out = Vec::new();
    for mid in match_node(&nodes[0], chars, i) {
        for e in match_seq(&nodes[1..], chars, mid) {
            push_unique(&mut out, e);
        }
    }
    out
}

fn repeat_ends(
    inner: &Node,
    min: usize,
    max: Option<usize>,
    greedy: bool,
    chars: &[char],
    i: usize,
    count: usize,
    out: &mut Vec<usize>,
) {
    let can_more = max.map_or(true, |m| count < m) && count < 10000;
    if !greedy && count >= min {
        push_unique(out, i);
    }
    if can_more {
        for e in match_node(inner, chars, i) {
            if e == i {
                // 零宽子表达式：仅在未满足下限时推进计数，避免无限递归
                if count < min {
                    repeat_ends(inner, min, max, greedy, chars, e, count + 1, out);
                }
            } else {
                repeat_ends(inner, min, max, greedy, chars, e, count + 1, out);
            }
        }
    }
    if greedy && count >= min {
        push_unique(out, i);
    }
}

fn match_node(node: &Node, chars: &[char], i: usize) -> Vec<usize> {
    match node {
        Node::Alt(branches) => {
            let mut out = Vec::new();
            for b in branches {
                for e in match_seq(b, chars, i) {
                    push_unique(&mut out, e);
                }
            }
            out
        }
        Node::Char(c) => {
            if chars.get(i) == Some(c) {
                vec![i + 1]
            } else {
                vec![]
            }
        }
        Node::Any => {
            if i < chars.len() {
                vec![i + 1]
            } else {
                vec![]
            }
        }
        Node::Class { neg, items } => {
            let Some(&c) = chars.get(i) else {
                return vec![];
            };
            let hit = items.iter().any(|it| it.matches(c));
            if hit != *neg {
                vec![i + 1]
            } else {
                vec![]
            }
        }
        Node::Start => {
            if i == 0 {
                vec![i]
            } else {
                vec![]
            }
        }
        Node::End => {
            if i == chars.len() {
                vec![i]
            } else {
                vec![]
            }
        }
        Node::WordBoundary(want) => {
            let before = i > 0 && is_word(chars[i - 1]);
            let after = i < chars.len() && is_word(chars[i]);
            let is_b = before != after;
            if is_b == *want {
                vec![i]
            } else {
                vec![]
            }
        }
        Node::Repeat {
            inner,
            min,
            max,
            greedy,
        } => {
            let mut out = Vec::new();
            repeat_ends(inner, *min, *max, *greedy, chars, i, 0, &mut out);
            out
        }
        Node::Group(inner) => match_node(inner, chars, i),
    }
}

fn find_end(ast: &Node, chars: &[char], start: usize) -> Option<usize> {
    match_node(ast, chars, start).first().copied()
}

/// 是否存在匹配
pub fn regex_is_match(pattern: &str, text: &str) -> Result<bool, String> {
    let ast = parse(pattern)?;
    let chars: Vec<char> = text.chars().collect();
    for start in 0..=chars.len() {
        if find_end(&ast, &chars, start).is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 首个匹配文本（含零长度匹配）
pub fn regex_find(pattern: &str, text: &str) -> Result<Option<String>, String> {
    let ast = parse(pattern)?;
    let chars: Vec<char> = text.chars().collect();
    for start in 0..=chars.len() {
        if let Some(end) = find_end(&ast, &chars, start) {
            return Ok(Some(chars[start..end].iter().collect()));
        }
    }
    Ok(None)
}

/// 全部非空匹配（左到右不重叠；零长度匹配跳过）
pub fn regex_find_all(pattern: &str, text: &str) -> Result<Vec<String>, String> {
    let ast = parse(pattern)?;
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < chars.len() {
        let mut found = None;
        for start in pos..chars.len() {
            if let Some(end) = find_end(&ast, &chars, start) {
                if end > start {
                    found = Some((start, end));
                    break;
                }
            }
        }
        let Some((start, end)) = found else {
            break;
        };
        out.push(chars[start..end].iter().collect());
        pos = end;
    }
    Ok(out)
}
