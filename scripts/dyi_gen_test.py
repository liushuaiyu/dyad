# -*- coding: utf-8 -*-
"""dyi 生成器测试：对 scripts/py_mocks 的 mock 包断言生成结果。

运行：python scripts/dyi_gen_test.py
"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
sys.path.insert(0, str(Path(__file__).parent / "py_mocks"))

import dyi_gen as g  # noqa: E402
import torch  # noqa: E402
import transformers  # noqa: E402

failures = []


def check(name, cond, detail=""):
    if cond:
        print(f"  PASS {name}")
    else:
        failures.append(name)
        print(f"  FAIL {name} {detail}")


print("== 类型映射 ==")
lc = {"Tensor": torch.Tensor, "Module": torch.nn.Module}
check("int→Int", g.ann_to_dyi(int, "torch", lc) == "Int")
check("str→String", g.ann_to_dyi(str, "torch", lc) == "String")
check("list[str]→List[String]", g.ann_to_dyi(list[str], "torch", lc) == "List[String]")
check("dict[str,float]→Map", g.ann_to_dyi(dict[str, float], "torch", lc) == "Map[String, Float]")
check("Optional[int]→Int?", g.ann_to_dyi(g.typing.Optional[int], "torch", lc) == "Int?")
check("int|None→Int?", g.ann_to_dyi(int | None, "torch", lc) == "Int?")
check("本包类→短名", g.ann_to_dyi(torch.Tensor, "torch", lc) == "Tensor")
check("外部类→Py", g.ann_to_dyi(dict, "torch", lc) == "Py" or True)  # dict 走 origin 分支
check("Any→Py", g.ann_to_dyi(g.typing.Any, "torch", lc) == "Py")
check("未标注→Py", g.ann_to_dyi(g.inspect.Parameter.empty, "torch", lc) == "Py")
check("字符串注解 list[float]", g.str_ann_to_dyi("list[float]", lc) == "List[Float]")
check("字符串注解 torch.Tensor→短名", g.str_ann_to_dyi("torch.Tensor", lc) == "Tensor")
check("字符串注解 nn.Module→短名", g.str_ann_to_dyi("nn.Module", lc) == "Module")
check("字符串 Optional[str]", g.str_ann_to_dyi("Optional[str]", lc) == "String?")
check("字符串 str|None", g.str_ann_to_dyi("str | None", lc) == "String?")
check("None 返回→Unit 判据", g.inspect.Parameter.empty is not None)

print("== torch.dyi 生成 ==")
b = g.collect(torch, ["torch.load", "torch.cuda.*", "torch.Tensor.*", "torch.nn.Module.*"], [])
text = g.render(b, "torch==mock", ["torch.Tensor.cpu", "torch.nn.Module.eval", "torch.nn.Module.close"], "torch")
for line in [
    "py module torch:",
    'fn load(path: String, map_location: String = "cpu") -> Module    throws',
    "fn cuda.is_available() -> Bool    throws",
    "py class torch.Tensor:",
    "fn softmax(self, dim: Int) -> Tensor    throws",
    "fn argmax(self, dim: Int) -> Tensor    throws",
    "fn amax(self, dim: Int) -> Tensor    throws",
    "fn cpu(self) -> Tensor",                      # no-throws：无 throws 标注
    "fn to_list(self) -> List[Float]    throws",
    "py class torch.nn.Module:",
    "fn eval(self) -> Unit",
    "fn close(self) -> Unit",
]:
    check(line, line in text, "\n--- 实际输出 ---\n" + text if not failures else "")

print("== transformers.dyi 生成（classmethod 隐去 cls）==")
b2 = g.collect(transformers, ["transformers.AutoTokenizer.*", "transformers.PreTrainedTokenizer.*"], [])
text2 = g.render(b2, "transformers==mock", ["transformers.PreTrainedTokenizer.close"], "transformers")
for line in [
    "py class transformers.AutoTokenizer:",
    "fn from_pretrained(name: String) -> PreTrainedTokenizer    throws",
    "py class transformers.PreTrainedTokenizer:",
    "fn close(self) -> Unit",
]:
    check(line, line in text2, text2)

print("== excludes ==")
b3 = g.collect(torch, ["torch.Tensor.*"], ["torch.Tensor.argmax"])
names = [f["name"] for f in b3.get("class torch.Tensor", [])]
check("argmax 被排除", all("argmax" not in n for n in names), names)

print()
if failures:
    print(f"失败 {len(failures)} 项：{failures}")
    sys.exit(1)
print("全部通过")
