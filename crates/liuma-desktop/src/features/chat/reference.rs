//! @ 引用核心:触发检测、mention 编解码、@session 快照投影。
//!
//! 全部为纯函数(无 IO/无窗口):可单测、可重放。
//! - [`active_at_token`]:向左回溯判定 `@` 是否构成待补全 token(行首/空白
//!   后触发;`user@host` 不触发;支持 `@"` quoted)。
//! - [`file_mention`]/[`session_mention`]:mention 文本与 URI 编解码
//!   (`liuma-session:` scheme,base64url 可逆)。
//! - [`session_snapshot`]:被引会话 → 不可信快照 JSON(user/assistant 文本
//!   投影 + 64KB 预算截断 + `<` 转义)——host 侧读取后调用。

use std::ops::Range;

use crate::kits::highlight::floor_boundary;
use serde_json::json;

/// 字节预算(@session 快照)
pub const MAX_REFERENCE_BYTES: usize = 65_536;
/// 单条消息最多引用会话数
pub const MAX_REFERENCES: usize = 3;

/// 一个激活中的 `@` token(触发检测结果)
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveAtToken {
    /// 整个待替换 token(含 `@`;如 `@src/`)
    pub prefix: String,
    /// `@` 之后的查询文本(如 `src/a`)
    pub query: String,
    /// 是否打开了 `@"` quoted(路径含空格;quoted 时只列文件)
    pub quoted: bool,
}

/// 用户气泡内 `@` 引用 token 的语义分类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtKind {
    /// 会话(@[label](liuma-session:...))
    Session,
    /// 文件(@path / @"path with space")
    File,
    /// 目录(@dir/ 斜杠结尾)
    Folder,
}

/// 用户气泡文本里的一个 `@` 引用 span(渲染成胶囊;纯函数扫描)
#[derive(Debug, Clone, PartialEq)]
pub struct AtToken {
    /// 语义分类
    pub kind: AtKind,
    /// 显示 label(去 @ 前缀/引号/路径 basename;会话 = 标签)
    pub label: String,
    /// span 起止(byte,含整个 token:file/folder 含 @,session 含整段)
    pub start: usize,
    pub end: usize,
}

/// 扫描用户气泡文本里的 `@` 引用 token:
/// - 会话:`@[label](liuma-session:...)` 整段(优先级高于其余)
/// - 文件/目录:`@path`(无空格)与 `@"path with space"`;`@` 前须行首或空白
///   (不误伤 `user@host`);裸 token 尾随标点剥除;斜杠结尾 = 目录。
///
/// 返回按 [`AtToken::start`] 升序、互不重叠的 span。
pub fn scan_at_tokens(text: &str) -> Vec<AtToken> {
    let mut out = Vec::new();
    // 1) 会话:优先识别 @[label](liuma-session:...),span 覆盖整段。
    //    位置由扫描器直接给出——同一文本重复出现同一 mention 时各得
    //    各的 span(此前按文本回找首个匹配,第二次会被当成文件)。
    for (span, label, uri) in session_mentions(text) {
        // 仅 URI 可解码为 sessionId 的才算会话(其余留给普通扫描)
        if decode_session_uri(uri).is_none() {
            continue;
        }
        out.push(AtToken {
            kind: AtKind::Session,
            label: label.to_string(),
            start: span.start,
            end: span.end,
        });
    }
    // 2) 文件/目录:词边界扫描 @path 与 @"path"
    scan_plain_at(text, &mut out);
    // 3) 按 start 排序 + 去重叠(会话 span 可能盖住内部子串)
    out.sort_by_key(|t| t.start);
    let mut dedup: Vec<AtToken> = Vec::new();
    for t in out {
        if dedup.last().is_some_and(|last| t.start < last.end) {
            continue;
        }
        dedup.push(t);
    }
    dedup
}
/// 判定光标前的 `@` 是否构成待补全 token。
///
/// 判定规则:`@` 必须在**行首或紧跟空白/标点**
/// 之后;`user@host`、`done @src/x"` 这类不触发。返回 None = 无激活 token
/// (不弹菜单)。`caret` 为光标 byte offset(0..=text.len)。
pub fn active_at_token(text: &str, caret: usize) -> Option<ActiveAtToken> {
    // caret 收敛到字符边界:调用方给的是 InputState 光标(恒为边界),
    // 这里兜底陈旧/越界偏移,防切片落在多字节字符中间(panic)
    let caret = floor_boundary(text, caret);
    let before = &text[..caret];
    // 定位 `@` 起始:向左找最后一个 '@';@ 后到 caret 的文本是待补全前缀。
    let at_pos = before.rfind('@')?;
    let between = &before[at_pos + 1..];
    // @ 之前必须行首或空白/标点(边界)——`user@host`、`done @src/x"` 不触发
    if at_pos > 0 {
        // 守卫不变式:rfind 命中 ⇒ at_pos 处必有字符(AGENTS.md §1 ①)
        #[allow(clippy::unwrap_used)]
        let prev = before[..at_pos].chars().next_back().unwrap();
        if !(prev.is_whitespace() || prev.is_ascii_punctuation()) {
            return None;
        }
    }
    // quoted 形态:`@"..."`(未闭合引号)——quoted 时空格合法(路径含空格)
    let quote_after = between.starts_with('"');
    if quote_after {
        // 只剥起始引号:后续引号属于 query(`@""x` 的 query 是 `"x`),
        // prefix 才与 `@..caret` 的原文等长(替换起点 = @)
        let query = between.strip_prefix('"').unwrap_or(between).to_string();
        return Some(ActiveAtToken {
            prefix: format!("@\"{query}"),
            query,
            quoted: true,
        });
    }
    // 非 quoted:`@` 后到 caret 不能含空白(空白即 token 结束,不算激活)
    if between.contains(char::is_whitespace) {
        return None;
    }
    let query = between.to_string();
    Some(ActiveAtToken {
        prefix: format!("@{query}"),
        query,
        quoted: false,
    })
}

/// @file mention(含空格用 `@"..."`,否则裸路径)
pub fn file_mention(path: &str) -> String {
    if path.contains(char::is_whitespace) {
        format!("@\"{path}\"")
    } else {
        format!("@{path}")
    }
}

/// @session URI(base64url JSON 编码)
pub fn session_uri(session_id: &str) -> String {
    use base64::Engine as _;
    let json = serde_json::json!({ "sessionId": session_id });
    let b64 = base64::engine::general_purpose::URL_SAFE
        .encode(json.to_string().as_bytes())
        .trim_end_matches('=')
        .to_string();
    format!("liuma-session:{b64}")
}

/// @session mention
pub fn session_mention(label: &str, session_id: &str) -> String {
    format!("@[{label}]({})", session_uri(session_id))
}

/// 从 mention 文本解析 session 引用:
/// 匹配 `@[label](liuma-session:...)` 或裸 `liuma-session:...` URI。
/// 返回 (label, session_id) 列表。
pub fn parse_session_references(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    // Markdown 形态 @[label](uri)
    for (_span, label, uri) in session_mentions(text) {
        if let Some(id) = decode_session_uri(uri) {
            out.push((label.to_string(), id));
        }
    }
    // 裸 URI
    for uri in bare_session_uris(text) {
        if let Some(id) = decode_session_uri(uri)
            // 去重(已由 markdown 形态解析,或同一裸 URI 重复出现)
            && out.iter().all(|(_, existing)| existing != &id)
        {
            out.push((uri.to_string(), id));
        }
    }
    out
}

/// 解码 `liuma-session:<base64url>` → sessionId
pub fn decode_session_uri(uri: &str) -> Option<String> {
    let b64 = uri.strip_prefix("liuma-session:")?;
    use base64::Engine as _;
    let padded = {
        let pad = (4 - b64.len() % 4) % 4;
        format!("{b64}{}", "=".repeat(pad))
    };
    let bytes = base64::engine::general_purpose::URL_SAFE
        .decode(padded)
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    v["sessionId"].as_str().map(String::from)
}

/// 一条快照会话(投影输入;保留/原始条数由 [`session_snapshot`] 计算后
/// 写进 JSON,调用方不传)
#[derive(Debug, Clone)]
pub struct SnapshotSession {
    /// 会话 id
    pub session_id: String,
    /// label(mention 里的标签)
    pub label: String,
    /// 快照覆盖到的被引会话 seq(分页尾条事件的 seq;0 = 未知)
    pub captured_through_seq: u64,
}

/// 快照投影:只保留 user/assistant 文本,
/// 丢弃 tool/reasoning/嵌套 context;逐条塞进 [`MAX_REFERENCE_BYTES`] 预算,
/// 超了先从最旧整条丢弃,再 head/tail 截断最长消息。
///
/// `messages` = 被引会话的 translated events(role/content),按序。
/// 返回快照 JSON 文本(外包 referenced-sessions 标签 + `<` 转义)。
pub fn session_snapshot(session: &SnapshotSession, messages: &[serde_json::Value]) -> String {
    let mut projected: Vec<(String, String)> = Vec::new();
    for m in messages {
        let role = m["role"].as_str().unwrap_or_default();
        if role != "user" && role != "assistant" {
            continue;
        }
        let text = m["content"]
            .as_str()
            .map(String::from)
            .or_else(|| {
                m["content"].as_array().map(|blocks| {
                    blocks
                        .iter()
                        .filter(|b| b["type"].as_str() == Some("text"))
                        .filter_map(|b| b["text"].as_str())
                        .collect::<String>()
                })
            })
            .unwrap_or_default();
        if text.is_empty() {
            continue;
        }
        projected.push((role.to_string(), text));
    }
    let original = projected.len();
    let (projected, truncated) = fit_budget(projected);
    // 单会话一个数组:与多会话时代的信封同形(调用方每个引用各建一份)
    let sessions = [serde_json::json!({
        "sessionId": session.session_id,
        "label": session.label,
        "conversation": projected
            .iter()
            .map(|(role, text)| json!({ "role": role, "text": text }))
            .collect::<Vec<_>>(),
        "capturedThroughSeq": session.captured_through_seq,
        "retainedMessages": projected.len(),
        "originalMessages": original,
        "truncated": truncated,
    })];
    // 外包标签 + `<` 转义(防 `</referenced-sessions>` 逃逸)
    let json = serde_json::to_string(&sessions).unwrap_or_default();
    let escaped = json.replace('<', "\\u003c");
    format!("<referenced-sessions>\n{escaped}\n</referenced-sessions>")
}

/// head/tail 截断时置于中间的省略标记
const OMITTED: &str = "[… omitted …]";

/// 预算裁剪:全部保留不超预算;超则从最旧整条丢弃(保留最新),仅剩
/// 1 条仍超时对该条按**字节** head/tail 截断并注明省略。
fn fit_budget(mut messages: Vec<(String, String)>) -> (Vec<(String, String)>, bool) {
    let mut total = messages.iter().map(|(_, t)| t.len()).sum::<usize>();
    if total <= MAX_REFERENCE_BYTES {
        return (messages, false);
    }
    // 从最旧开始丢(保留最新),直到回到预算或仅剩 1 条
    while messages.len() > 1 && total > MAX_REFERENCE_BYTES {
        let removed = messages.remove(0);
        total -= removed.1.len();
    }
    // 仍超:此时必仅剩 1 条(上面的循环出口保证),按字节截断
    let mut truncated = false;
    if let Some((_, text)) = messages.first_mut()
        && total > MAX_REFERENCE_BYTES
    {
        *text = truncate_bytes(text, MAX_REFERENCE_BYTES - OMITTED.len());
        truncated = true;
    }
    (messages, truncated)
}

/// 按**字节**预算截断为 head + [`OMITTED`] + tail:预算是字节,切点一律
/// 落在字符边界上(按字符数截取会让 3 字节文本超出预算约 3 倍)。
/// 结果长度 ≤ `budget + OMITTED.len()`。
fn truncate_bytes(text: &str, budget: usize) -> String {
    let head_end = floor_boundary(text, budget / 2);
    let tail_budget = budget - head_end;
    // 自尾向前整字符累加:切点天然是字符边界,尾部不超剩余预算
    let mut tail_start = text.len();
    let mut used = 0;
    for ch in text[head_end..].chars().rev() {
        if used + ch.len_utf8() > tail_budget {
            break;
        }
        used += ch.len_utf8();
        tail_start -= ch.len_utf8();
    }
    format!("{}{OMITTED}{}", &text[..head_end], &text[tail_start..])
}

/// 一条文件/目录补全候选
#[derive(Debug, Clone, PartialEq)]
pub struct FileCandidate {
    /// 相对 workspace 根的路径(如 `src/main.rs` 或 `src/`)
    pub path: String,
    /// 是否目录(目录 = 继续下钻)
    pub is_dir: bool,
}

/// 排除目录(`target` = Rust 构建产物,动辄数 GB,会迅速耗尽扫描配额)
pub const EXCLUDED_DIRS: &[&str] = &[".git", "node_modules", "target"];
/// 扫描上限
const MAX_ENTRIES: usize = 10_000;
/// 结果上限
const MAX_RESULTS: usize = 20;

/// BFS 扫描 workspace:记 {path, kind},排除目录与
/// 隐藏(除非 query 以 `.` 开头或含 `/.`),上限 [`MAX_ENTRIES`]。
/// 队列先进先出 = 浅层先入:根文件与一级目录排在其后代之前,配额耗尽
/// 时被饿死的是深层而不是源码主干。逐目录按文件名排序,遍历序跨平台
/// 确定(read_dir 的返回序依平台/文件系统而异)。
pub fn scan_workspace(root: &std::path::Path) -> Vec<FileCandidate> {
    let mut out = Vec::new();
    let mut queue = std::collections::VecDeque::from([std::path::PathBuf::new()]);
    let mut count = 0;
    while let Some(rel) = queue.pop_front() {
        if count >= MAX_ENTRIES {
            break;
        }
        let abs = root.join(&rel);
        let Ok(entries) = std::fs::read_dir(&abs) else {
            continue;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().to_string();
            let is_dir = entry.path().is_dir();
            // 隐藏文件:默认隐藏(除非查询显式要求;扫描阶段保守隐藏)
            if name.starts_with('.') {
                continue;
            }
            // 排除目录
            if is_dir && EXCLUDED_DIRS.contains(&name.as_str()) {
                continue;
            }
            let path = if rel.as_os_str().is_empty() {
                name.clone()
            } else {
                format!("{}/{}", rel.display(), name)
            };
            count += 1;
            if count > MAX_ENTRIES {
                break;
            }
            out.push(FileCandidate { path, is_dir });
            if is_dir && count < MAX_ENTRIES {
                queue.push_back(
                    entry
                        .path()
                        .strip_prefix(root)
                        .unwrap_or(&entry.path())
                        .to_path_buf(),
                );
            }
        }
    }
    out
}

/// `@file` 候选索引缓存(纯状态机;扫盘与线程由 store 接线)。
///
/// 三个显式状态:Idle(无索引)→ Building(在途构建,持代次票)→
/// Ready(有可用索引)。约定:
/// - 刷新期间**保留旧索引**(补全卡立即可用,新索引建成后替换);
/// - 候选只对**同一根**生效,根变化即视为无索引;
/// - 构建结果凭票入账(根 + 代次),被更新的构建取代的迟到结果丢弃。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileIndexCache {
    /// 已建成的索引(None = 尚无可用索引)
    entry: Option<FileIndexEntry>,
    /// 在途构建的票(根 + 代次;None = 无构建在途)
    pending: Option<(std::path::PathBuf, u64)>,
    /// 下一代次(单调递增,不复用)
    next_generation: u64,
}

/// 一份建成的索引(根 + 候选)
#[derive(Debug, Clone, PartialEq)]
struct FileIndexEntry {
    root: std::path::PathBuf,
    cands: std::sync::Arc<[FileCandidate]>,
}

impl FileIndexCache {
    /// `root` 的候选(索引已建成且根一致;否则 None)
    pub fn candidates(&self, root: &std::path::Path) -> Option<&[FileCandidate]> {
        self.entry
            .as_ref()
            .filter(|e| e.root == root)
            .map(|e| e.cands.as_ref())
    }

    /// 发起一次构建,返回后台任务的票 `(根, 代次)`;调用方完成后凭票
    /// 调 [`Self::finish_build`]。同根已有在途构建 → None(不重复建);
    /// 在途的是别的根 → 取而代之(旧票随之作废)。
    pub fn begin_build(&mut self, root: &std::path::Path) -> Option<(std::path::PathBuf, u64)> {
        if self.pending.as_ref().is_some_and(|(r, _)| r == root) {
            return None;
        }
        let generation = self.next_generation;
        self.next_generation += 1;
        let ticket = (root.to_path_buf(), generation);
        self.pending = Some(ticket.clone());
        Some(ticket)
    }

    /// 构建完成入账:票与在途构建一致才安装索引并返回 true;票已作废
    /// (根已切换 / 被新构建取代 / 重复完成)则丢弃结果,返回 false。
    pub fn finish_build(
        &mut self,
        root: std::path::PathBuf,
        generation: u64,
        cands: Vec<FileCandidate>,
    ) -> bool {
        if self.pending.as_ref() != Some(&(root.clone(), generation)) {
            return false;
        }
        self.pending = None;
        self.entry = Some(FileIndexEntry {
            root,
            cands: cands.into(),
        });
        true
    }
}
pub fn rank_file_candidates(query: &str, candidates: &[FileCandidate]) -> Vec<FileCandidate> {
    let q = query.to_lowercase();
    let mut scored: Vec<(i64, usize, &FileCandidate)> = Vec::new();
    for (ix, c) in candidates.iter().enumerate() {
        let path_l = c.path.to_lowercase();
        let base_l = c.path.rsplit('/').next().unwrap_or("").to_lowercase();
        let score = if q.is_empty() {
            0
        } else if base_l == q {
            1000
        } else if base_l.starts_with(&q) {
            900
        } else if base_l.contains(&q) {
            700
        } else if path_l.contains(&q) {
            500
        } else if is_subsequence(&q, &path_l) {
            300
        } else {
            -1
        };
        if score < 0 {
            continue;
        }
        let score = score + if c.is_dir { 25 } else { 0 };
        scored.push((score, ix, c));
    }
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            // 平局:路径更短(更浅)优先,再原序——`main.rs` 优于 `src/main.rs`
            .then_with(|| a.2.path.len().cmp(&b.2.path.len()))
            .then_with(|| a.1.cmp(&b.1))
    });
    scored
        .into_iter()
        .take(MAX_RESULTS)
        .map(|(_, _, c)| c.clone())
        .collect()
}

/// 子序列匹配(带 gap 惩罚简化:仅判断是否为子序列)
fn is_subsequence(needle: &str, hay: &str) -> bool {
    let mut it = hay.chars();
    'outer: for n in needle.chars() {
        loop {
            match it.next() {
                Some(c) if c == n => continue 'outer,
                Some(_) => continue,
                None => return false,
            }
        }
    }
    true
}

/// `@` token 扫描结果绑定(桌面补全菜单渲染 + 选中替换用)。
/// `span` = 待替换的 byte range(base 0 起)。
#[derive(Debug, Clone)]
pub struct AtHit {
    /// 激活 token(含 @/quoted)
    pub token: ActiveAtToken,
    /// token 起始字节(含 @)
    pub start: usize,
    /// 光标字节
    pub caret: usize,
}

/// 从输入文本 + 光标字节计算 @ hit(供补全菜单;无激活 token = None)。
pub fn at_hit(text: &str, caret: usize) -> Option<AtHit> {
    let token = active_at_token(text, caret)?;
    let start = caret - token.prefix.len();
    Some(AtHit {
        token,
        start,
        caret,
    })
}

/// @session 候选
#[derive(Debug, Clone)]
pub struct SessionCandidate {
    /// 会话 id
    pub session_id: String,
    /// label(标题;无则 id)
    pub label: String,
    /// 是否同 cwd(亲和度排名用)
    pub same_cwd: bool,
}

/// 会话候选排序:同 cwd 优先 → cwd 未定 → 其余;
/// query 匹配 sessionId/label 子串。
pub fn rank_session_candidates(
    query: &str,
    current_cwd: Option<&str>,
    candidates: &[SessionCandidate],
) -> Vec<SessionCandidate> {
    let q = query.to_lowercase();
    let mut sorted: Vec<&SessionCandidate> = candidates
        .iter()
        .filter(|c| {
            q.is_empty()
                || c.session_id.to_lowercase().contains(&q)
                || c.label.to_lowercase().contains(&q)
        })
        .collect();
    sorted.sort_by(|a, b| {
        let ra = if a.same_cwd { 0 } else { 1 };
        let rb = if b.same_cwd { 0 } else { 1 };
        ra.cmp(&rb).then_with(|| a.session_id.cmp(&b.session_id))
    });
    let _ = current_cwd;
    // 与文件候选同上限:会话多时候选行数不限会把补全卡顶到窗高
    sorted.into_iter().take(MAX_RESULTS).cloned().collect()
}

/// 会话 mention 整段扫描:`@[label](liuma-session:...)` 直接给出整段
/// byte range(位置来自扫描游标,不回找文本),返回 `(range, label, uri)`。
/// 按出现顺序、互不重叠;同一 mention 重复出现各得一条。
fn session_mentions(text: &str) -> Vec<(Range<usize>, &str, &str)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@'
            && bytes.get(i + 1) == Some(&b'[')
            && let Some(close_b) = find_byte(bytes, i + 2, b']')
            && let Some(close_p) = find_byte(bytes, close_b + 1, b')')
            && bytes.get(close_b + 1) == Some(&b'(')
        {
            let label = &text[i + 2..close_b];
            let uri = &text[close_b + 2..close_p];
            if uri.starts_with("liuma-session:") {
                out.push((i..close_p + 1, label, uri));
            }
            i = close_p + 1;
            continue;
        }
        i += 1;
    }
    out
}

/// 裸会话 URI 扫描:`liuma-session:[A-Za-z0-9_-]+`,按出现顺序返回。
fn bare_session_uris(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"liuma-session:") {
            let start = i;
            let mut j = i + b"liuma-session:".len();
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'-')
            {
                j += 1;
            }
            out.push(&text[start..j]);
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

fn find_byte(bytes: &[u8], from: usize, target: u8) -> Option<usize> {
    bytes[from..]
        .iter()
        .position(|&b| b == target)
        .map(|p| p + from)
}

/// 词边界扫描 `@file`/`@folder`。
/// 已有 out 里的 session span 覆盖区跳过;`@"` quoted 支持空格路径;
/// 尾部中文/西文句读剥除;斜杠结尾 = 目录。
fn scan_plain_at(text: &str, out: &mut Vec<AtToken>) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'@' || covered_by_session(out, i) {
            i += 1;
            continue;
        }
        // @ 前必须行首或空白(不误伤 user@host / 词内 @)
        if i > 0 {
            let prev = bytes[i - 1];
            if !(prev.is_ascii_whitespace()) {
                i += 1;
                continue;
            }
        }
        // quoted:@"..."(止于未转义闭引号)
        if bytes.get(i + 1) == Some(&b'"') {
            let start_content = i + 2;
            if let Some(close_rel) = find_byte(bytes, start_content, b'"') {
                let raw = &text[start_content..close_rel];
                if !raw.is_empty() {
                    push_plain(out, i, close_rel + 1, raw, true);
                }
                i = close_rel + 1;
                continue;
            }
            i += 1;
            continue;
        }
        // 裸 @path:到下一个空白或行尾;剥尾随标点
        let start = i + 1;
        let mut j = start;
        while j < bytes.len() && !bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        let raw = &text[start..j];
        let trimmed = trim_punct(raw);
        if !trimmed.is_empty() {
            // end = start + trimmed.len(不含剥除的标点)
            push_plain(out, i, start + trimmed.len(), trimmed, false);
        }
        i = j.max(i + 1);
    }
}

/// 判定位 i 是否落在 out 中某个 session span 内
fn covered_by_session(out: &[AtToken], i: usize) -> bool {
    out.iter()
        .any(|t| t.kind == AtKind::Session && i >= t.start && i < t.end)
}

/// 组一条 file/folder token(base=i@起点;content 为去引号/dir 判定后的
/// label;is_quoted 影响显示 label 的 basename 规则——quoted 视作整串)
fn push_plain(out: &mut Vec<AtToken>, start: usize, end: usize, content: &str, is_quoted: bool) {
    let is_dir = !is_quoted && content.ends_with('/');
    let display = if is_quoted {
        content.to_string()
    } else {
        content.trim_end_matches('/').to_string()
    };
    out.push(AtToken {
        kind: if is_dir { AtKind::Folder } else { AtKind::File },
        label: display,
        start,
        end,
    });
}

/// 剥 '#' 开头之外的可能作为命令符号的 @ 前缀,并剥尾随标点。
/// 文件/目录 token 显示 label 取 basename(切片后取末尾段)。
/// 但注意:这里保留完整 path(胶囊 title 需要完整路径,显示可另行叫 basename)。
/// —— displayLabel 与 title(完整)分开;本函数 label 存完整 path,
///     渲染层再按需 basename。此仅剥尾随标点。
fn trim_punct(s: &str) -> &str {
    s.trim_end_matches(
        &[
            '.', ',', ';', ':', '!', '?', '。', '，', '；', '：', '！', '？', ')', '」', '』',
        ][..],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_token_boundaries() {
        // 行首/空白后触发
        assert!(active_at_token("@src", 4).is_some());
        assert!(active_at_token("看 @src", 5).is_some());
        assert!(active_at_token("a @src", 5).is_some());
        // user@host 不触发
        assert!(active_at_token("user@host", 9).is_none());
        // @ 后空白不触发
        assert!(active_at_token("a @ b", 5).is_none());
    }

    #[test]
    fn at_token_quoted() {
        // @"docs/a b = 10 bytes(@ " d o c s / a sp b)
        let t = active_at_token("@\"docs/a b", 10).unwrap();
        assert!(t.quoted);
        assert_eq!(t.query, "docs/a b");
    }

    #[test]
    fn at_token_span_and_query() {
        // "看 " = 3 bytes(中文)+ 1 空格;@src/main = 9 bytes → caret = 13
        let t = active_at_token("看 @src/main", 13).unwrap();
        assert_eq!(t.query, "src/main");
        assert_eq!(t.prefix, "@src/main");
    }

    /// 回归锁:caret 落在多字节字符内部/越界时收敛到字符边界,不 panic。
    #[test]
    fn at_token_non_boundary_caret_does_not_panic() {
        // "看"(3 字节)内部:收敛到 0 → 无 @ 可激活
        assert_eq!(active_at_token("看 @src", 1), None);
        assert_eq!(active_at_token("看 @src", 2), None);
        // 越界 caret:clip 到末尾
        assert_eq!(active_at_token("看 @src", 99).unwrap().query, "src");
    }

    /// 回归锁:`@` 后连打两个引号——第二个引号属于 query,替换起点必须
    /// 仍是 `@`(此前把全部前导引号都剥掉,start 偏右一位,替换后残留 `@`)。
    #[test]
    fn at_token_double_quote_keeps_replacement_start() {
        let text = "@\"\"x";
        let hit = at_hit(text, text.len()).unwrap();
        assert_eq!(hit.token.query, "\"x");
        assert_eq!(hit.token.prefix, "@\"\"x");
        assert_eq!(hit.start, 0, "替换起点是 @ 本身");
        assert_eq!(hit.caret, text.len());
        assert_eq!(&text[hit.start..hit.caret], "@\"\"x");
    }

    #[test]
    fn mention_codec_roundtrip() {
        let mention = session_mention("M2", "abc-123");
        assert!(mention.starts_with("@[M2](liuma-session:"));
        let parsed = parse_session_references(&mention);
        assert_eq!(parsed, vec![("M2".to_string(), "abc-123".to_string())]);
        // 裸 URI 也能解
        let uri = session_uri("xyz");
        assert_eq!(
            parse_session_references(&format!("看 {uri}")),
            vec![(uri.clone(), "xyz".to_string())]
        );
        // 解码往返
        assert_eq!(decode_session_uri(&uri), Some("xyz".to_string()));
    }

    #[test]
    fn file_mention_quotes_spaces() {
        assert_eq!(file_mention("a b.md"), "@\"a b.md\"");
        assert_eq!(file_mention("main.rs"), "@main.rs");
    }

    #[test]
    fn snapshot_projects_and_escapes() {
        let msgs = vec![
            json!({ "role": "user", "content": "第一问" }),
            json!({ "role": "assistant", "content": "答" }),
            json!({ "role": "tool", "output": "不该出现" }),
            json!({ "role": "user", "content": [ { "type": "text", "text": "块文本" } ] }),
        ];
        let refs = SnapshotSession {
            session_id: "s1".into(),
            label: "S1".into(),
            captured_through_seq: 0,
        };
        let snap = session_snapshot(&refs, &msgs);
        assert!(snap.starts_with("<referenced-sessions>"));
        assert!(snap.contains("第一问"));
        assert!(snap.contains("块文本"));
        assert!(!snap.contains("tool"));
        assert!(!snap.contains("不该出现"));
    }

    /// 回归锁:正文里的 `<` 必须转义(防 `</referenced-sessions>` 逃逸);
    /// 计数与 seq 取实际值,不照搬调用方入参。
    #[test]
    fn snapshot_escapes_angle_brackets() {
        let msgs = vec![
            json!({ "role": "user", "content": "<script>alert(1)</script>" }),
            json!({ "role": "tool", "output": "不该计数" }),
            json!({ "role": "assistant", "content": "答" }),
        ];
        let refs = SnapshotSession {
            session_id: "s1".into(),
            label: "S1".into(),
            captured_through_seq: 3,
        };
        let snap = session_snapshot(&refs, &msgs);
        let body = snap
            .strip_prefix("<referenced-sessions>\n")
            .and_then(|s| s.strip_suffix("\n</referenced-sessions>"))
            .unwrap();
        assert!(!body.contains('<'), "正文不得出现裸 `<`:{body}");
        assert!(body.contains("\\u003cscript>"), "裸标签应转义成 u003c 形式");
        assert!(body.contains(r#""capturedThroughSeq":3"#));
        assert!(body.contains(r#""retainedMessages":2"#));
        assert!(body.contains(r#""originalMessages":2"#));
        assert!(body.contains(r#""truncated":false"#));
    }

    #[test]
    fn snapshot_budget_truncates() {
        // 构造超预算:很多长消息
        let mut msgs = Vec::new();
        for i in 0..200 {
            msgs.push(
                json!({ "role": "user", "content": format!("msg {i} {}", "x".repeat(1000)) }),
            );
        }
        let refs = SnapshotSession {
            session_id: "s1".into(),
            label: "S1".into(),
            captured_through_seq: 0,
        };
        let snap = session_snapshot(&refs, &msgs);
        assert!(snap.len() < 200_000, "应截断到预算附近,实际 {}", snap.len());
    }

    /// 回归锁:预算是**字节**,截断不得按字符数取(3 字节文本按字符
    /// 截取会让单条消息涨到约 3 倍预算)。
    #[test]
    fn snapshot_budget_truncates_multibyte_by_bytes() {
        let text = "字".repeat(100_000); // 30 万字节,单条即远超 64KB
        let (out, truncated) = fit_budget(vec![("user".to_string(), text)]);
        assert!(truncated, "超预算必须标记截断");
        assert_eq!(out.len(), 1);
        let kept = &out[0].1;
        assert!(
            kept.len() <= MAX_REFERENCE_BYTES,
            "截断后应不超预算,实际 {} 字节",
            kept.len()
        );
        // head/tail 都保留,中间是省略标记
        assert!(
            kept.starts_with("字字字") && kept.ends_with("字字字"),
            "头尾应保留"
        );
        assert!(kept.contains("[… omitted …]"));
        // 未超预算:原样保留、不标记
        let small = "字".repeat(10);
        let (out, truncated) = fit_budget(vec![("user".to_string(), small.clone())]);
        assert!(!truncated);
        assert_eq!(out[0].1, small);
    }

    #[test]
    fn scan_workspace_lists_and_excludes() {
        let root = std::env::temp_dir().join(format!("liuma-ref-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("node_modules")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join("README.md"), "").unwrap();
        std::fs::write(root.join("src/main.rs"), "").unwrap();
        std::fs::write(root.join(".git/config"), "").unwrap();
        let cands = scan_workspace(&root);
        let paths: Vec<&str> = cands.iter().map(|c| c.path.as_str()).collect();
        assert!(paths.contains(&"README.md"));
        assert!(paths.contains(&"src/main.rs"));
        assert!(!paths.iter().any(|p| p.contains("node_modules")));
        assert!(!paths.iter().any(|p| p.starts_with('.')));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 回归锁:遍历必须是广度优先(浅层先于深层),且 `target/` 整体排除
    /// (此前是栈式深度优先且不排除 target/,构建产物会耗尽扫描配额)。
    #[test]
    fn scan_workspace_is_breadth_first_and_skips_target() {
        let root = std::env::temp_dir().join(format!("liuma-ref-scan-bfs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("aaa/deep/deeper/deepest")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        std::fs::write(root.join("root.md"), "").unwrap();
        std::fs::write(root.join("aaa/deep/deeper/deepest/leaf.rs"), "").unwrap();
        std::fs::write(root.join("src/lib.rs"), "").unwrap();
        std::fs::write(root.join("target/debug/artifact.o"), "").unwrap();
        let paths: Vec<String> = scan_workspace(&root).into_iter().map(|c| c.path).collect();
        let pos = |p: &str| paths.iter().position(|x| x == p).unwrap();
        // 深层叶子(第 4 层)排在一级目录之后 = 广度优先
        assert!(
            pos("aaa/deep/deeper/deepest/leaf.rs") > pos("src"),
            "浅层应先于深层:{paths:?}"
        );
        assert!(pos("src") < pos("src/lib.rs"));
        // 构建产物目录不入候选
        assert!(
            paths.iter().all(|p| !p.starts_with("target")),
            "target/ 应整体排除:{paths:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 回归锁:索引缓存凭票入账——被取代/过期的构建结果丢弃,刷新期间
    /// 旧索引保留,候选不跨根串用。
    #[test]
    fn file_index_cache_drops_stale_builds() {
        let a = std::path::Path::new("/ws-a");
        let b = std::path::Path::new("/ws-b");
        let cand = |path: &str| FileCandidate {
            path: path.into(),
            is_dir: false,
        };
        let mut cache = FileIndexCache::default();
        assert!(cache.candidates(a).is_none());

        // 冷启动:发构建;在途期间仍无候选;同根不重复发
        let (root, g1) = cache.begin_build(a).unwrap();
        assert_eq!(root, a);
        assert!(cache.candidates(a).is_none());
        assert!(cache.begin_build(a).is_none(), "同根在途构建不得重复发起");

        // 完成入账
        assert!(cache.finish_build(a.into(), g1, vec![cand("a.rs")]));
        assert_eq!(cache.candidates(a).unwrap()[0].path, "a.rs");
        assert!(cache.candidates(b).is_none(), "候选不得跨根串用");

        // 刷新在途时根切换:新根的构建取代旧票,旧结果丢弃且旧索引保留
        let (_old, g2) = cache.begin_build(a).unwrap();
        let (root_b, g3) = cache.begin_build(b).unwrap();
        assert_eq!(root_b, b);
        assert!(
            !cache.finish_build(a.into(), g2, vec![cand("stale.rs")]),
            "被取代的构建结果必须丢弃"
        );
        assert_eq!(
            cache.candidates(a).unwrap()[0].path,
            "a.rs",
            "刷新失败不丢旧索引"
        );
        assert!(cache.finish_build(b.into(), g3, vec![cand("b.rs")]));
        // 重复完成 / 过期代次:丢弃
        assert!(!cache.finish_build(b.into(), g3, vec![]));
        assert!(!cache.finish_build(b.into(), g1, vec![]));
        assert_eq!(cache.candidates(b).unwrap()[0].path, "b.rs");
    }

    #[test]
    fn rank_file_matches_basename_precedence() {
        let cands = vec![
            FileCandidate {
                path: "src/main.rs".into(),
                is_dir: false,
            },
            FileCandidate {
                path: "main.rs".into(),
                is_dir: false,
            },
            FileCandidate {
                path: "src/lib.rs".into(),
                is_dir: false,
            },
        ];
        // basename 精确匹配(query == basename)得分最高
        let exact = rank_file_candidates("main.rs", &cands);
        assert_eq!(exact[0].path, "main.rs");
        // basename 前缀匹配
        let prefix = rank_file_candidates("main", &cands);
        assert!(prefix[0].path == "main.rs" || prefix[0].path == "src/main.rs");
        // 空 query 列出全部
        let all = rank_file_candidates("", &cands);
        assert_eq!(all.len(), 3);
    }

    #[test]
    fn scan_at_tokens_files_and_folders() {
        use AtKind::*;
        // 普通文件 + 目录 + 词边界
        let toks = scan_at_tokens("看 @docs/design.md 和 @src/ 这两个");
        assert_eq!(toks.len(), 2);
        assert_eq!(toks[0].kind, File);
        assert_eq!(toks[0].label, "docs/design.md");
        assert_eq!(
            &"看 @docs/design.md 和 @src/ 这两个"[toks[0].start..toks[0].end],
            "@docs/design.md"
        );
        assert_eq!(toks[1].kind, Folder);
        assert_eq!(
            &"看 @docs/design.md 和 @src/ 这两个"[toks[1].start..toks[1].end],
            "@src/"
        );
    }

    #[test]
    fn scan_at_tokens_quoted_and_punct() {
        use AtKind::*;
        // 引号路径(含空格)
        let toks = scan_at_tokens("读 @\"docs/a b.md\" 内容");
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].kind, File);
        assert_eq!(toks[0].label, "docs/a b.md");
        // 尾随标点剥除
        let toks = scan_at_tokens("参考 @README.md。");
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].label, "README.md");
        assert_eq!(
            &"参考 @README.md。"[toks[0].start..toks[0].end],
            "@README.md"
        );
    }

    #[test]
    fn scan_at_tokens_session() {
        use AtKind::*;
        // 会话整段优先,不被内部子串误判
        let mention = session_mention("M2", "abc-123");
        let text = format!("引 {mention} 分析");
        let toks = scan_at_tokens(&text);
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].kind, Session);
        assert_eq!(toks[0].label, "M2");
    }

    /// 回归锁:同一会话 mention 出现两次 → 两个会话胶囊(此前第二次被
    /// 位置去重跳过,随后被扫成文件胶囊,label 是裸 URI)。
    #[test]
    fn scan_at_tokens_repeated_session_mention() {
        use AtKind::*;
        let mention = session_mention("M2", "abc-123");
        let text = format!("引 {mention} 再引 {mention} 分析");
        let toks = scan_at_tokens(&text);
        assert_eq!(toks.len(), 2, "两次 mention 应得两个会话胶囊:{toks:?}");
        for tok in &toks {
            assert_eq!(tok.kind, Session);
            assert_eq!(tok.label, "M2");
            assert_eq!(&text[tok.start..tok.end], mention, "span 应覆盖整段");
        }
        assert!(toks[0].end <= toks[1].start, "两个 span 不得重叠");
        assert_eq!(parse_session_references(&text).len(), 2);
    }

    #[test]
    fn scan_at_tokens_ignores_email() {
        // user@host 不触发(text 内 @ 前非空白)
        let toks = scan_at_tokens("联系 user@host 或 a@b");
        assert_eq!(toks.len(), 0);
    }
}
