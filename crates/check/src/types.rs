//! 类型表示与单化（union-find 风格替换表）
//!
//! - `Ty::Var` 是推断变量；`bind` 时做 occurs 检查
//! - `Ty::Unknown` 是"外部未解析名"的宽容占位（FFI / 未实现的方法分派），
//!   与任意类型可单化——v0 原型靠它让三个示例在外部依赖未知的情况下仍可推断

use std::collections::HashMap;
use std::rc::Rc;

#[derive(Debug, Clone)]
pub enum Ty {
    Unit,
    Never,
    /// 宽容占位：与任意类型单化成功
    Unknown,
    Int,
    Float,
    Bool,
    String,
    Duration,
    /// Python FFI 句柄
    Py,
    Var(u32),
    /// 具名类型：List / Map / Result / Option / Task / JoinError / struct / enum / 外部类型
    Named {
        name: String,
        args: Vec<TyRef>,
    },
    Tuple(Vec<TyRef>),
    Fn {
        params: Vec<TyRef>,
        ret: TyRef,
    },
}

pub type TyRef = Rc<Ty>;

// ── 便捷构造 ────────────────────────────────────────────────

pub fn named(name: &str, args: Vec<TyRef>) -> TyRef {
    Rc::new(Ty::Named {
        name: name.into(),
        args,
    })
}
pub fn tint() -> TyRef {
    Rc::new(Ty::Int)
}
pub fn tfloat() -> TyRef {
    Rc::new(Ty::Float)
}
pub fn tbool() -> TyRef {
    Rc::new(Ty::Bool)
}
pub fn tstring() -> TyRef {
    Rc::new(Ty::String)
}
pub fn tduration() -> TyRef {
    Rc::new(Ty::Duration)
}
pub fn tunit() -> TyRef {
    Rc::new(Ty::Unit)
}
pub fn tnever() -> TyRef {
    Rc::new(Ty::Never)
}
pub fn tpy() -> TyRef {
    Rc::new(Ty::Py)
}
pub fn tunknown() -> TyRef {
    Rc::new(Ty::Unknown)
}
pub fn tuple_ty(ts: Vec<TyRef>) -> TyRef {
    Rc::new(Ty::Tuple(ts))
}
pub fn fn_ty(params: Vec<TyRef>, ret: TyRef) -> TyRef {
    Rc::new(Ty::Fn { params, ret })
}

/// 多态方案：`gens` 是 `ty` 中每次使用需替换为新变量的变量 id
#[derive(Debug, Clone)]
pub struct Scheme {
    pub gens: Vec<u32>,
    pub ty: TyRef,
}

/// 方法签名：sig 首参为 self（has_self=true 时）
#[derive(Debug, Clone)]
pub struct MethodSig {
    pub scheme: Scheme,
    pub has_self: bool,
}

/// 单化用错误：两个已解析但不匹配的类型
pub type UErr = (TyRef, TyRef);
pub type UResult = Result<(), UErr>;

/// 替换表（union-find）
#[derive(Default)]
pub struct Subst {
    map: HashMap<u32, TyRef>,
}

impl Subst {
    /// 深度解析：把变量追到底，并解析复合类型的成分
    pub fn resolve(&self, t: &TyRef) -> TyRef {
        match &**t {
            Ty::Var(id) => self
                .map
                .get(id)
                .map_or_else(|| t.clone(), |t2| self.resolve(t2)),
            Ty::Named { name, args } => named(name, args.iter().map(|a| self.resolve(a)).collect()),
            Ty::Tuple(ts) => tuple_ty(ts.iter().map(|a| self.resolve(a)).collect()),
            Ty::Fn { params, ret } => fn_ty(
                params.iter().map(|a| self.resolve(a)).collect(),
                self.resolve(ret),
            ),
            _ => t.clone(),
        }
    }

    pub fn bind(&mut self, id: u32, t: TyRef) -> UResult {
        if self.occurs(id, &t) {
            return Err((Rc::new(Ty::Var(id)), t));
        }
        self.map.insert(id, t);
        Ok(())
    }

    fn occurs(&self, id: u32, t: &TyRef) -> bool {
        match &**t {
            Ty::Var(x) => *x == id,
            Ty::Named { args, .. } => args.iter().any(|a| self.occurs(id, a)),
            Ty::Tuple(ts) => ts.iter().any(|a| self.occurs(id, a)),
            Ty::Fn { params, ret } => {
                params.iter().any(|a| self.occurs(id, a)) || self.occurs(id, ret)
            }
            _ => false,
        }
    }

    /// 单化。失败时返回两个已解析的类型（供诊断展示）。
    pub fn unify(&mut self, a: &TyRef, b: &TyRef) -> UResult {
        let a = self.resolve(a);
        let b = self.resolve(b);
        match (&*a, &*b) {
            // 宽容占位与底类型：与任意类型单化
            (Ty::Unknown, _) | (_, Ty::Unknown) | (Ty::Never, _) | (_, Ty::Never) => Ok(()),
            (Ty::Unit, Ty::Unit) => Ok(()),
            // C14：Unit ⇔ 空元组互等（注解写 Result[(), E] 与 Result[Unit, E] 同型）
            (Ty::Unit, Ty::Tuple(x)) if x.is_empty() => Ok(()),
            (Ty::Tuple(x), Ty::Unit) if x.is_empty() => Ok(()),
            (Ty::Int, Ty::Int)
            | (Ty::Float, Ty::Float)
            | (Ty::Bool, Ty::Bool)
            | (Ty::String, Ty::String)
            | (Ty::Duration, Ty::Duration)
            | (Ty::Py, Ty::Py) => Ok(()),
            (Ty::Var(x), Ty::Var(y)) if x == y => Ok(()),
            (Ty::Var(x), _) => self.bind(*x, b),
            (_, Ty::Var(y)) => self.bind(*y, a),
            (Ty::Named { name: n1, args: a1 }, Ty::Named { name: n2, args: a2 })
                if n1 == n2 && a1.len() == a2.len() =>
            {
                for (x, y) in a1.iter().zip(a2) {
                    self.unify(x, y).map_err(|_| (a.clone(), b.clone()))?;
                }
                Ok(())
            }
            (Ty::Tuple(x), Ty::Tuple(y)) if x.len() == y.len() => {
                for (x, y) in x.iter().zip(y) {
                    self.unify(x, y).map_err(|_| (a.clone(), b.clone()))?;
                }
                Ok(())
            }
            (
                Ty::Fn {
                    params: p1,
                    ret: r1,
                },
                Ty::Fn {
                    params: p2,
                    ret: r2,
                },
            ) if p1.len() == p2.len() => {
                for (x, y) in p1.iter().zip(p2) {
                    self.unify(x, y).map_err(|_| (a.clone(), b.clone()))?;
                }
                self.unify(r1, r2).map_err(|_| (a.clone(), b.clone()))
            }
            _ => Err((a, b)),
        }
    }
}

/// 方法表 / 错误消息用的类型键
pub fn ty_key(t: &TyRef) -> Option<String> {
    match &**t {
        Ty::Int => Some("Int".into()),
        Ty::Float => Some("Float".into()),
        Ty::Bool => Some("Bool".into()),
        Ty::String => Some("String".into()),
        Ty::Duration => Some("Duration".into()),
        Ty::Py => Some("Py".into()),
        Ty::Named { name, .. } => Some(name.clone()),
        _ => None,
    }
}

/// 人读类型显示（用于诊断与测试断言）
pub fn ty_display(t: &TyRef) -> String {
    match &**t {
        Ty::Unit => "Unit".into(),
        Ty::Never => "never".into(),
        Ty::Unknown => "?".into(),
        Ty::Int => "Int".into(),
        Ty::Float => "Float".into(),
        Ty::Bool => "Bool".into(),
        Ty::String => "String".into(),
        Ty::Duration => "Duration".into(),
        Ty::Py => "Py".into(),
        Ty::Var(_) => "?".into(),
        Ty::Named { name, args } => {
            if args.is_empty() {
                name.clone()
            } else {
                format!(
                    "{}[{}]",
                    name,
                    args.iter().map(ty_display).collect::<Vec<_>>().join(", ")
                )
            }
        }
        Ty::Tuple(ts) => format!(
            "({})",
            ts.iter().map(ty_display).collect::<Vec<_>>().join(", ")
        ),
        Ty::Fn { params, ret } => format!(
            "fn({}) -> {}",
            params.iter().map(ty_display).collect::<Vec<_>>().join(", "),
            ty_display(ret)
        ),
    }
}
