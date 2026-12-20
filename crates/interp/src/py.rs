//! pyo3 桥接：Python 对象句柄、跨界数据转换、异常 → PyError（FFI 决策 #16~#26）
//!
//! 设计约定：
//! - `use py.<模块>` 导入的模块、句柄方法调用的对象、未识别的 Python 返回值
//!   统一表示为 [Value::PyHandle]（不透明句柄，决策 #18）
//! - Python 异常绝不静默（决策 #19）：任何 FFI 调用抛出异常 → `Err(PyError 结构体)`
//!   沿 err 侧通道传播，与 .dyi 的 `throws` 声明及 `impl From[PyError]` 收敛配合
//! - 跨界转换（示例 2 §2 约定）：Int/Float/Bool/String/List/Map/元组 按值互转；
//!   其余一律不透明句柄
//!
//! GIL：所有 Python 操作经 `Python::attach`（auto-initialize 自动嵌入解释器）。

use pyo3::prelude::*;
use pyo3::types::{PyAny, PyBool, PyDict, PyFloat, PyInt, PyList, PyModule, PyString, PyTuple};

use crate::value::Value;

/// PyError 结构体值（type=异常类名, message=异常文本）
pub fn py_error_value(type_name: &str, message: &str) -> Value {
    let mut fields = std::collections::HashMap::new();
    fields.insert("type".to_string(), Value::Str(type_name.to_string()));
    fields.insert("message".to_string(), Value::Str(message.to_string()));
    Value::struct_val("PyError", fields)
}

/// PyErr → PyError 结构体值（type=异常类名，message=异常文本）
fn py_err_to_value(err: PyErr, py: Python<'_>) -> Value {
    let type_name = err
        .value(py)
        .get_type()
        .name()
        .map(|n| n.to_string())
        .unwrap_or_else(|_| "Exception".to_string());
    let msg = err
        .value(py)
        .str()
        .map(|s| s.to_string())
        .unwrap_or_else(|_| format!("{err}"));
    py_error_value(&type_name, &msg)
}

// ── 模块导入 ────────────────────────────────────────────────

/// import 模块 → PyHandle
pub fn import_module(name: &str) -> Result<Value, Value> {
    Python::attach(|py| {
        let m: Bound<PyModule> = py.import(name).map_err(|e| py_err_to_value(e, py))?;
        Ok(Value::PyHandle(std::rc::Rc::new(m.into_any().unbind())))
    })
}

// ── 属性 / 下标 ─────────────────────────────────────────────

/// getattr → PyHandle（属性不存在 → 错误消息）
pub fn get_attr(v: &Value, name: &str) -> Result<Value, String> {
    let Value::PyHandle(obj) = v else {
        return Err(format!("不能访问非 Py 句柄的属性：{name}"));
    };
    Python::attach(|py| {
        let attr = obj
            .bind(py)
            .getattr(name)
            .map_err(|_| format!("Py 句柄无属性 {name}"))?;
        Ok(from_value(&attr))
    })
}

/// getitem（键为 Dyad 值，转 Python 后下标）
pub fn get_item(v: &Value, key: &Value) -> Result<Value, String> {
    let Value::PyHandle(obj) = v else {
        return Err("不支持下标访问：非 Py 句柄".into());
    };
    Python::attach(|py| {
        let k = to_python(py, key)?;
        let item = obj.bind(py).get_item(k).map_err(|e| {
            let pv = py_err_to_value(e, py);
            format!("Py 下标访问失败：{}", crate::value::display(&pv))
        })?;
        Ok(from_value(&item))
    })
}

// ── 调用 ────────────────────────────────────────────────────

/// 调用 Py 句柄（可调用对象 / 函数）：位置实参 + 命名实参 → kwargs。
/// Python 异常 → Err(PyError 结构体值)（决策 #19）。
pub fn call_value(v: &Value, pos: &[Value], named: &[(String, Value)]) -> Result<Value, Value> {
    let Value::PyHandle(obj) = v else {
        return Err(Value::Str("调用目标不是 Py 句柄".into()));
    };
    Python::attach(|py| {
        let args: Vec<Py<PyAny>> = pos
            .iter()
            .map(|a| to_python(py, a))
            .collect::<Result<_, String>>()
            .map_err(Value::Str)?;
        let args_t = PyTuple::new(py, &args).map_err(|e| py_err_to_value(e, py))?;
        let kwargs: Option<Bound<'_, PyDict>> = if named.is_empty() {
            None
        } else {
            let d = PyDict::new(py);
            for (k, val) in named {
                let pv = to_python(py, val).map_err(Value::Str)?;
                d.set_item(k, pv).map_err(|e| py_err_to_value(e, py))?;
            }
            Some(d)
        };
        let r = obj
            .bind(py)
            .call(args_t, kwargs.as_ref())
            .map_err(|e| py_err_to_value(e, py))?;
        Ok(from_value(&r))
    })
}

/// `as[T]()` 下转：isinstance 判定 → Option[T]（决策 #18）
/// class_full 为 .dyi 类全名（torch.Tensor）→ 拆模块名 + 属性链解析类对象
pub fn downcast(v: &Value, class_full: &str) -> Result<Value, String> {
    let Value::PyHandle(obj) = v else {
        return Err("as[T]() 接收者应为 Py 句柄，得到非句柄值".into());
    };
    let (module, attrs) = match class_full.split_once('.') {
        Some((m, rest)) => (m, rest),
        None => return Err(format!("as[{class_full}]() 无法解析类名（应为模块.类）")),
    };
    Python::attach(|py| {
        let m: Bound<PyModule> = py.import(module).map_err(|e| {
            let pv = py_err_to_value(e, py);
            format!(
                "as[{class_full}]() 无法导入模块 {module}：{}",
                crate::value::display(&pv)
            )
        })?;
        let mut cls: Bound<PyAny> = m.into_any();
        for a in attrs.split('.') {
            cls = cls
                .getattr(a)
                .map_err(|_| format!("as[{class_full}]() 解析类失败：{module} 无属性 {a}"))?;
        }
        let ok = obj.bind(py).is_instance(&cls).map_err(|e| {
            let pv = py_err_to_value(e, py);
            format!(
                "as[{class_full}]() 判定失败：{}",
                crate::value::display(&pv)
            )
        })?;
        Ok(if ok {
            Value::option_some(v.clone())
        } else {
            Value::option_none()
        })
    })
}

// ── 双向转换 ────────────────────────────────────────────────

/// Dyad 值 → Python 对象
pub fn to_python(py: Python<'_>, v: &Value) -> Result<Py<PyAny>, String> {
    match v {
        Value::Unit => Ok(py.None()),
        Value::Int(n) => Ok(PyInt::new(py, *n).unbind().into_any()),
        Value::Float(f) => Ok(PyFloat::new(py, *f).unbind().into_any()),
        Value::Bool(b) => Ok(PyBool::new(py, *b).to_owned().unbind().into_any()),
        Value::Str(s) => Ok(PyString::new(py, s).unbind().into_any()),
        Value::List(items) => {
            let l = PyList::empty(py);
            for i in items.borrow().iter() {
                let pv = to_python(py, i)?;
                l.append(pv).map_err(|e| format!("{e}"))?;
            }
            Ok(l.unbind().into_any())
        }
        Value::Map(m) => {
            let d = PyDict::new(py);
            for (k, val) in m.borrow().iter() {
                let pv = to_python(py, val)?;
                let pk = to_python(py, &k.to_value())?;
                d.set_item(pk, pv).map_err(|e| format!("{e}"))?;
            }
            Ok(d.unbind().into_any())
        }
        Value::Tuple(items) => {
            let elems: Vec<Py<PyAny>> = items
                .iter()
                .map(|i| to_python(py, i))
                .collect::<Result<_, String>>()?;
            PyTuple::new(py, &elems)
                .map_err(|e| format!("{e}"))
                .map(|t| t.unbind().into_any())
        }
        Value::PyHandle(p) => Ok((**p).clone_ref(py)),
        other => Err(format!(
            "不支持跨界的 Dyad 值：{}",
            crate::value::display(other)
        )),
    }
}

/// Python 对象 → Dyad 值（基本类型按值转，其余不透明句柄）
pub fn from_value(obj: &Bound<'_, PyAny>) -> Value {
    if obj.is_none() {
        return Value::Unit;
    }
    if obj.cast::<PyBool>().is_ok() {
        return Value::Bool(obj.extract::<bool>().unwrap_or(false));
    }
    if obj.cast::<PyInt>().is_ok() {
        return obj.extract::<i64>().map(Value::Int).unwrap_or(Value::Unit);
    }
    if obj.cast::<PyFloat>().is_ok() {
        return obj
            .extract::<f64>()
            .map(Value::Float)
            .unwrap_or(Value::Unit);
    }
    if obj.cast::<PyString>().is_ok() {
        return Value::Str(obj.extract::<String>().unwrap_or_default());
    }
    if let Ok(l) = obj.cast::<PyList>() {
        let items: Vec<Value> = l.iter().map(|i| from_value(&i)).collect();
        return Value::List(std::rc::Rc::new(std::cell::RefCell::new(items)));
    }
    if let Ok(t) = obj.cast::<PyTuple>() {
        let items: Vec<Value> = t.iter().map(|i| from_value(&i)).collect();
        return Value::Tuple(items);
    }
    if let Ok(d) = obj.cast::<PyDict>() {
        let mut m = std::collections::BTreeMap::new();
        for (k, val) in d.iter() {
            let key = if k.cast::<PyBool>().is_ok() {
                Some(crate::value::MapKey::Bool(
                    k.extract::<bool>().unwrap_or(false),
                ))
            } else if k.cast::<PyInt>().is_ok() {
                k.extract::<i64>().ok().map(crate::value::MapKey::Int)
            } else if k.cast::<PyFloat>().is_ok() {
                k.extract::<f64>().ok().map(crate::value::MapKey::Float)
            } else if k.cast::<PyString>().is_ok() {
                k.extract::<String>().ok().map(crate::value::MapKey::Str)
            } else {
                None
            };
            if let Some(key) = key {
                m.insert(key, from_value(&val));
            }
        }
        return Value::Map(std::rc::Rc::new(std::cell::RefCell::new(m)));
    }
    Value::PyHandle(std::rc::Rc::new(obj.clone().unbind()))
}

/// Py 句柄的人读显示：repr（Python 侧字符串化）
pub fn repr_display(v: &Value) -> String {
    if let Value::PyHandle(obj) = v {
        Python::attach(|py| match obj.bind(py).repr() {
            Ok(r) => r.extract::<String>().unwrap_or_else(|_| "<py>".into()),
            Err(_) => "<py>".into(),
        })
    } else {
        crate::value::display(v)
    }
}

/// PyError 结构体的插值显示：`{type}: {message}`
pub fn py_error_display(v: &Value) -> Option<String> {
    if let Value::Struct(inst) = v {
        let s = inst.borrow();
        if s.name() == "PyError" {
            let t = s.get("type").map(crate::value::display).unwrap_or_default();
            let m = s
                .get("message")
                .map(crate::value::display)
                .unwrap_or_default();
            return Some(format!("{t}: {m}"));
        }
    }
    None
}
