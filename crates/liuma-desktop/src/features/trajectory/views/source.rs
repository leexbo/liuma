//! ['Source / Preview / Tools 页:助手与上下文正文、来源块、系统提示词、工具目录']

use super::*;
/// 记录总时长 ms
pub(super) fn rec_total_ms(r: &TrajectoryRecord) -> Option<i64> {
    r.time_seconds.map(|s| (s * 1000.) as i64)
}

/// Source 标签(kind 特例 + 首字母大写兜底,en)
pub(super) fn message_source_label(source: &serde_json::Value) -> String {
    let kind = source["kind"].as_str().unwrap_or_default();
    match kind {
        "user" => t!("trajectory.source_user").into_owned(),
        "plugin" => match source["plugin"].as_str() {
            Some(p) if !p.is_empty() => t!("trajectory.source_plugin_named", name = p).into_owned(),
            _ => t!("trajectory.source_plugin").into_owned(),
        },
        "goal" => match source["round"].as_u64() {
            Some(round) if round > 0 => {
                t!("trajectory.source_goal_round", round = round).into_owned()
            }
            _ => t!("trajectory.source_goal").into_owned(),
        },
        "" => t!("trajectory.source_unknown").into_owned(),
        // 兜底 = 宿主 kind 原文首字母大写(线上数据逐字,不进文案文件)
        other => format!("{}{}", other[..1].to_uppercase(), &other[1..]),
    }
}

// ── ASSISTANT(message)详情(Summary / Preview / Raw)──

/// 工具调用行(单行形态:扳手 + name + 空格 + args 同行截断——
/// args 取 text 的紧凑段,payload 是 pretty 多行 JSON 不可用;
/// 12px Menlo,名称 LABEL_2 / 参数 LABEL_3。点击跳工具记录)
pub(super) fn assistant_tool_call_row(
    store: &Entity<AppStore>,
    call: &TrajectoryRecord,
    cx: &App,
) -> impl IntoElement {
    let (name, args) = match call.text.split_once(' ') {
        Some((n, a)) => (n, a),
        None => (call.text.as_str(), ""),
    };
    let s2 = store.clone();
    let ix = call.index;
    div()
        .id(("assistant-call", ix))
        .flex()
        .items_center()
        .gap(px(5.))
        .min_w(px(0.))
        .py(px(1.))
        .cursor_pointer()
        .hover(|st| st.opacity(0.8))
        .child(fixed(LiumaIcon::Wrench, 12.))
        .child(
            div()
                .flex_shrink_0()
                .font_family("Menlo")
                .text_size(px(12.))
                .text_color(theme::label_2(cx))
                .child(name.to_string()),
        )
        .child(
            div()
                .min_w(px(0.))
                .font_family("Menlo")
                .text_size(px(12.))
                .text_color(theme::label_3(cx))
                .truncate()
                .child(args.to_string()),
        )
        .on_click(move |_, _, cx| {
            s2.update(cx, |st, cx| st.select_trajectory_record(ix, cx));
        })
        .debug_selector(move || format!("assistant-call-{ix}"))
}

/// Preview 页(Summary 小节同款):Thinking 折叠(默认收)+ 正文
/// markdown + 工具调用行
pub(super) fn assistant_preview_body(
    store: &Entity<AppStore>,
    s: &Snap<'_>,
    r: &TrajectoryRecord,
    cx: &App,
) -> Div {
    let mut col = div()
        .debug_selector(move || format!("traj-preview-{}", r.index))
        .v_flex();
    if let Some(t) = &r.thinking_detail {
        let open = s.raw_thinking;
        let s2 = store.clone();
        let t2 = t.clone();
        col = col.child(
            div()
                .id("assistant-preview-thinking")
                .v_flex()
                .border_l_2()
                .border_color(theme::border(cx))
                .pl(px(10.))
                .child(
                    div()
                        .id("assistant-preview-thinking-toggle")
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme::label_2(cx))
                        .child(t!("trajectory.thinking"))
                        .child(fixed(
                            if open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            },
                            12.,
                        ))
                        .on_click(move |_, _, cx| {
                            s2.update(cx, |st, cx| st.toggle_inspector_thinking(cx));
                        }),
                )
                .when(open, move |el| {
                    el.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::label_2(cx))
                            .line_height(gpui_kit::relative(1.5))
                            .child(t2.clone()),
                    )
                }),
        );
    }
    if let Some(o) = &r.output_detail {
        col = col.child(div().mt(px(6.)).child(crate::kits::markdown_tv::tv_static(
            gpui_kit::SharedString::from(format!("traj-preview-{}", r.index)),
            o,
            cx,
        )));
    }
    if r.output_detail.is_none() && r.thinking_detail.is_none() {
        col = col.child(empty_text(t!("trajectory.no_content"), cx));
    }
    for c in s
        .index
        .map(|i| i.step_tool_calls(&s.view.records, r).collect::<Vec<_>>())
        .unwrap_or_default()
    {
        col = col.child(assistant_tool_call_row(store, c, cx));
    }
    col
}

/// Raw 块头(「Block #N type」;tool-call 带 › 跳工具记录)
pub(super) fn source_block_header(
    store: &Entity<AppStore>,
    n: usize,
    kind: &'static str,
    jump: Option<u64>,
    cx: &App,
) -> gpui_kit::AnyElement {
    let label = t!("trajectory.block_label", n = n, kind = kind).to_string();
    match jump {
        Some(ix) => {
            let s2 = store.clone();
            div()
                .id(("block-jump", ix))
                .flex()
                .items_center()
                .gap(px(2.))
                .cursor_pointer()
                .hover(|st| st.opacity(0.8))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme::caption(cx))
                        .child(label),
                )
                .child(fixed(IconName::ChevronRight, 12.))
                .on_click(move |_, _, cx| {
                    s2.update(cx, |st, cx| st.select_trajectory_record(ix, cx));
                })
                .debug_selector(move || format!("block-jump-{ix}"))
                .into_any_element()
        }
        None => div()
            .text_size(px(11.))
            .text_color(theme::caption(cx))
            .child(label)
            .into_any_element(),
    }
}

/// Raw 页块形态:thinking / text / tool-call 按模型
/// 输出序连续编号;块序 = reasoning → 正文 → 同步工具调用
pub(super) fn assistant_source_blocks(
    store: &Entity<AppStore>,
    s: &Snap<'_>,
    r: &TrajectoryRecord,
    cx: &App,
) -> Div {
    let mut col = div().v_flex().gap(px(6.));
    let mut n = 0usize;
    if let Some(t) = &r.thinking_detail {
        n += 1;
        col = col
            .child(source_block_header(store, n, "thinking", None, cx))
            .child(mono_block(("mono-block", n), t, theme::label(cx), cx));
    }
    if let Some(o) = &r.output_detail {
        n += 1;
        col = col
            .child(source_block_header(store, n, "text", None, cx))
            .child(mono_block(("mono-block", n), o, theme::label(cx), cx));
    }
    if n == 0 {
        n += 1;
        col = col
            .child(source_block_header(store, n, "text", None, cx))
            .child(mono_block(("mono-block", n), &r.text, theme::label(cx), cx));
    }
    for c in s
        .index
        .map(|i| i.step_tool_calls(&s.view.records, r).collect::<Vec<_>>())
        .unwrap_or_default()
    {
        n += 1;
        col = col
            .child(source_block_header(
                store,
                n,
                "tool-call",
                Some(c.index),
                cx,
            ))
            .child(mono_block(
                ("mono-block", n),
                c.payload.as_deref().unwrap_or_default(),
                theme::label(cx),
                cx,
            ));
    }
    col
}

/// Summary 的注入文本预览 + Preview tab(markdown 渲染;
/// Summary 内为 preview 紧凑形)
pub(super) fn context_markdown_body(r: &TrajectoryRecord, key: &str, cx: &App) -> Div {
    let mut col = div().v_flex();
    match r.payload.as_deref() {
        Some(text) if !text.is_empty() => {
            col = col.child(crate::kits::markdown_tv::tv_static(
                key.to_string(),
                text,
                cx,
            ));
        }
        _ => col = col.child(empty_text(t!("trajectory.no_content"), cx)),
    }
    col
}

/// Preview tab(完整渲染)
pub(super) fn preview_tab_body(r: &TrajectoryRecord, cx: &App) -> Div {
    let key = format!("traj-preview-{}", r.index);
    let mut col = div().debug_selector(move || key.clone()).v_flex();
    match r.payload.as_deref() {
        Some(text) if !text.is_empty() => {
            col = col.child(crate::kits::markdown_tv::tv_static(
                gpui_kit::SharedString::from(format!("traj-preview-{}", r.index)),
                text,
                cx,
            ));
        }
        _ => col = col.child(empty_text(t!("trajectory.no_content"), cx)),
    }
    col
}

/// Raw tab 的块形态(text 块 = 「Block #1 text」头 + 原文)
pub(super) fn context_source_block(r: &TrajectoryRecord, cx: &App) -> Div {
    let mut col = div().v_flex();
    let Some(text) = r.payload.as_deref() else {
        return col.child(empty_text(t!("trajectory.no_content"), cx));
    };
    col = col
        .child(
            div()
                .text_size(px(11.))
                .text_color(theme::caption(cx))
                .pb(px(4.))
                .child(t!("trajectory.block_1_text").to_string()),
        )
        .child(mono_block("mono-context-raw", text, theme::label(cx), cx));
    col
}

/// Source tab(染色对象数据:以「Message JSON」标签 + 高亮块呈现)
pub(super) fn source_tab_body(
    r: &TrajectoryRecord,
    cached: Option<&InspectorBody>,
    cx: &App,
) -> Div {
    let mut col = div().v_flex();
    let Some(source) = &r.source else {
        return col.child(empty_text(t!("trajectory.source_not_recorded"), cx));
    };
    // pretty 已在派生缓存算过;兜底分支仅在缓存未就绪的过渡帧走到
    let fallback = serde_json::to_string_pretty(source).unwrap_or_default();
    let pretty = match cached {
        Some(InspectorBody::Source(p)) => p.as_str(),
        _ => fallback.as_str(),
    };
    col = col
        .child(
            div()
                .text_size(px(11.))
                .text_color(theme::caption(cx))
                .pb(px(4.))
                .child(t!("trajectory.message_json")),
        )
        .child(div().child(json_block("mono-context-source", pretty, cx).into_any_element()));
    col
}

// ── SYSTEM 详情(System Prompt / Tools / Diff)与 TOOL Schema ────

/// System Prompt 页:头部复制钮 + Markdown 渲染(空则缺省文案)。
/// 复制钮 = 正文拖选在 workspace 环境组合下失效时的可靠出路
pub(super) fn system_body(store: &Entity<AppStore>, r: &TrajectoryRecord, cx: &App) -> Div {
    let mut col = div().v_flex();
    match &r.system_prompt {
        Some(p) if !p.is_empty() => {
            let copied = store.read(cx).trajectory.copied_prompt == Some(r.index);
            let s2 = store.clone();
            let (ix, text) = (r.index, p.clone());
            col = col
                .child(
                    div().flex().justify_end().pb(px(4.)).child(
                        div()
                            .id(("sys-copy", r.index as usize))
                            .flex()
                            .size(px(22.))
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_color(theme::caption(cx))
                            .hover(|st| st.bg(theme::layer(cx)).text_color(theme::label_2(cx)))
                            .child(if copied {
                                fixed(IconName::Check, 13.)
                                    .text_color(theme::brand(cx))
                                    .into_any_element()
                            } else {
                                fixed(IconName::Copy, 13.).into_any_element()
                            })
                            .debug_selector(move || "traj-sys-copy".to_string())
                            .on_click(move |_, _, cx| {
                                s2.update(cx, |st, cx| st.copy_inspector_text(ix, &text, cx));
                            }),
                    ),
                )
                .child(div().debug_selector(|| "traj-sys-body".to_string()).child(
                    crate::kits::markdown_tv::tv_static(format!("traj-sys-{}", r.index), p, cx),
                ));
        }
        _ => col = col.child(empty_text(t!("trajectory.no_system_prompt"), cx)),
    }
    col
}

/// 工具 spec 取字段(OpenAI function 包裹优先,扁平兜底;非 null 即在场)
pub(super) fn spec_field<'a>(t: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    let v = &t["function"][key];
    if !v.is_null() {
        return Some(v);
    }
    let v = &t[key];
    (!v.is_null()).then_some(v)
}

/// spec 名(目录卡标识 / schema 头)
pub(super) fn spec_name(t: &serde_json::Value) -> String {
    spec_field(t, "name").and_then(|v| v.as_str()).map_or_else(
        || t!("trajectory.unnamed_tool").into_owned(),
        str::to_string,
    )
}

/// Tools 页:工具目录(扁平行 + 底部分隔线;折叠行 =
/// chevron + 图标 + mono 名称 + 内联灰描述单行截断;展开 = 完整描述 +
/// 参数 JSON)。行数据(name/description/参数 pretty+token)全部来自
/// 派生缓存——本函数每帧只建 div,零序列化/分词
pub(super) fn tools_body(
    store: &Entity<AppStore>,
    s: &Snap<'_>,
    r: &TrajectoryRecord,
    cached: Option<&InspectorBody>,
    cx: &App,
) -> Div {
    let mut col = div().v_flex();
    if r.tools_catalog.as_ref().is_none_or(|c| c.is_empty()) {
        return col.child(empty_text(t!("trajectory.no_tools"), cx));
    }
    let rows = match cached {
        Some(InspectorBody::Tools(rows)) => rows,
        // 缓存未就绪的过渡帧:按需现场派生(不常态发生)
        _ => &tools_rows(r, &s.expanded_tools).unwrap_or_default(),
    };
    for (ti, tr) in rows.iter().enumerate() {
        let open = s.expanded_tools.contains(&tr.name);
        let s2 = store.clone();
        let toggle_name = tr.name.clone();
        // 折叠行:12px chevron 列 + 12px 图标列 + 名称 + 弹性宽描述
        // (单行截断);min-h 30,padding 4/12
        let header = div()
            .flex()
            .items_center()
            .min_h(px(30.))
            .px(px(12.))
            .py(px(4.))
            .gap(px(5.))
            .hover(|st| st.bg(theme::dock(cx)))
            .child(fixed(
                if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
                12.,
            ))
            .child(crate::kits::icons::tool_icon(&tr.name))
            .child(
                div()
                    .font_family("Menlo")
                    .text_size(px(12.))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(theme::label(cx))
                    .child(tr.name.clone()),
            )
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(theme::label_3(cx))
                    .truncate()
                    .child(tr.description.clone()),
            );
        // 条目:行 + 展开体,底部分隔线;
        // 点击只绑折叠行——展开体内点击不收起
        let mut item = div()
            .v_flex()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme::border(cx))
            .child(
                div()
                    .id(("inspector-tool", ti))
                    .cursor_pointer()
                    .child(header)
                    .on_click(move |_, _, cx| {
                        s2.update(cx, |st, cx| st.toggle_inspector_tool(&toggle_name, cx));
                    }),
            );
        // 展开体(左缩进 29px,对齐名称列)
        if open {
            if !tr.description.is_empty() {
                item = item.child(
                    div()
                        .pl(px(29.))
                        .pt(px(6.))
                        .pb(px(4.))
                        .pr(px(14.))
                        .text_size(px(12.))
                        .text_color(theme::label_2(cx))
                        .line_height(gpui_kit::relative(1.5))
                        .child(tr.description.clone()),
                );
            }
            if tr.has_params
                && let Some(tokens) = &tr.params_tokens
            {
                item = item.child(
                    div()
                        .v_flex()
                        .pl(px(29.))
                        .pb(px(8.))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme::caption(cx))
                                .mb(px(4.))
                                .child(
                                    t!("trajectory.named_parameters_json", name = tr.name)
                                        .to_string(),
                                ),
                        )
                        .child(div().pr(px(6.)).child(
                            json_block_tokens("mono-tool-params", tokens, cx).into_any_element(),
                        )),
                );
            }
        }
        col = col.child(item);
    }
    col
}
