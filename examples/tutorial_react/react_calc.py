def calc(expr: str):
    # eval 是帧依赖内建：不带 globals 时从调用者帧继承；跨 FFI 直调无 Python 帧
    # （SystemError: frame does not exist），故必须在 Python 函数体内 eval
    # （checker 对此类 .dyi 声明发 D0114 提示级警告）
    return eval(expr)
