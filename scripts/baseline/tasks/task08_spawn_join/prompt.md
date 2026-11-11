# 任务 8：并发任务

写函数 fetch(n: Int) -> Int 返回 n * 2；main 里 spawn 一个任务执行 fetch(1)，join 取结果并用 match 处理 Ok / JoinError 三种失败分支后输出。AI 首轮生成把该 match 写全（合法用法）。
