# 任务 6：状态机 match

定义 enum Status { Idle, Running, Done }；写函数 label(s: Status) -> Str 用 match 把每个状态映射为中文标签。AI 首轮生成漏掉 Done 分支。
