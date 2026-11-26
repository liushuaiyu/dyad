//! 泛型 fn 解析调试（保留供排查用）：只验证能否解析，不检查 AST 形态
fn main() {
    let srcs = [
        "fn pick[T](x: T) -> T:\n    return x\n",
        "fn pair[A, B](a: A, b: B) -> (A, B):\n    return (a, b)\n",
        "fn wrap[T](x: T) -> Option[T]:\n    return Some(x)\n",
        "struct Holder:\n    v: Int\n\nimpl Holder:\n    fn map_to[U](self, f: fn(Int) -> U) -> U:\n        return f(self.v)\n",
    ];
    for (i, src) in srcs.iter().enumerate() {
        match dyad_syntax::parse(src) {
            Ok(_) => println!("{i} OK"),
            Err(e) => println!("{i} ERR: {e}"),
        }
    }
}
