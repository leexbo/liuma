"""rustmod:Rust 模块树约定——哪些源文件整份都是测试代码。

测试代码可以不写在 `#[cfg(test)]` 区段里,而是放在独立的文件中:

- `<模块目录>/tests.rs`,由 `<模块>.rs` / `<模块>/mod.rs` 里的
  `#[cfg(test)] mod tests;` 引入;
- 被 `#[cfg(test)] mod x;` 引入的模块目录 `x/` 下的任意文件(把一个大
  测试模块按主题拆成多个同级文件时的形态)。

行内 `#[cfg(test)]` 的识别是各门禁自己的事(词法切分见同目录的
`rustlex`);本模块只回答路径层面的问题。多个门禁(锁恢复、SAFETY、
桌面文案……)都需要「这份文件是不是测试」的同一个答案,答案只写在这里。
"""
import re
from pathlib import Path

# 带 #[cfg(test)] 的 out-of-line 模块声明:`#[cfg(test)] mod x;`
# (两者之间可叠其它属性)
TEST_MOD_DECL = re.compile(
    r"#\[cfg\(\s*(?:all\(\s*)?test\b[^\]]*\]\s*(?:#\[[^\]]*\]\s*)*"
    r"(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;"
)


def owner_module_file(directory: Path):
    """directory 作为 out-of-line 模块时,声明它的那个文件。

    `P/x.rs` 与 `P/x/mod.rs` 都表示模块 `P::x`,声明写在 `P` 的文件里;
    crate 根(`src`)的子模块声明在 `src/lib.rs` 或 `src/main.rs`。
    """
    if directory.name == "src":
        for name in ("lib.rs", "main.rs"):
            if (directory / name).is_file():
                return directory / name
        return None
    beside = directory.parent / f"{directory.name}.rs"
    inside = directory / "mod.rs"
    if beside.is_file():
        return beside
    if inside.is_file():
        return inside
    return None


def declares_test_module(owner: Path, name: str) -> bool:
    """owner 是否以 `#[cfg(test)] mod <name>;` 引入子模块。"""
    try:
        text = owner.read_text(encoding="utf-8")
    except OSError:
        return False
    return any(m.group(1) == name for m in TEST_MOD_DECL.finditer(text))


def is_test_only_path(rel: Path, repo: Path) -> bool:
    """路径上的文件是否整份都是测试代码。

    按名字判断的:`tests/` 目录、`*_tests.rs`、`build.rs`、`examples/`、
    `benches/`。此外认两种 out-of-line 形式:`<模块目录>/tests.rs`,以及
    被 `#[cfg(test)] mod x;` 引入的模块目录下的任意文件。
    """
    parts = rel.parts
    name = rel.name
    if (
        name.endswith("_tests.rs")
        or name == "build.rs"
        or any(p in ("tests", "examples", "benches") for p in parts[:-1])
    ):
        return True
    directory = rel.parent
    if name == "tests.rs":
        owner = owner_module_file(repo / directory)
        if owner is not None and declares_test_module(owner, "tests"):
            return True
    for ancestor in [directory, *directory.parents]:
        if ancestor == Path("."):
            break
        # 模块目录的声明写在「父模块的文件」里(P/mod.rs 或 P.rs;crate 根
        # 是 src/lib.rs 或 src/main.rs)
        owner = owner_module_file(repo / ancestor.parent)
        if owner is not None and declares_test_module(owner, ancestor.name):
            return True
    return False
