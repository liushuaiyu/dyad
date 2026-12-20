//! Dyad 结构化诊断框架 v0
//!
//! 定位主张 #1：错误信息必须"机器可解析 + 告诉人怎么改"。
//! 每条诊断 = 错误码 + 严重度 + 位置 + 消息 + 修复建议（hint）。
//! JSON 输出为手写实现，无外部依赖——供 AI Agent 程序化消费（Phase 2 接入）。
//!
//! 错误码表（v0.1）：
//! | 码     | 含义                                   |
//! |--------|----------------------------------------|
//! | D0001  | 非法字符（含 @ 等明确不支持的语法）     |
//! | D0002  | 字符串未闭合 / 非法转义                 |
//! | D0003  | 制表符缩进（缩进只允许空格）            |
//! | D0004  | 不一致的缩进（不匹配任何上级层级）      |
//! | D0005  | 括号问题（未匹配 / 文件级未闭合）       |
//! | D0006  | 语法错误（默认：此处应为 X）            |
//! | D0007  | 比较运算符不可链式                      |
//! | D0008  | 位置参数出现在命名参数之后              |
//! | D0009  | 闭包多语句（v0.1 仅单表达式体）         |
//! | D0010  | 块未闭合（缺 DEDENT）                   |
//! | D0011  | 语句后应为换行                          |
//! | D0012  | 泛型方法缺少调用括号                    |
//! | D0013  | 字符串插值非法（未闭合 / 嵌套）         |
//! | D0101  | 类型不匹配（类型检查，crates/check）    |
//! | D0102  | 未知名称 / 未知类型名（crates/check，2026-11-11 启用）    |
//! | D0103  | `?` 仅作用于 Result                     |
//! | D0104  | if/guard 条件应为 Bool                  |
//! | D0105  | match 不穷尽                            |
//! | D0106  | `T?` 不可叠用（Option[Option[T]]）      |
//! | D0107  | 闭包捕获 let mut 绑定                   |
//! | D0108  | Task 重复 join（结果一次性消费）        |
//! | D0113  | select 臂操作须为 recv()/join() 方法调用 |
//! | D0116  | 测试函数不应声明参数（dyad test 无参调用） |
//! | D0117  | 裸标识符模式与 enum 变体同名（绑定模式误用，告警级不阻断） |
//! | D0119  | 本地模块名与内建前缀同名，use 未写 `./` 被当外部依赖（告警级不阻断） |
//! | D0120  | 项目模式入口不可达的 `.dyad` 文件（check/test 不覆盖，告警级不阻断） |
//! | D0121  | 向不可变绑定写入键/下标（需 `let mut` 根绑定，RFC-0009） |
//! | D0122  | 空 Map 字面量 `{}` 缺少类型上下文（RFC-0009） |

/// 诊断严重度
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    /// 提示级（如 D0110 spawn 未 join）：不阻断 check/build/publish
    Hint,
}

impl Severity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Hint => "hint",
        }
    }
}

/// 相关位置：指向错误源头/定义处，帮 Agent（和人）快速定位改动点
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// 1 起始行号
    pub line: usize,
    /// 1 起始列号
    pub col: usize,
    pub message: String,
}

/// 结构化诊断：一条可定位、可解析、带修复建议的错误/警告
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// 错误码，如 "D0007"
    pub code: &'static str,
    pub severity: Severity,
    /// 源文件名（C11 批：多文件项目诊断定位；空串 = 单文件/未知，渲染不带前缀）
    pub file: String,
    /// 1 起始行号
    pub line: usize,
    /// 1 起始列号
    pub col: usize,
    /// 人读消息
    pub message: String,
    /// "怎么改"建议
    pub hint: &'static str,
    /// 相关位置（无则空）
    pub notes: Vec<Note>,
}

impl Diagnostic {
    /// 人读渲染：
    /// ```text
    /// D0007 [error] 3:9: 比较运算符不可链式
    ///   → 用 and 显式连接：a < b and b < c
    ///   · 5:3: enum Status 定义于此
    /// ```
    /// 带文件名时（C11 多文件项目）：
    /// ```text
    /// D0101 [error] engine.dyad:12:5: …
    /// ```
    pub fn render(&self) -> String {
        let pos = if self.file.is_empty() {
            format!("{}:{}", self.line, self.col)
        } else {
            format!("{}:{}:{}", self.file, self.line, self.col)
        };
        let mut s = format!(
            "{} [{}] {}: {}",
            self.code,
            self.severity.as_str(),
            pos,
            self.message
        );
        if !self.hint.is_empty() {
            s.push_str("\n  → ");
            s.push_str(self.hint);
        }
        for n in &self.notes {
            s.push_str(&format!("\n  · {}:{}: {}", n.line, n.col, n.message));
        }
        s
    }

    /// 附带相关位置（builder）
    pub fn with_notes(mut self, notes: Vec<Note>) -> Self {
        self.notes = notes;
        self
    }

    /// 改写严重级（builder）：提示级诊断用 Hint，不阻断 check/build
    pub fn with_severity(mut self, severity: Severity) -> Self {
        self.severity = severity;
        self
    }

    /// JSON 输出（手写转义，无 serde 依赖）
    /// ```json
    /// {"code":"D0007","severity":"error","file":"","line":3,"col":9,"message":"…","hint":"…",
    ///  "notes":[{"line":5,"col":3,"message":"…"}]}
    /// ```
    pub fn to_json(&self) -> String {
        let notes = self
            .notes
            .iter()
            .map(|n| {
                format!(
                    "{{\"line\":{},\"col\":{},\"message\":\"{}\"}}",
                    n.line,
                    n.col,
                    json_escape(&n.message)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"code\":\"{}\",\"severity\":\"{}\",\"file\":\"{}\",\"line\":{},\"col\":{},\"message\":\"{}\",\"hint\":\"{}\",\"notes\":[{}]}}",
            self.code,
            self.severity.as_str(),
            json_escape(&self.file),
            self.line,
            self.col,
            json_escape(&self.message),
            json_escape(self.hint),
            notes,
        )
    }
}

/// JSON 字符串转义：引号、反斜杠、控制字符（公开供 CLI 组装顶层 JSON 信封）
pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// 每个错误码一条"怎么改"建议
pub fn hint_for(code: &str) -> &'static str {
    match code {
        "D0001" => "Dyad 不支持此字符/语法。装饰器、宏、位运算等见规格 §9 不支持清单；如需元数据请用 doc 注释或显式声明",
        "D0002" => "检查字符串引号是否配对；转义支持 \\\" \\\\ \\n \\t \\r",
        "D0003" => "把制表符替换为空格（4 空格/层）。注意：带制表符的文件无法通过解析，需先修复再 fmt",
        "D0004" => "对齐到上级块的某个缩进层级；空行与纯注释行不影响缩进判定",
        "D0005" => "检查括号是否配对；括号内可自由换行，跨语句的未闭合括号会被拒绝",
        "D0006" => "对照规格 §3~§7 检查此处语法；若是缩进块问题，确认 ': ' 后新行缩进了 4 空格",
        "D0007" => "拆成两个比较并用 and 连接，如 a < b and b < c",
        "D0008" => "把位置参数移到命名参数之前，或将它改为命名参数",
        "D0009" => "v0.1 闭包仅支持空体或单表达式体；多语句逻辑请提取为具名函数，或改用语句块语法",
        "D0010" => "块以缩进开始就得以缩进结束；检查是否有行缩进不一致导致 DEDENT 缺失",
        "D0011" => "一行一条语句；拆到下一行，或用分号语义之外的换行结束本语句",
        "D0012" => "泛型方法必须调用：写成 .as[Tensor]()；若要访问字段请去掉 [T]",
        "D0013" => "插值内不允许嵌套 '{'、引号或换行；先计算再拼接，如 \"x=\" + str(v)",
        "D0101" => "检查期望类型与实际类型；Dyad 无隐式转换，需要时显式写（如 Int(x)）；注解与初值不符时改正其一",
        "D0102" => "检查拼写；未导入的模块先 use；未定义的变量先 let 绑定",
        "D0103" => "? 只能用在 Result[T, E] 上；可空值（T?）请用 guard let 解包，或用 or 提供默认值",
        "D0104" => "if/guard 的条件必须是 Bool；可空值请先用 guard let 解包再比较",
        "D0105" => "补齐缺失变体的 case，或加 `case _` 通配兜底；join 的 JoinError 必须覆盖 Elapsed/Failed/Cancelled",
        "D0106" => "Option[Option[T]] 无法表达，去掉一层 ?；需要区分三层状态请定义 enum",
        "D0107" => "闭包仅可捕获不可变绑定：去掉该变量的 mut（改为 let），或把用到它的逻辑提取为具名函数",
        "D0108" => "join/join_timeout 一次性消费任务结果：把第一次 join 的 Result 存进变量复用，不要对同一 Task 再次 join",
        "D0110" => "spawn 得到的 Task 变量应消费：调用 join/join_timeout 收取结果与错误；若确不关心结果，直接 spawn 不绑定变量（结构化并发会在作用域收尾）",
        "D0113" => "select 臂只能监视 `ch.recv()` 或 `task.join()`（无实参方法调用）；其他逻辑移入臂体",
        "D0116" => "去掉测试函数的参数列表；测试需要的外部状态在函数体内自行构造（dyad test 以无参方式调用 test_ 前缀函数，每个测试用全新运行时实例隔离运行）",
        "D0117" => "空载荷变体写成 `case X()`，带载荷变体写成 `case X(p)`（或带路径 `case T.X`）；若确要绑定同名变量请改名",
        "D0119" => "本地模块文件名与内建前缀同名，`use x` 会优先按外部依赖解析：把文件改名（如 httpd.dyad），或写显式相对导入 `use ./x` 强制本地优先（fmt 会保留 `./`）",
        "D0120" => "在入口（或可达模块）中 use 该模块；若只想单独检查该文件，用 `dyad check <file>`（项目模式尊重传入路径）",
        "D0121" => "写入 Map 键 / List 下标需要可变根绑定：把声明改为 `let mut x = ...`",
        "D0122" => "空 Map 字面量 `{}` 的键/值类型无法推断：写 `let m: Map[K, V] = {}`（K 为 String/Int/Bool/Float），或作为带 Map 类型的实参/返回值",
        _ => "详见 docs/语法规格_EBNF_v0.1.md",
    }
}

/// 便捷构造：按码生成完整诊断（file 默认空串 = 单文件/未知；多文件诊断
/// 由 checker/modules 从 span.file 注入，C11 批）
pub fn diagnostic(
    code: &'static str,
    line: usize,
    col: usize,
    message: impl Into<String>,
) -> Diagnostic {
    Diagnostic {
        code,
        severity: Severity::Error,
        file: String::new(),
        line,
        col,
        message: message.into(),
        hint: hint_for(code),
        notes: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_includes_code_position_hint() {
        let d = diagnostic("D0007", 3, 9, "比较运算符不可链式");
        let s = d.render();
        assert!(s.starts_with("D0007 [error] 3:9: 比较运算符不可链式"));
        assert!(s.contains("→ 拆成两个比较"));
    }

    #[test]
    fn json_escapes_quotes_and_newline() {
        let d = diagnostic("D0006", 1, 1, "此处应为 \"}\"，实际是 '\n'");
        let j = d.to_json();
        assert!(j.starts_with("{\"code\":\"D0006\""));
        assert!(j.contains("\\\"}\\\""));
        assert!(j.contains("\\n"));
        // 冒烟：能被 JSON 结构粗校验（首尾花括号、字段齐备）
        for key in [
            "\"code\"",
            "\"severity\"",
            "\"line\"",
            "\"col\"",
            "\"message\"",
            "\"hint\"",
            "\"notes\"",
        ] {
            assert!(j.contains(key), "缺字段 {key}");
        }
    }

    #[test]
    fn notes_round_trip_in_render_and_json() {
        let d = diagnostic("D0105", 8, 13, "match 不穷尽：缺少变体 Err").with_notes(vec![Note {
            line: 1,
            col: 5,
            message: "enum Status 定义于此".into(),
        }]);
        let s = d.render();
        assert!(
            s.contains("· 1:5: enum Status 定义于此"),
            "render 应含 notes: {s}"
        );
        let j = d.to_json();
        assert!(
            j.contains("\"notes\":[{\"line\":1,\"col\":5,\"message\":\"enum Status 定义于此\"}]"),
            "JSON 应含 notes: {j}"
        );
        // 无 notes 的诊断输出稳定为空数组（schema 稳定，方便 Agent 消费）
        let plain = diagnostic("D0006", 1, 1, "x").to_json();
        assert!(
            plain.contains("\"notes\":[]"),
            "无 notes 应输出空数组: {plain}"
        );
    }

    #[test]
    fn every_documented_code_has_hint() {
        for code in [
            "D0001", "D0002", "D0003", "D0004", "D0005", "D0006", "D0007", "D0008", "D0009",
            "D0010", "D0011", "D0012", "D0013", "D0101", "D0102", "D0103", "D0104", "D0105",
            "D0106", "D0107", "D0108",
        ] {
            assert!(!hint_for(code).is_empty(), "{code} 缺 hint");
        }
    }
}
