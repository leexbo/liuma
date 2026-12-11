"""Rust 源码的轻量词法切分(门禁共用;不是语法分析)。

把一段源码切成按出现顺序排列的 item:

- `code`:两个 trivia 之间、含非空白字符的连续代码字符(含其中的空白
  与换行);纯空白的段不产出
- `comment`:行注释或块注释
- `attr`:外属性 `#[…]` 与内属性 `#![…]`(整条,括号配对)

字符串、字节串、原始字符串、字符字面量不产出 item——越过后即丢弃。
生命周期标注(如 `'a`)同样不产出,但它会把代码段一切为二。

只保证「注释、字符串、属性里的东西不会被当成代码」;宏、cfg 等语义
一概不解释。
"""
from typing import Iterator, NamedTuple


class Item(NamedTuple):
    kind: str  # "code" | "comment" | "attr"
    start: int  # 起始下标
    end: int  # 终点后下标
    line: int  # 起始行号(1 起)


def _is_raw_string_start(text: str, i: int) -> bool:
    """i 处是否 `r"…"`、`r#"…"#` 一类原始字符串的起点。"""
    j = i + 1
    while j < len(text) and text[j] == "#":
        j += 1
    return j < len(text) and text[j] == '"'


def _string_end(text: str, i: int) -> int:
    """越过 i 处的字符串字面量(普通或原始),返回终点后下标。"""
    hashes = 0
    if text[i] == "r":
        j = i + 1
        while j < len(text) and text[j] == "#":
            hashes += 1
            j += 1
        i = j
    i += 1
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == '"':
            if hashes == 0:
                return i + 1
            if text.startswith('"' + "#" * hashes, i):
                return i + 1 + hashes
        if hashes == 0 and ch == "\\":
            i += 2
            continue
        i += 1
    return i


def _char_or_lifetime_end(text: str, i: int) -> int:
    """越过 i 处的字符字面量(含转义)或生命周期标注,返回终点后下标。"""
    j = i + 1
    n = len(text)
    if j < n and (text[j].isalpha() or text[j] == "_"):
        k = j
        while k < n and (text[k].isalnum() or text[k] == "_"):
            k += 1
        if k >= n or text[k] != "'":
            return k  # 生命周期标注:止于标识符之后
    while j < n:
        ch = text[j]
        if ch == "'":
            return j + 1
        if ch == "\\":
            j += 2
            continue
        if ch == "\n":
            return j  # 未闭合:按行尾截断,交还扫描
        j += 1
    return j


def _is_attr_start(text: str, i: int) -> bool:
    return text.startswith("#[", i) or text.startswith("#![", i)


def _attr_end(text: str, i: int) -> int:
    """越过 i 处的 `#[…]` / `#![…]`,返回终点后下标。

    属性体是 token 树:内部可能夹注释与字符串,按括号配对找到终点。
    """
    brackets = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == "[":
            brackets += 1
        elif ch == "]":
            brackets -= 1
            i += 1
            if brackets == 0:
                break
            continue
        elif text.startswith("//", i):
            while i < n and text[i] != "\n":
                i += 1
            continue
        elif text.startswith("/*", i):
            i += 2
            while i < n and not text.startswith("*/", i):
                i += 1
            i = min(i + 2, n)
            continue
        elif ch == '"' or (ch == "r" and _is_raw_string_start(text, i)):
            i = _string_end(text, i)
            continue
        elif ch == "'":
            i = _char_or_lifetime_end(text, i)
            continue
        i += 1
    return i


def _is_trivia_at(text: str, i: int) -> bool:
    """i 处是否某个不产出 item 的东西(字符串、字符字面量)的起点。"""
    ch = text[i]
    if ch in "\"'":
        return True
    if ch == "r":
        return _is_raw_string_start(text, i)
    if ch == "#":
        return _is_attr_start(text, i)
    return False


def lex(text: str) -> Iterator[Item]:
    """按出现顺序产出源码里的 code / comment / attr item。"""
    i, n, line = 0, len(text), 1
    while i < n:
        start, start_line = i, line
        ch = text[i]
        if ch == "/" and text.startswith("//", i):
            while i < n and text[i] != "\n":
                i += 1
            yield Item("comment", start, i, start_line)
            continue
        if ch == "/" and text.startswith("/*", i):
            i += 2
            while i < n and not text.startswith("*/", i):
                if text[i] == "\n":
                    line += 1
                i += 1
            i = min(i + 2, n)
            yield Item("comment", start, i, start_line)
            continue
        if ch == '"' or (ch == "r" and _is_raw_string_start(text, i)):
            i = _string_end(text, i)
            line += text.count("\n", start, i)
            continue
        if ch == "'":
            i = _char_or_lifetime_end(text, i)
            line += text.count("\n", start, i)
            continue
        if ch == "#" and _is_attr_start(text, i):
            i = _attr_end(text, i)
            line += text.count("\n", start, i)
            yield Item("attr", start, i, start_line)
            continue
        # 代码段:吃到下一个 trivia 的起点
        while i < n:
            ch = text[i]
            if ch == "\n":
                line += 1
            elif ch == "/" and text[i + 1 : i + 2] in ("/", "*"):
                break
            elif ch in "\"'r#" and _is_trivia_at(text, i):
                break
            i += 1
        if text[start:i].strip():  # 纯空白的段不产出(两条 trivia 之间的换行)
            yield Item("code", start, i, start_line)
