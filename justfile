# liuma verify 全集
# 用法:just verify
#
# Windows 前置:真 Python 3(Store 的 python3 只是应用执行别名,运行时
# 退出 49)、just、wasm32-wasip2 目标、bash(Git for Windows 自带)。
# 用 `just preflight` 自检。

# Windows 上解释器名是 `python`(Python 官方安装器不产 `python3.exe`,
# `python3` 会落到 Store 别名);Unix 反之
python := if os() == "windows" { "python" } else { "python3" }

# 按需开启的测试与探针(默认不编译)。clippy 步骤把它们全部打开:保证
# 这些用例跟着代码演进而不会在 feature 后面腐坏;运行仍需显式
# --features。各 feature 的含义见对应 crate 的 Cargo.toml
probe_features := "liuma-desktop/real-llm,liuma-desktop/real-log,liuma-desktop/rss-probe,liuma-app/real-log,liuma-core/real-log,liuma-host/real-log"

default:
    @just --list

# 开发前置自检:缺什么、怎么装,一次说清(不把「跑不了」当「通过」)
preflight:
    bash scripts/verify-preflight

# verify 脚本全集:格式 / lint / 测试 / 契约 / e2e / 链接 / 桌面文案 / 锁恢复式
# 门禁 / SAFETY 注释门禁 / 静默跳过门禁 / 日志门禁
verify: fmt-check clippy test wit component-contracts e2e links desktop-i18n locks safety skips logging
    @echo "verify: ALL GREEN"

# 桌面客户端(GPUI 原生 UI):构建 liuma-desktop;运行用 just desktop-run
desktop:
    cargo build -p liuma-desktop

# 桌面客户端运行;参数透传,如 just desktop-run --fake
desktop-run ARGS='':
    cargo run -p liuma-desktop -- {{ARGS}}

# macOS 应用打包:Liuma.app + zip + dmg → dist/(仅 Darwin,ad-hoc 签名)
package-macos:
    bash scripts/package-macos

wit:
    bash scripts/verify-wit

component-contracts:
    bash scripts/verify-component-contracts

e2e:
    bash scripts/verify-e2e

links:
    {{python}} scripts/verify-links

# 锁恢复式门禁(AGENTS.md §1:取锁一律恢复式——生产代码不得 panic/静默
# 跳过/以错误退场;测试代码、tokio 锁与标准 IO 句柄豁免)
# + 门禁自测(夹具正反例,防假绿)
locks:
    {{python}} scripts/verify-locks
    {{python}} scripts/verify-locks --self-test

# SAFETY 注释门禁(镜像 clippy::undocumented_unsafe_blocks:每个最外层 unsafe
# 块 / unsafe impl / unsafe trait 之前须有 `// SAFETY:` 论证)。clippy 只看
# 当前平台参与编译的代码,而 CI 仅 macOS——Windows / Linux 专属代码靠本门
# 按源码文本覆盖)+ 门禁自测(夹具正反例,防假绿)
safety:
    {{python}} scripts/verify-safety
    {{python}} scripts/verify-safety --self-test

# 静默跳过门禁(AGENTS.md §2 [Flaky]:禁 #[ignore];测试不得「读环境变量
# → return」——按需运行的用例走 cargo feature)+ 门禁自测(防假绿)
skips:
    {{python}} scripts/verify-skips
    {{python}} scripts/verify-skips --self-test

# 桌面文案门禁(唯一文案系统 = rust-i18n;五条规则:CJK 零容忍 / 英文 chrome
# 零容忍 / locale 键齐备 / 键闭环 / 占位闭环)+ 门禁自测(夹具正反例,防假绿)
desktop-i18n:
    {{python}} scripts/verify-desktop-i18n
    {{python}} scripts/verify-desktop-i18n --self-test

# 日志门禁(生产代码只发 tracing 事件:eprintln! / println! / print! / eprint! /
# dbg! 不得回流;例外逐处登记 `// verify-logging: allow: <理由>`)+ 门禁自测
# (夹具正反例,防假绿)
logging:
    {{python}} scripts/verify-logging
    {{python}} scripts/verify-logging --self-test

fmt-check:
    cargo fmt --all --check

# all-targets + probe_features:按需测试与探针一并 lint(只编译不运行)
clippy:
    cargo clippy --workspace --all-targets --features {{probe_features}} -- -D warnings

test:
    cargo test --workspace
