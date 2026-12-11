//! ['Diff 与 Schema 页:行级 diff、diff 块、工具 schema']

use super::*;
/// Diff 行操作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DiffOp {
    Same,
    Add,
    Del,
}

/// 行级 diff(LCS;系统提示/工具目录均为百行内,DP 足够)
pub(super) fn line_diff(a: &[&str], b: &[&str]) -> Vec<(DiffOp, String)> {
    let (n, m) = (a.len(), b.len());
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            out.push((DiffOp::Same, a[i].to_string()));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push((DiffOp::Del, a[i].to_string()));
            i += 1;
        } else {
            out.push((DiffOp::Add, b[j].to_string()));
            j += 1;
        }
    }
    while i < n {
        out.push((DiffOp::Del, a[i].to_string()));
        i += 1;
    }
    while j < m {
        out.push((DiffOp::Add, b[j].to_string()));
        j += 1;
    }
    out
}

/// Diff 页:对照前一 SYSTEM 快照,分 System Prompt / Tools 两节
/// (行级 LCS;diff 行已在派生缓存算过,本函数只建 div)
pub(super) fn diff_body(r: &TrajectoryRecord, cached: Option<&InspectorBody>, cx: &App) -> Div {
    let mut col = div().v_flex().gap(px(8.));
    // 无前序快照(初始置顶)直接缺省占位
    if r.kind != "system" {
        return col.child(empty_text(t!("trajectory.na"), cx));
    }
    let (system, tools) = match cached {
        Some(InspectorBody::Diff { system, tools }) => (system.as_deref(), tools.as_deref()),
        _ => (None, None),
    };
    let mut has_diff = false;
    // System Prompt 节
    if let Some(rows) = system {
        has_diff = true;
        col = col
            .child(section(
                "sec-diff-system",
                t!("trajectory.tab_system_prompt"),
                cx,
            ))
            .child(diff_block("diff-system", rows, cx));
    }
    // Tools 节(目录 pretty 序列化后行 diff)
    if let Some(rows) = tools {
        has_diff = true;
        col = col
            .child(section("sec-diff-tools", t!("trajectory.tab_tools"), cx))
            .child(diff_block("diff-tools", rows, cx));
    }
    if !has_diff {
        col = col.child(empty_text(t!("trajectory.na"), cx));
    }
    col
}

/// diff 渲染块(加绿/删红/同灰;等宽 11px;行来自派生缓存)
pub(super) fn diff_block(
    id: &'static str,
    rows: &[(DiffOp, String)],
    cx: &App,
) -> impl IntoElement {
    div()
        .max_h(px(360.))
        .rounded(px(8.))
        .bg(theme::code(cx))
        .py(px(6.))
        .v_flex()
        .font_family("Menlo")
        .text_size(px(11.))
        .line_height(gpui_kit::relative(1.5))
        .children(rows.iter().map(|(op, line)| {
            let (prefix, color, bg) = match op {
                DiffOp::Add => (
                    "+ ",
                    theme::success(cx),
                    Rgba {
                        a: 0.10,
                        ..theme::success(cx)
                    },
                ),
                DiffOp::Del => (
                    "- ",
                    theme::danger(cx),
                    Rgba {
                        a: 0.10,
                        ..theme::danger(cx)
                    },
                ),
                DiffOp::Same => ("  ", theme::label_3(cx), theme::TRANSPARENT),
            };
            div()
                .flex()
                .px(px(8.))
                .bg(bg)
                .text_color(color)
                .child(format!("{prefix}{line}"))
        }))
        .overflow_y_scrollbar()
        // 同一 call-site 出 system/tools 两实例:wrapper key 沿用
        // 调用方的块 id 区分,否则滚动位串用
        .id((id, 1usize))
}

/// Schema 页(TOOL):name + description + Parameters(高亮)。
/// spec 解析/name/description 在派生缓存;树行每帧按展开集构建
pub(super) fn schema_body(
    store: &Entity<AppStore>,
    s: &Snap<'_>,
    r: &TrajectoryRecord,
    cached: Option<&InspectorBody>,
    cx: &App,
) -> Div {
    let Some(raw) = &r.schema_detail else {
        return div()
            .v_flex()
            .child(empty_text(t!("trajectory.schema_na"), cx));
    };
    let (name, description, parameters) = match cached {
        Some(InspectorBody::Schema {
            name,
            description,
            spec,
        }) => (
            Some(name.clone()),
            Some(description.clone()),
            spec_field(spec, "parameters").cloned(),
        ),
        _ => {
            // 缓存未就绪的过渡帧(或解析失败):现场解析
            let Ok(spec) = serde_json::from_str::<serde_json::Value>(raw) else {
                return div().v_flex().child(mono_block(
                    "mono-schema",
                    raw,
                    theme::label_3(cx),
                    cx,
                ));
            };
            (
                Some(spec_name(&spec)),
                Some(
                    spec_field(&spec, "description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                ),
                spec_field(&spec, "parameters").cloned(),
            )
        }
    };
    let name = name.unwrap_or_default();
    let description = description.unwrap_or_default();
    let mut col = div().v_flex().gap(px(6.));
    if !name.is_empty() {
        col = col.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(crate::kits::icons::tool_icon(&name))
                .child(
                    div()
                        .font_family("Menlo")
                        .text_size(px(13.))
                        .text_color(theme::label_2(cx))
                        .child(name),
                ),
        );
    }
    if !description.is_empty() {
        col = col.child(
            div()
                .text_size(px(12.))
                .text_color(theme::label_3(cx))
                .line_height(gpui_kit::relative(1.5))
                .child(description),
        );
    }
    match parameters {
        Some(p) if p.is_object() || p.is_array() => {
            col = col
                .child(section(
                    "sec-schema-params",
                    t!("trajectory.sec_parameters"),
                    cx,
                ))
                .child(json_tree_block(store, s, r.index, &p, theme::is_dark(cx)))
        }
        Some(p) => {
            let pretty = serde_json::to_string_pretty(&p).unwrap_or_default();
            col = col
                .child(section(
                    "sec-schema-params",
                    t!("trajectory.sec_parameters"),
                    cx,
                ))
                .child(code_block(
                    "mono-schema-params",
                    &pretty,
                    theme::label_3(cx),
                    cx,
                ))
        }
        None => col = col.child(empty_text(t!("trajectory.schema_na"), cx)),
    }
    col
}
