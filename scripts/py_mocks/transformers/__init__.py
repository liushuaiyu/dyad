# -*- coding: utf-8 -*-
"""mock transformers：AutoTokenizer.from_pretrained → tokenizer 实例。

tokenizer 为可调用对象（__call__），返回 {"input_ids": Tensor, "attention_mask": Tensor}；
close() 供 defer 释放。
"""


class PreTrainedTokenizer:
    def __call__(
        self,
        texts: list[str],
        padding: bool = False,
        truncation: bool = False,
        return_tensors: str = "pt",
    ) -> dict[str, "object"]:
        """编码文本（mock：返回 input_ids / attention_mask 两个张量）。"""
        from torch import Tensor

        n = len(texts)
        return {
            "input_ids": Tensor([[i % 99 + 1 for i in range(len(t.split()))] for t in texts]),
            "attention_mask": Tensor([[1] * len(t.split()) for t in texts]),
        }

    def close(self) -> None:
        return None


class AutoTokenizer:
    @classmethod
    def from_pretrained(cls, name: str) -> PreTrainedTokenizer:
        """加载分词器（mock：忽略模型名）。"""
        return PreTrainedTokenizer()
