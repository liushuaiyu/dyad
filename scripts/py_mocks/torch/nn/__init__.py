# -*- coding: utf-8 -*-
"""mock torch.nn"""


class Module:
    """极简模块：可调用（forward）、eval、close。"""

    def __call__(self, input_ids: "Tensor", attention_mask: "Tensor") -> "Tensor":
        """forward（mock：按输入 batch 行数生成固定 logits，3 分类）。"""
        from .. import Tensor

        rows_data = getattr(input_ids, "data", input_ids)
        rows = len(rows_data) if isinstance(rows_data, list) else 1
        return Tensor([[0.1, 0.8, 0.1] for _ in range(rows)])

    def eval(self) -> None:
        return None

    def close(self) -> None:
        """释放资源（示例 2 用 defer 确定性释放）。"""
        return None
