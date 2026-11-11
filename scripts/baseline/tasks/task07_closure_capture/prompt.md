# 任务 7：闭包映射

写函数 `double_all(xs: List[Int]) -> List[Int]`，用 `xs.map(闭包)` 把每个元素乘以系数 k（k 为函数内定义的变量）；main 里对 [1, 2, 3] 调用并输出。AI 首轮生成把 k 声明为 mut 并在闭包里引用。
