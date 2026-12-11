//! ['JSON 着色与树:token 切分、树 / 块行、折叠展开、代码块']

use super::*;
/// JSON 语法高亮 token 类别
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum JKind {
    /// 对象键(`"…":`)
    Key,
    /// 字符串值
    Str,
    /// 数字
    Num,
    /// true / false / null
    Kw,
    /// 标点/缩进/其他
    Plain,
}

/// 单行 JSON 分词(键 = 字符串后紧跟冒号;转义引号不截断字符串)
pub(super) fn json_tokens(line: &str) -> Vec<(JKind, String)> {
    fn flush(plain: &mut String, out: &mut Vec<(JKind, String)>) {
        if !plain.is_empty() {
            out.push((JKind::Plain, std::mem::take(plain)));
        }
    }
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    let mut plain = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == '"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let i = i.min(chars.len());
            let s: String = chars[start..i].iter().collect();
            // 后续(跳空白)是冒号 → 键
            let mut j = i;
            while j < chars.len() && chars[j] == ' ' {
                j += 1;
            }
            let is_key = j < chars.len() && chars[j] == ':';
            flush(&mut plain, &mut out);
            out.push((if is_key { JKind::Key } else { JKind::Str }, s));
        } else if c.is_ascii_digit()
            || (c == '-' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit())
        {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_digit() || matches!(chars[i], '.' | 'e' | 'E' | '+' | '-'))
            {
                i += 1;
            }
            flush(&mut plain, &mut out);
            out.push((JKind::Num, chars[start..i].iter().collect()));
        } else if c.is_ascii_alphabetic() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_alphabetic() {
                i += 1;
            }
            let w: String = chars[start..i].iter().collect();
            flush(&mut plain, &mut out);
            let kind = match w.as_str() {
                "true" | "false" | "null" => JKind::Kw,
                _ => JKind::Plain,
            };
            out.push((kind, w));
        } else {
            plain.push(c);
            i += 1;
        }
    }
    flush(&mut plain, &mut out);
    out
}

pub(super) fn jkind_color(kind: JKind, cx: &App) -> Rgba {
    let d = theme::is_dark(cx);
    match kind {
        JKind::Key => theme::brand(cx),
        JKind::Str => JSON_STRING(d),
        JKind::Num => JSON_NUMBER(d),
        JKind::Kw => ASSISTANT_VIOLET(d),
        JKind::Plain => theme::label_3(cx),
    }
}

// ── JSON 树────────────────────────────────────────
//
// 顶层恒展开、子级默认折叠(展开集合在 store);可展开节点 = 箭头 +
// 键名 + 单行内联预览(object ≤4 项 / array ≤5 项 / 深度 ≤2,超出 …);
// 键名无引号;12px/16px code,token 分色随主题双盘。行内 token 为
// 固有宽 flex 子项,长行溢出裁切不折行(单行语义)。

pub(super) fn jt_span(color: Rgba, text: impl Into<String>) -> gpui_kit::AnyElement {
    div()
        .text_color(color)
        .child(text.into())
        .into_any_element()
}

pub(super) fn jt_row(depth: usize, children: Vec<gpui_kit::AnyElement>) -> gpui_kit::AnyElement {
    div()
        .flex()
        .min_w(px(0.))
        .overflow_hidden()
        .items_start()
        .when(depth > 0, |el| el.pl(px(14. * depth as f32)))
        .children(children)
        .into_any_element()
}

pub(super) fn json_brackets(v: &serde_json::Value) -> (&'static str, &'static str) {
    if v.is_array() { ("[", "]") } else { ("{", "}") }
}

pub(super) fn json_entries(v: &serde_json::Value) -> Vec<(String, &serde_json::Value)> {
    match v {
        serde_json::Value::Object(m) => m.iter().map(|(k, val)| (k.clone(), val)).collect(),
        serde_json::Value::Array(a) => a
            .iter()
            .enumerate()
            .map(|(i, val)| (i.to_string(), val))
            .collect(),
        _ => Vec::new(),
    }
}

/// 节点路径编码:数组下标 `n{i}`,字符串键 `s{len}:{key}`
pub(super) fn jt_child_path(key_path: &str, key: &str, index: usize, is_array: bool) -> String {
    if is_array {
        format!("{key_path}/n{index}")
    } else {
        format!("{key_path}/s{}:{}", key.chars().count(), key)
    }
}

pub(super) fn json_leaf_token(value: &serde_json::Value, dark: bool) -> (Rgba, String) {
    match value {
        serde_json::Value::String(s) => (
            JSON_STRING(dark),
            serde_json::to_string(s).unwrap_or_default(),
        ),
        serde_json::Value::Number(n) => (JSON_NUMBER(dark), n.to_string()),
        serde_json::Value::Bool(b) => (JSON_NUMBER(dark), b.to_string()),
        serde_json::Value::Null => (JSON_NUMBER(dark), "null".into()),
        _ => (JSON_PUNCT(dark), value.to_string()),
    }
}

/// 折叠态单行内联预览;键名取标点色,深度 ≥2 的容器只显示 `{…}`
pub(super) fn json_preview_tokens(
    value: &serde_json::Value,
    depth: usize,
    dark: bool,
) -> Vec<(Rgba, String)> {
    let mut out = Vec::new();
    match value {
        serde_json::Value::Object(m) => {
            out.push((JSON_PUNCT(dark), "{".into()));
            let limit = 4;
            if depth < 2 && !m.is_empty() {
                for (i, (k, v)) in m.iter().enumerate() {
                    if i >= limit {
                        out.push((JSON_PUNCT(dark), ", …".into()));
                        break;
                    }
                    if i > 0 {
                        out.push((JSON_PUNCT(dark), ", ".into()));
                    }
                    out.push((JSON_PUNCT(dark), format!("{k}: ")));
                    out.extend(json_preview_tokens(v, depth + 1, dark));
                }
            } else if !m.is_empty() {
                out.push((JSON_PUNCT(dark), "…".into()));
            }
            out.push((JSON_PUNCT(dark), "}".into()));
        }
        serde_json::Value::Array(a) => {
            out.push((JSON_PUNCT(dark), "[".into()));
            let limit = 5;
            if depth < 2 && !a.is_empty() {
                for (i, v) in a.iter().enumerate() {
                    if i >= limit {
                        out.push((JSON_PUNCT(dark), ", …".into()));
                        break;
                    }
                    if i > 0 {
                        out.push((JSON_PUNCT(dark), ", ".into()));
                    }
                    out.extend(json_preview_tokens(v, depth + 1, dark));
                }
            } else if !a.is_empty() {
                out.push((JSON_PUNCT(dark), "…".into()));
            }
            out.push((JSON_PUNCT(dark), "]".into()));
        }
        _ => {
            let (c, t) = json_leaf_token(value, dark);
            out.push((c, t));
        }
    }
    out
}

/// JSON 树渲染上下文(store/记录索引随递归不变)
pub(super) struct JtCtx<'a, 'b> {
    pub(super) store: &'a Entity<AppStore>,
    pub(super) s: &'a Snap<'b>,
    pub(super) ix: u64,
}

/// 单个子树的全部行(header 行 + 展开时的 children)
pub(super) fn json_tree_rows(
    ctx: &JtCtx,
    key_path: String,
    field: Option<&str>,
    value: &serde_json::Value,
    last: bool,
    depth: usize,
    dark: bool,
) -> Vec<gpui_kit::AnyElement> {
    let JtCtx { store, s, ix } = *ctx;
    let mut row: Vec<gpui_kit::AnyElement> = Vec::new();
    if let Some(f) = field {
        row.push(jt_span(JSON_PROPERTY(dark), format!("{f}:")));
    }
    match value {
        serde_json::Value::Object(_) | serde_json::Value::Array(_)
            if !json_entries(value).is_empty() => {}
        _ => {
            // 叶子 / 空容器
            if value.is_object() || value.is_array() {
                let (o, c) = json_brackets(value);
                row.push(jt_span(JSON_PUNCT(dark), format!("{o}{c}")));
            } else {
                let (c, t) = json_leaf_token(value, dark);
                row.push(jt_span(c, t));
            }
            if !last {
                row.push(jt_span(JSON_PUNCT(dark), ","));
            }
            return vec![jt_row(depth, row)];
        }
    }

    let expanded = s.json_expanded.contains(&format!("{ix}/{key_path}"));
    let (o, c) = json_brackets(value);
    let s2 = store.clone();
    let k2 = key_path.clone();
    row.push(
        div()
            .id(format!("jt-{ix}-{key_path}"))
            .flex_shrink_0()
            .cursor_pointer()
            .text_color(JSON_EXPANDER(dark))
            .child(fixed(
                if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
                10.,
            ))
            .on_click(move |_, _, cx| {
                let k = format!("{ix}/{k2}");
                s2.update(cx, |st, cx| st.toggle_json_node(&k, cx));
            })
            .into_any_element(),
    );
    row.push(jt_span(JSON_PUNCT(dark), o));
    for t in json_preview_tokens(value, 0, dark) {
        row.push(jt_span(t.0, t.1));
    }
    row.push(jt_span(JSON_PUNCT(dark), c));
    if !last {
        row.push(jt_span(JSON_PUNCT(dark), ","));
    }
    let mut rows = vec![jt_row(depth, row)];
    if expanded {
        let is_array = value.is_array();
        let entries = json_entries(value);
        let n = entries.len();
        for (i, (k, v)) in entries.into_iter().enumerate() {
            let child_path = jt_child_path(&key_path, &k, i, is_array);
            rows.extend(json_tree_rows(
                ctx,
                child_path,
                Some(&k),
                v,
                i == n - 1,
                depth + 1,
                dark,
            ));
        }
    }
    rows
}

/// JSON 树整体(顶层 `{` / children / `}`;调用方保证 object/array)
pub(super) fn json_tree_block(
    store: &Entity<AppStore>,
    s: &Snap<'_>,
    ix: u64,
    value: &serde_json::Value,
    dark: bool,
) -> Div {
    let ctx = JtCtx { store, s, ix };
    let is_array = value.is_array();
    let entries = json_entries(value);
    let n = entries.len();
    let (open, close) = json_brackets(value);
    let mut rows: Vec<gpui_kit::AnyElement> = vec![jt_span(JSON_PUNCT(dark), open)];
    for (i, (k, v)) in entries.into_iter().enumerate() {
        let path = jt_child_path("", &k, i, is_array);
        rows.extend(json_tree_rows(&ctx, path, Some(&k), v, i == n - 1, 1, dark));
    }
    rows.push(jt_span(JSON_PUNCT(dark), close));
    div()
        .v_flex()
        .text_size(px(12.))
        .font_family("Menlo")
        .line_height(gpui_kit::relative(1.33))
        .children(rows)
}

/// JSON 高亮块:逐行分色 token(pretty JSON 行短,行内不换行)。
/// 高度不封顶——检查器主体(inspector-body)整页滚,内容全高展开
pub(super) fn json_block(id: &'static str, text: &str, cx: &App) -> impl IntoElement {
    div()
        .id(id)
        .min_w(px(0.))
        .overflow_hidden()
        .rounded(px(8.))
        .bg(theme::code(cx))
        .p(px(10.))
        .v_flex()
        .text_size(px(12.))
        .font_family("Menlo")
        .line_height(gpui_kit::relative(1.55))
        .children(text.lines().map(|line| {
            // 行内 token 为固有宽 flex 子项,长行溢出裁切不折行(单行
            // 语义)——由本块 overflow_hidden 收口
            div().flex().min_w(px(0.)).overflow_hidden().children(
                json_tokens(line)
                    .into_iter()
                    .map(|(kind, s)| div().text_color(jkind_color(kind, cx)).child(s))
                    .collect::<Vec<_>>(),
            )
        }))
}

/// json_block 的 token 预算版:行 token 由派生缓存传入
/// (Tools 页参数块每帧重新分词 = 流式期整窗卡顿源)
pub(super) fn json_block_tokens(
    id: &'static str,
    lines: &[Vec<(JKind, String)>],
    cx: &App,
) -> impl IntoElement {
    div()
        .id(id)
        .min_w(px(0.))
        .overflow_hidden()
        .rounded(px(8.))
        .bg(theme::code(cx))
        .p(px(10.))
        .v_flex()
        .text_size(px(12.))
        .font_family("Menlo")
        .line_height(gpui_kit::relative(1.55))
        .children(lines.iter().map(|line| {
            div().flex().min_w(px(0.)).overflow_hidden().children(
                line.iter()
                    .map(|(kind, s)| div().text_color(jkind_color(*kind, cx)).child(s.clone()))
                    .collect::<Vec<_>>(),
            )
        }))
}

/// 代码块选择:内容为 JSON 对象/数组 → 高亮;否则等宽纯文本
pub(super) fn code_block(
    id: &'static str,
    text: &str,
    plain_color: Rgba,
    cx: &App,
) -> gpui_kit::AnyElement {
    let is_json = serde_json::from_str::<serde_json::Value>(text)
        .map(|v| v.is_object() || v.is_array())
        .unwrap_or(false);
    if is_json {
        json_block(id, text, cx).into_any_element()
    } else {
        mono_block(id, text, plain_color, cx).into_any_element()
    }
}

/// JSON 美化(失败原样)
pub(super) fn pretty_json(s: &str) -> String {
    serde_json::from_str::<serde_json::Value>(s)
        .and_then(|v| serde_json::to_string_pretty(&v))
        .unwrap_or_else(|_| s.to_string())
}

/// 记录所属请求:message 优先 request_number;工具按 turn + Step N 归属
pub(super) fn owning_request<'a>(
    r: &TrajectoryRecord,
    requests: &'a [TrajectoryRequest],
) -> Option<&'a TrajectoryRequest> {
    if r.kind == "message"
        && let Some(n) = r.request_number
        && let Some(q) = requests.iter().find(|q| q.number == n)
    {
        return Some(q);
    }
    let step = r.group.strip_prefix("Step ")?.parse::<u64>().ok()?;
    requests
        .iter()
        .find(|q| q.turn == r.turn.unwrap_or(0) && q.step == step)
}
