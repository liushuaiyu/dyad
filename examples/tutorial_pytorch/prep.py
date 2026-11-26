# prep.py ─ 教程前置：本地构建极小 BERT + 分词器 + 示例输入（全程离线）
# 产物：tiny_bert.pt（随机初始化的极小模型）/ tiny_tok/（本地分词器）/ input.csv
# 说明：随机权重只验证「管线连通」，不验证语义正确性——这是手把手教程的诚实边界。

import csv
import os

import torch
from transformers import BertConfig, BertForSequenceClassification, BertTokenizer

os.chdir(os.path.dirname(os.path.abspath(__file__)))

# ── 1. 本地词表 → 分词器（不下载任何预训练资源） ──────────────────
vocab = [
    "[PAD]", "[UNK]", "[CLS]", "[SEP]", "[MASK]",
    "this", "movie", "film", "is", "was", "very",
    "good", "bad", "great", "terrible", "i", "liked", "hated", "it",
]
with open("vocab.txt", "w", encoding="utf-8") as f:
    f.write("\n".join(vocab) + "\n")

tok = BertTokenizer(vocab_file="vocab.txt", do_lower_case=True)
tok.save_pretrained("tiny_tok")

# ── 2. 极小 BERT：2 层 / 隐藏 32 / 4 头 / 二分类，随机初始化 ────────
cfg = BertConfig(
    vocab_size=len(vocab),
    hidden_size=32,
    num_hidden_layers=2,
    num_attention_heads=4,
    intermediate_size=64,
    num_labels=2,
    max_position_embeddings=64,
)
model = BertForSequenceClassification(cfg)
torch.save(model, "tiny_bert.pt")  # 完整序列化：Dyad 侧 torch.load 直接得到 nn.Module

# ── 3. 示例输入（首行表头 text，csv.read 的约定） ─────────────────
rows = [
    ("this movie is very good",),
    ("this film was terrible",),
    ("i liked it",),
    ("the movie was bad",),
]
with open("input.csv", "w", newline="", encoding="utf-8") as f:
    w = csv.writer(f)
    w.writerow(["text"])
    w.writerows(rows)

print("模型参数量:", sum(p.numel() for p in model.parameters()))
print("产物: tiny_bert.pt / tiny_tok/ / input.csv")
