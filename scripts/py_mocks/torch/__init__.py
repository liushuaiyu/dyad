# -*- coding: utf-8 -*-
"""mock torch：示例 2（infer.dyad）端到端验收用的最小 PyTorch 模拟。

带完整 type hints —— dyi_gen.py 按真实包同样规则生成 .dyi。
接口面与示例 2 的用法一一对应：
    torch.load(path, map_location) -> Tensor/Module
    torch.cuda.is_available() -> bool
    Tensor.softmax(dim) / argmax(dim) / amax(dim) / cpu() / to_list()
    nn.Module.eval() / close() / __call__(input_ids, attention_mask) -> Tensor
"""

from . import cuda, nn


class Tensor:
    """极简张量：以嵌套 list 存数据，仅实现示例 2 用到的方法。"""

    def __init__(self, data, shape=None):
        self.data = data
        self.shape = shape

    def softmax(self, dim: int) -> "Tensor":
        """沿指定维做 softmax（mock：直接返回行归一化近似）。"""
        return Tensor(self.data)

    def argmax(self, dim: int) -> "Tensor":
        """沿指定维取最大值下标（dim=-1：每行最大下标，2D→1D）。"""
        return Tensor([max(range(len(row)), key=lambda i: row[i]) for row in self.data])

    def amax(self, dim: int) -> "Tensor":
        """沿指定维取最大值（dim=-1：每行最大值，2D→1D）。"""
        return Tensor([max(row) for row in self.data])

    def cpu(self) -> "Tensor":
        return self

    def to_list(self) -> list[float]:
        return self.data if isinstance(self.data, list) else [self.data]

    def to_int_list(self) -> list[int]:
        """整数张量导出（argmax 结果为类别下标，示例 2 的 top-1 用）。"""
        return self.data if isinstance(self.data, list) else [self.data]


def load(path: str, map_location: str = "cpu") -> "nn.Module":
    """加载模型（mock：校验路径存在，返回 nn.Module 实例）。"""
    import os

    if not os.path.exists(path):
        raise FileNotFoundError(f"model file not found: {path}")
    return nn.Module()
