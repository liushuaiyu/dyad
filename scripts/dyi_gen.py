# -*- coding: utf-8 -*-
"""dyi 生成器：Python type hints → Dyad .dyi 接口文件（决策 #17）

用法：
    python scripts/dyi_gen.py <module> -o <out.dyi> [选项]

    <module>        按 PYTHONPATH 可导入的模块名（真实包或 mock 包均可）
    -o <out.dyi>    输出文件路径
    --include pat   只生成匹配的接口（点分模式，支持通配 `*`）：
                      torch.load / torch.Tensor.softmax / torch.Tensor.* / torch.cuda.*
                    默认：顶层函数 + 顶层类的公开方法
    --no-throws p   标记为不抛异常的接口（.dyi 中省略 throws，调用无需 `?`）
    --source s      头注释里的来源版本串（如 torch==2.6.0），默认自动探测 importlib.metadata

生成规则（接口文件语法见 docs/接口文件_dyi_v0.md）：
    - 模块级函数（含子模块函数，如 cuda.is_available）→ `py module <m>:` 块
    - 类实例方法（带 self）→ `py class <m.Class>:` 块；无 self 的为类级接口
      （classmethod / staticmethod，如 AutoTokenizer.from_pretrained）
    - 类型映射：int/float/bool/str → Int/Float/Bool/String；list[T] → List[T]；
      dict[K,V] → Map[K,V]；Optional[T]/T|None → T?；Any/未标注/外部类 → 不透明 Py；
      本模块定义的类 → 类短名（如 Tensor）
    - 默认全部标注 throws（Python 任何调用都可能抛异常，绝不静默——决策 #19）；
      仅 --no-throws 点名的接口省略 throws
    - 头注释锁定来源版本（待定项 #2 的 v0 方案：随包版本锁定，靠头注释记录）
"""

import argparse
import importlib
import inspect
import re
import sys
import types
import typing
from pathlib import Path

# ── 类型映射 ────────────────────────────────────────────────

BASIC = {int: "Int", float: "Float", bool: "Bool", str: "String"}


def ann_to_dyi(ann, module_root: str, local_classes: dict) -> str:
    """Python 类型注解 → .dyi 类型串。无法识别一律退化为 Py（决策 #17）。"""
    if ann is None or ann is inspect.Parameter.empty or ann is typing.Any:
        return "Py"
    # 真实类型对象：Union / 泛型 / 基本类型 / 类
    origin = typing.get_origin(ann)
    if origin is not None:
        args = typing.get_args(ann)
        if origin is typing.Union:
            non_none = [a for a in args if a is not type(None)]
            if len(non_none) == 1 and len(args) == 2:
                return ann_to_dyi(non_none[0], module_root, local_classes) + "?"
            return "Py"
        if origin in (list, typing.List):
            inner = ann_to_dyi(args[0], module_root, local_classes) if args else "Py"
            return f"List[{inner}]"
        if origin in (dict, typing.Dict):
            if len(args) == 2:
                k = ann_to_dyi(args[0], module_root, local_classes)
                v = ann_to_dyi(args[1], module_root, local_classes)
                if k == "String":
                    return f"Map[{k}, {v}]"
            return "Py"
        return "Py"
    if ann in BASIC:
        return BASIC[ann]
    if inspect.isclass(ann):
        # 本模块（或其子模块）定义的类 → 类短名；外部类 → 不透明 Py
        short = ann.__name__
        if short in local_classes:
            return short
        return "Py"
    # 字符串注解（前向引用）：字符串规则解析
    if isinstance(ann, str):
        return str_ann_to_dyi(ann, local_classes)
    return "Py"


def str_ann_to_dyi(s: str, local_classes: dict) -> str:
    s = s.strip()
    # X | None / Optional[X] → X?
    m = re.fullmatch(r"(.+)\s*\|\s*None", s)
    if m:
        return str_ann_to_dyi(m.group(1), local_classes) + "?"
    m = re.fullmatch(r"Optional\[(.+)\]", s)
    if m:
        return str_ann_to_dyi(m.group(1), local_classes) + "?"
    m = re.fullmatch(r"list\[(.+)\]", s)
    if m:
        return f"List[{str_ann_to_dyi(m.group(1), local_classes)}]"
    m = re.fullmatch(r"dict\[(.+),\s*(.+)\]", s)
    if m:
        k = str_ann_to_dyi(m.group(1), local_classes)
        if k == "String":
            return f"Map[{k}, {str_ann_to_dyi(m.group(2), local_classes)}]"
        return "Py"
    s = s.split(".")[-1]  # torch.Tensor → Tensor
    if s in ("int", "float", "bool", "str"):
        return {"int": "Int", "float": "Float", "bool": "Bool", "str": "String"}[s]
    if s in ("Any",):
        return "Py"
    if s in local_classes:
        return s
    return "Py"


# ── 接口提取 ────────────────────────────────────────────────

def ensure_submodule(root, dotted: str):
    """确保点分路径上的子模块都被 import（避免 lazy 模块取不到属性）。"""
    parts = dotted.split(".")
    for i in range(1, len(parts) + 1):
        name = ".".join([root.__name__] + parts[:i])
        try:
            importlib.import_module(name)
        except ImportError:
            pass


def fn_sig(fn, module_root: str, local_classes: dict, skip_self: bool):
    """提取 fn 的 (参数列表, 返回类型)。参数 = (名, dyi 类型, 默认值串 | None)。"""
    try:
        sig = inspect.signature(fn)
    except (ValueError, TypeError):
        return None
    params = []
    for i, (pname, p) in enumerate(sig.parameters.items()):
        if skip_self and i == 0 and p.name == "self":
            continue
        if p.kind in (p.VAR_POSITIONAL, p.VAR_KEYWORD):
            continue  # *args/**kwargs 不进接口（决策：接口显式可数）
        ty = ann_to_dyi(p.annotation, module_root, local_classes)
        default = None
        if p.default is not inspect.Parameter.empty:
            if isinstance(p.default, bool):
                default = "true" if p.default else "false"
            elif isinstance(p.default, (int, float)):
                default = repr(p.default)
            elif isinstance(p.default, str):
                default = '"' + p.default.replace('"', '\\"') + '"'
            else:
                default = None  # 复杂默认值不进接口 → 调用必须传参
        params.append((pname, ty, default))
    ra = sig.return_annotation
    if ra is inspect.Parameter.empty:
        ret = "Py"          # 未标注 → 不透明（决策 #17）
    elif ra is None or ra is type(None):
        ret = "Unit"        # -> None
    else:
        ret = ann_to_dyi(ra, module_root, local_classes)
    return params, ret


def docstring_lines(obj) -> list:
    doc = inspect.getdoc(obj)
    if not doc:
        return []
    return ["## " + line for line in doc.strip().splitlines()[:3]]


def collect(root, includes, excludes) -> dict:
    """返回 {块名: [fn 记录]}。块名：'module' 或 'class torch.Tensor'。"""
    module_root = root.__name__.split(".")[0]
    # 先收集本包内定义的类短名（供类型映射用）
    local_classes = {}
    stack = [root]
    seen = set()
    while stack:
        m = stack.pop()
        if id(m) in seen or not inspect.ismodule(m):
            continue
        seen.add(id(m))
        for _, v in vars(m).items():
            if inspect.isclass(v) and (v.__module__ or "").startswith(module_root):
                local_classes[v.__name__] = v
            elif inspect.ismodule(v) and (v.__name__ or "").startswith(module_root):
                stack.append(v)

    blocks = {"module": []}
    wanted = {}

    def wanted_fn(dotted):
        for pat in includes:
            if _pat_match(dotted, pat):
                return True
        return False

    # 模块级函数（含子模块函数）：遍历 include 中指向函数/模块的模式
    for pat in includes:
        base = pat.rstrip("*").rstrip(".")
        ensure_submodule(root, base)
        # 模式带模块名前缀（torch.load）→ 去掉首段再从 root 向下走
        parts = base.split(".")
        if parts and parts[0] == module_root:
            parts = parts[1:]
        obj = root
        ok = True
        for part in parts:
            if not hasattr(obj, part):
                ok = False
                break
            obj = getattr(obj, part)
        if not ok:
            continue
        if inspect.ismodule(obj):
            for name, v in vars(obj).items():
                if name.startswith("_"):
                    continue
                if callable(v) and not inspect.isclass(v) and not inspect.ismodule(v):
                    dotted = f"{obj.__name__}.{name}"
                    _try_add(blocks, "module", dotted, v, False, wanted, wanted_fn,
                             excludes, module_root, local_classes)
        elif callable(obj) and not inspect.isclass(obj):
            dotted = ".".join([module_root] + parts)
            _try_add(blocks, "module", dotted, obj, False, wanted, wanted_fn,
                     excludes, module_root, local_classes)

    # 类方法：include 指向类的模式（torch.Tensor / torch.Tensor.*）
    for pat in includes:
        pat2 = pat.rstrip("*").rstrip(".")
        parts = pat2.split(".")
        if parts and parts[0] == module_root:
            parts = parts[1:]
        obj = root
        ok = True
        for part in parts:
            if not hasattr(obj, part):
                ok = False
                break
            obj = getattr(obj, part)
        if not ok or not inspect.isclass(obj):
            continue
        # 类全名以显式写出的模式路径为准（支持子模块类 torch.nn.Module）
        cls_dotted = f"{module_root}.{'.'.join(parts)}" if parts else module_root
        block = f"class {cls_dotted}"
        blocks.setdefault(block, [])
        for name, v in vars(obj).items():
            if name.startswith("_"):
                continue
            # classmethod/staticmethod → 无 self 的类级接口
            if isinstance(v, (classmethod, staticmethod)):
                fn, skip_self = v.__func__, False
            elif callable(v):
                fn, skip_self = v, True
            else:
                continue
            dotted = f"{cls_dotted}.{name}"
            _try_add(blocks, block, dotted, fn, skip_self, wanted, wanted_fn,
                     excludes, module_root, local_classes)
    return {k: v for k, v in blocks.items() if v}


def _try_add(blocks, block, dotted, fn, is_method, wanted, wanted_fn, excludes,
             module_root, local_classes):
    if dotted in wanted or not wanted_fn(dotted):
        return
    if any(_pat_match(dotted, e) for e in excludes):
        return
    sig = fn_sig(fn, module_root, local_classes, False)
    if sig is None:
        return
    params, ret = sig
    if block != "module":
        if is_method:
            # 实例方法：显式 self（.dyi 规格，示例 2 草图形态）；原签名里的 self 参数剔除
            params = [("self", None, None)] + [p for p in params if p[0] != "self"]
        elif params and params[0][0] in ("cls", "self"):
            # classmethod/staticmethod：隐去 cls 绑定参数
            params = params[1:]
    if dotted in wanted:
        return
    wanted[dotted] = True
    # 渲染名：module 块去掉模块前缀（load / cuda.is_available），class 块取末段
    if block == "module":
        prefix = module_root + "."
        emit = dotted[len(prefix):] if dotted.startswith(prefix) else dotted
    else:
        emit = dotted.split(".")[-1]
    blocks[block].append({
        "name": dotted,
        "emit": emit,
        "doc": docstring_lines(fn),
        "params": params,
        "ret": ret,
    })


def _pat_match(dotted: str, pat: str) -> bool:
    """点分通配：`*` 匹配单段，段数须相等（torch.Tensor.* 匹配类的三段名）。"""
    d, p = dotted.split("."), pat.split(".")
    if len(d) != len(p):
        return False
    return all(pp == "*" or pp == dd for dd, pp in zip(d, p))


# ── 渲染 ────────────────────────────────────────────────────

def render(blocks: dict, source: str, no_throws: list, module: str) -> str:
    def is_no_throws(dotted):
        return any(_pat_match(dotted, p) for p in no_throws)

    def fmt_params(params):
        out = []
        for name, ty, default in params:
            if ty is None:      # self（无类型标注）
                out.append(name)
                continue
            s = f"{name}: {ty}"
            if default is not None:
                s += f" = {default}"
            out.append(s)
        return ", ".join(out)

    lines = [
        f"# dyi v0 ─ 由 scripts/dyi_gen.py 生成（来源：{source}）",
        f"# 语法规格：docs/接口文件_dyi_v0.md；throws 标注遵循决策 #19（异常绝不静默）",
        "",
    ]
    for block, fns in blocks.items():
        if block == "module":
            lines.append(f"py module {module}:")
        else:
            lines.append(f"py {block}:")
        for f in fns:
            for d in f["doc"]:
                lines.append(f"    {d}")
            throws = "" if is_no_throws(f["name"]) else "    throws"
            lines.append(f"    fn {f['emit']}({fmt_params(f['params'])}) -> {f['ret']}{throws}")
        lines.append("")
    return "\n".join(lines).rstrip() + "\n"


def detect_source(module: str) -> str:
    try:
        import importlib.metadata as md
        mod = importlib.import_module(module)
        dist = md.distribution(getattr(mod, "__name__", module).split(".")[0])
        return f"{dist.metadata['Name']}=={dist.version}"
    except Exception:
        return f"{module}==unknown"


def main(argv=None):
    ap = argparse.ArgumentParser(description="Python type hints → .dyi 接口文件")
    ap.add_argument("module")
    ap.add_argument("-o", "--out", required=True)
    ap.add_argument("--include", action="append", default=[],
                    help="点分模式，可多次；默认顶层函数+顶层类公开方法")
    ap.add_argument("--no-throws", action="append", default=[])
    ap.add_argument("--source", default=None)
    args = ap.parse_args(argv)

    root = importlib.import_module(args.module)
    includes = args.include or [f"{args.module}.*"]
    blocks = collect(root, includes, [])
    source = args.source or detect_source(args.module)
    text = render(blocks, source, args.no_throws, args.module)
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(text, encoding="utf-8")
    n = sum(len(v) for v in blocks.values())
    print(f"已生成 {out}（{n} 个接口，来源 {source}）")


if __name__ == "__main__":
    main()
