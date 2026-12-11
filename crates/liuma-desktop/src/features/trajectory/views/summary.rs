//! ['Summary 标签页:按记录类型分流的正文块(预览 / 载荷 / 结果 / 计时 / 用量)']

use super::*;
/// Summary tab(记录):
/// Hierarchy 跳转 → Status(工具含 Pending)→ Tokens/Duration →
/// Payload/Result 预览 → Request Timing / Timing 小节
pub(super) fn summary_body(
    store: &Entity<AppStore>,
    s: &Snap<'_>,
    r: &TrajectoryRecord,
    cx: &App,
) -> Div {
    let requests = &s.view.requests;
    let req = owning_request(r, requests);
    let mut col = div().v_flex().gap(px(2.));

    // CONTEXT:Source › / Status / Duration + Preview 小节;
    // Preview › 跳渲染页
    if r.kind == "context" {
        if let Some(source) = &r.source {
            let s2 = store.clone();
            col = col.child(dl_row(
                t!("trajectory.row_source"),
                nav_link("goto-source", message_source_label(source), cx).on_click(
                    move |_, _, cx| {
                        s2.update(cx, |st, cx| st.set_inspector_tab("source", cx));
                    },
                ),
                cx,
            ));
        }
        col = col.child(dl_row(
            t!("trajectory.row_status"),
            t!("trajectory.status_completed"),
            cx,
        ));
        col = col.child(dl_row(
            t!("trajectory.row_duration"),
            fmt_ms(rec_total_ms(r).unwrap_or(0)),
            cx,
        ));
        let s2 = store.clone();
        col = col
            .child(
                section("sec-preview", t!("trajectory.tab_preview"), cx).on_click(
                    move |_, _, cx| {
                        s2.update(cx, |st, cx| st.set_inspector_tab("preview", cx));
                    },
                ),
            )
            .child(context_markdown_body(
                r,
                &format!("traj-ctx-prev-{}", r.index),
                cx,
            ));
        return col;
    }

    // Hierarchy:Request #N(所属请求)+ Assistant Message(工具发起消息;
    // 无子工具调用数据,不渲染嵌套链接)
    let parent = if r.kind == "tool" {
        s.index.and_then(|i| i.parent_message(&s.view.records, r))
    } else {
        None
    };
    if req.is_some() || parent.is_some() {
        let mut dd = div().v_flex().gap(px(2.));
        if let Some(q) = req {
            let s2 = store.clone();
            let n = q.number;
            dd = dd.child(
                nav_link("goto-request", t!("trajectory.request_n", n = n), cx).on_click(
                    move |_, _, cx| {
                        s2.update(cx, |st, cx| st.select_trajectory_request(n, cx));
                    },
                ),
            );
        }
        if let Some(p) = parent {
            let s2 = store.clone();
            let ix = p.index;
            dd = dd.child(
                nav_link("goto-message", t!("trajectory.nav_assistant_message"), cx).on_click(
                    move |_, _, cx| {
                        s2.update(cx, |st, cx| st.select_trajectory_record(ix, cx));
                    },
                ),
            );
        }
        // 列名:所属请求在场 = 来源,否则 层级
        let dt = if req.is_some() {
            t!("trajectory.row_source")
        } else {
            t!("trajectory.row_hierarchy")
        };
        col = col.child(dl_row(dt, dd.into_any_element(), cx));
    }

    // Status(message:Failed 红 / Completed)
    if r.kind == "message" {
        let (label, color) = if r.is_error {
            (t!("trajectory.status_failed"), Some(theme::danger(cx)))
        } else {
            (t!("trajectory.status_completed"), None)
        };
        col = col.child(dl_row(
            t!("trajectory.row_status"),
            div()
                .when_some(color, |el, c| el.text_color(c))
                .child(label),
            cx,
        ));
    }

    // Preview 小节(message 首节,内容 = rendered
    // preview 形态:Thinking 折叠 + 正文 + 工具调用行)
    if r.kind == "message" {
        let s2 = store.clone();
        col = col
            .child(
                section("sec-preview", t!("trajectory.tab_preview"), cx).on_click(
                    move |_, _, cx| {
                        s2.update(cx, |st, cx| st.set_inspector_tab("preview", cx));
                    },
                ),
            )
            .child(assistant_preview_body(store, s, r, cx));
    }

    // Status(Failed 红 / Pending 无结果 / Completed)
    if r.kind == "tool" {
        let (label, color) = if r.is_error {
            (t!("trajectory.status_failed"), Some(theme::danger(cx)))
        } else if r.result.is_none() {
            (t!("trajectory.status_pending"), Some(theme::warning(cx)))
        } else {
            (t!("trajectory.status_completed"), None)
        };
        col = col.child(dl_row(
            t!("trajectory.row_status"),
            div()
                .when_some(color, |el, c| el.text_color(c))
                .child(label),
            cx,
        ));
    }

    // Tokens(message)
    if r.kind == "message" && r.output.is_some() {
        let out = r.output.unwrap_or(0);
        let think = r.think.unwrap_or(0);
        col = col
            .child(dl_row(
                t!("trajectory.row_tokens"),
                format!("{} tok", fmt_tok(out)),
                cx,
            ))
            .child(dl_row(t!("trajectory.row_reasoning"), fmt_tok(think), cx))
            .child(dl_row(
                t!("trajectory.row_content"),
                fmt_tok(out.saturating_sub(think)),
                cx,
            ));
    }
    // Duration(user)
    if r.kind == "user"
        && let Some(sec) = r.time_seconds
    {
        col = col.child(dl_row(
            t!("trajectory.row_duration"),
            fmt_ms((sec * 1000.) as i64),
            cx,
        ));
    }

    // Payload / Result / Schema 小节(非 markdown 记录专属——
    // 工具恒渲染,缺席显示缺省文案;message 走 Preview/Raw 不进这里,
    // 否则跳转会落进 tab 集不存在的孤页)
    if r.kind != "message" && (r.kind == "tool" || r.payload.is_some()) {
        let s2 = store.clone();
        col = col
            .child(
                section("sec-payload", t!("trajectory.tab_payload"), cx).on_click(
                    move |_, _, cx| {
                        s2.update(cx, |st, cx| st.set_inspector_tab("payload", cx));
                    },
                ),
            )
            .child(preview_block(store, s, r, "payload", cx));
    }
    if r.kind != "message" && (r.kind == "tool" || r.result.is_some() || r.output_detail.is_some())
    {
        let s2 = store.clone();
        col = col
            .child(
                section("sec-result", t!("trajectory.tab_result"), cx).on_click(move |_, _, cx| {
                    s2.update(cx, |st, cx| st.set_inspector_tab("result", cx));
                }),
            )
            .child(preview_block(store, s, r, "result", cx));
    }
    if r.kind == "tool" {
        let s2 = store.clone();
        col = col
            .child(
                section("sec-schema", t!("trajectory.tab_schema"), cx).on_click(move |_, _, cx| {
                    s2.update(cx, |st, cx| st.set_inspector_tab("schema", cx));
                }),
            )
            .child(preview_block(store, s, r, "schema", cx));
    }

    let total = rec_total_ms(r);

    // Request Timing 小节(所属请求存在;标题点击 → 请求检查器 Timing;
    // 内容 = 本记录计时:助手含生成指标,工具为 Started/Duration)
    if let Some(q) = req {
        let s2 = store.clone();
        let n = q.number;
        let timing_rows: Vec<Div> = if r.kind == "message" {
            let generation = match (r.ttft_ms, total) {
                (Some(t), Some(ms)) if ms > t => fmt_ms(ms - t),
                _ => "—".into(),
            };
            let throughput = match (r.output, total) {
                (Some(tok), Some(ms)) if ms > 0 => {
                    format!("{:.1} tok/s", tok as f64 / (ms as f64 / 1000.))
                }
                _ => "—".into(),
            };
            vec![
                dl_row(
                    t!("trajectory.row_started"),
                    r.started_at.map(fmt_clock).unwrap_or_else(|| "—".into()),
                    cx,
                ),
                dl_row(t!("trajectory.row_total"), fmt_ms(q.duration_ms), cx),
                dl_row(
                    "TTFT",
                    r.ttft_ms.map(fmt_ms).unwrap_or_else(|| "—".into()),
                    cx,
                ),
                dl_row(t!("trajectory.row_generation"), generation, cx),
                dl_row(t!("trajectory.row_throughput"), throughput, cx),
                dl_row(
                    t!("trajectory.tab_timing"),
                    timing_source(total.is_some()),
                    cx,
                ),
            ]
        } else {
            vec![
                dl_row(
                    t!("trajectory.row_started"),
                    r.started_at.map(fmt_clock).unwrap_or_else(|| "—".into()),
                    cx,
                ),
                dl_row(
                    t!("trajectory.row_duration"),
                    total.map(fmt_ms).unwrap_or_else(|| "—".into()),
                    cx,
                ),
                dl_row(
                    t!("trajectory.tab_timing"),
                    timing_source(total.is_some()),
                    cx,
                ),
            ]
        };
        col = col
            .child(
                section("sec-req-timing", t!("trajectory.sec_request_timing"), cx).on_click(
                    move |_, _, cx| {
                        s2.update(cx, |st, cx| {
                            st.select_trajectory_request(n, cx);
                            st.set_inspector_tab("timing", cx);
                        });
                    },
                ),
            )
            .children(timing_rows);
    }

    // Timing 小节(工具;三行:Started / Duration / Timing source)
    if r.kind == "tool" {
        let s2 = store.clone();
        let timing_sec =
            section("sec-timing", t!("trajectory.tab_timing"), cx).on_click(move |_, _, cx| {
                s2.update(cx, |st, cx| st.set_inspector_tab("timing", cx));
            });
        col = col
            .child(timing_sec)
            .child(dl_row(
                t!("trajectory.row_started"),
                r.started_at.map(fmt_clock).unwrap_or_else(|| "—".into()),
                cx,
            ))
            .child(dl_row(
                t!("trajectory.row_duration"),
                total.map(fmt_ms).unwrap_or_else(|| "—".into()),
                cx,
            ))
            .child(dl_row(
                t!("trajectory.row_timing_source"),
                timing_source(total.is_some()),
                cx,
            ));
    }
    col
}

/// 预览块(全文内部滚;标题 `>` 负责跳转,预览本身不抢点击)。
/// 缺席显示缺省文案(No payload / No result / Schema unavailable);
/// JSON 容器内容走 JsonTree 紧凑形态
pub(super) fn preview_block(
    store: &Entity<AppStore>,
    s: &Snap<'_>,
    r: &TrajectoryRecord,
    tab: &'static str,
    cx: &App,
) -> gpui_kit::AnyElement {
    let missing = match tab {
        "payload" => t!("trajectory.no_payload"),
        "result" => t!("trajectory.no_result"),
        _ => t!("trajectory.schema_na"),
    };
    let text = match tab {
        // SYSTEM:快照在场时预览真实 prompt 头部(字符数行只是信封摘要)
        "payload" if r.kind == "system" => r
            .system_prompt
            .clone()
            .or_else(|| r.payload.clone())
            .unwrap_or_default(),
        "payload" => r.payload.clone().unwrap_or_default(),
        "result" => r
            .output_detail
            .clone()
            .or_else(|| r.result.clone())
            .unwrap_or_default(),
        _ => r.schema_detail.clone().unwrap_or_default(),
    };
    // Schema 小节:工具名 + 描述 + Parameters 树
    if tab == "schema"
        && let Some(spec) = serde_json::from_str::<serde_json::Value>(&text).ok()
        && spec.is_object()
    {
        let name = spec_name(&spec);
        let description = spec_field(&spec, "description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if let Some(params) = spec_field(&spec, "parameters") {
            let mut col = div().v_flex();
            if !name.is_empty() {
                col = col.child(
                    div()
                        .text_size(px(12.))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme::label(cx))
                        .child(name),
                );
            }
            if !description.is_empty() {
                col = col.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::label_2(cx))
                        .line_height(gpui_kit::relative(1.5))
                        .child(description),
                );
            }
            col = col
                .child(
                    div()
                        .mt(px(4.))
                        .text_size(px(11.))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme::caption(cx))
                        .child(t!("trajectory.sec_parameters")),
                )
                .child(json_tree_block(
                    store,
                    s,
                    r.index,
                    params,
                    theme::is_dark(cx),
                ));
            return div()
                .max_h(px(96.))
                .overflow_y_scrollbar()
                // 同 call-site 多实例:wrapper key 须独立,否则滚动位串用
                .id(("sec-tree-scroll", r.index))
                .child(col)
                .into_any_element();
        }
    }
    let shown = if text.is_empty() {
        missing.to_string()
    } else {
        text
    };
    let s2 = store.clone();
    div()
        .id((tab, 1usize))
        .max_h(px(96.))
        .rounded(px(8.))
        .bg(theme::code(cx))
        .p(px(10.))
        .text_size(px(12.))
        .text_color(theme::label_3(cx))
        .font_family("Menlo")
        .line_height(gpui_kit::relative(1.55))
        .child(shown)
        .on_click(move |_, _, cx| {
            s2.update(cx, |st, cx| st.set_inspector_tab(tab, cx));
        })
        .overflow_y_scrollbar()
        // wrapper key 按 tab 区分(payload/result/schema 共用本 call-site)
        .id((tab, 2usize))
        .into_any_element()
}

/// Payload tab(JSON 容器 → JsonTree;否则原文等宽)
pub(super) fn payload_body(
    store: &Entity<AppStore>,
    s: &Snap<'_>,
    r: &TrajectoryRecord,
    cx: &App,
) -> Div {
    match &r.payload {
        None => div().child(empty_text(t!("trajectory.no_payload"), cx)),
        Some(p) => match serde_json::from_str::<serde_json::Value>(p) {
            Ok(v) if v.is_object() || v.is_array() => {
                div().child(json_tree_block(store, s, r.index, &v, theme::is_dark(cx)))
            }
            _ => div().child(code_block(
                "mono-payload",
                &pretty_json(p),
                theme::label_3(cx),
                cx,
            )),
        },
    }
}

/// Result tab(错误全套红;JSON 容器 → JsonTree)
pub(super) fn result_body(
    store: &Entity<AppStore>,
    s: &Snap<'_>,
    r: &TrajectoryRecord,
    cx: &App,
) -> Div {
    let color = if r.is_error {
        theme::danger(cx)
    } else {
        theme::label_3(cx)
    };
    let text = match (&r.output_detail, &r.result) {
        (None, None) => {
            return div().child(empty_text(t!("trajectory.no_result"), cx));
        }
        (Some(d), _) => d,
        (None, Some(s)) => s,
    };
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(v) if v.is_object() || v.is_array() => {
            div().child(json_tree_block(store, s, r.index, &v, theme::is_dark(cx)))
        }
        _ => div().child(code_block("mono-result", text, color, cx)),
    }
}

/// Raw tab(ASSISTANT:Thinking 折叠 + 输出全文)
pub(super) fn raw_body(
    store: &Entity<AppStore>,
    s: &Snap<'_>,
    r: &TrajectoryRecord,
    cx: &App,
) -> Div {
    let mut col = div().v_flex().gap(px(8.));
    // CONTEXT:注入文本为单 text 块,「Block #1 text」头 + 等宽原文
    if r.kind == "context" {
        return col.child(context_source_block(r, cx));
    }
    // MESSAGE:thinking/text/tool-call 连续编号
    if r.kind == "message" {
        return assistant_source_blocks(store, s, r, cx);
    }
    if let Some(t) = &r.thinking_detail {
        let open = s.raw_thinking;
        let s2 = store.clone();
        let t2 = t.clone();
        col = col.child(
            div()
                .id("inspector-thinking")
                .v_flex()
                .gap(px(4.))
                .border_l_2()
                .border_color(theme::border(cx))
                .pl(px(10.))
                .child(
                    div()
                        .id("inspector-thinking-toggle")
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(theme::caption(cx))
                        .hover(|st| st.text_color(theme::label_3(cx)))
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
                            .text_color(theme::label_3(cx))
                            .line_height(gpui_kit::relative(1.55))
                            .child(t2.clone()),
                    )
                }),
        );
    }
    match &r.output_detail {
        Some(o) => col = col.child(mono_block("mono-raw", o, theme::label_3(cx), cx)),
        None => col = col.child(empty_text(t!("trajectory.na"), cx)),
    }
    col
}

/// Timing tab(记录)
pub(super) fn timing_body(r: &TrajectoryRecord, cx: &App) -> Div {
    let total = rec_total_ms(r);
    let mut col = div().v_flex().gap(px(2.));
    col = col.child(dl_row(
        t!("trajectory.row_started"),
        r.started_at.map(fmt_clock).unwrap_or_else(|| "—".into()),
        cx,
    ));
    col = col.child(dl_row(
        t!("trajectory.row_duration"),
        total.map(fmt_ms).unwrap_or_else(|| "—".into()),
        cx,
    ));
    if r.kind == "message" {
        col = col.child(dl_row(
            "TTFT",
            r.ttft_ms.map(fmt_ms).unwrap_or_else(|| "—".into()),
            cx,
        ));
        col = col.child(dl_row(
            t!("trajectory.row_generation"),
            match (r.ttft_ms, total) {
                (Some(t), Some(ms)) if ms > t => fmt_ms(ms - t),
                _ => "—".into(),
            },
            cx,
        ));
    }
    col.child(dl_row(
        t!("trajectory.tab_timing"),
        timing_source(total.is_some()),
        cx,
    ))
}

/// Summary tab(请求):Status/Provider/Model/Tool calls/
/// …/Result 跳转行——链到该请求产出的助手消息或压缩记录)
pub(super) fn request_summary_body(
    store: &Entity<AppStore>,
    s: &Snap<'_>,
    q: &TrajectoryRequest,
    cx: &App,
) -> Div {
    let mut col = div().v_flex().gap(px(2.));
    col = col.child(dl_row(
        t!("trajectory.row_status"),
        if q.status == "error" {
            div()
                .text_color(theme::danger(cx))
                .child(t!("trajectory.status_failed"))
        } else {
            div().child(t!("trajectory.status_complete"))
        },
        cx,
    ));
    col = col.child(dl_row(
        t!("trajectory.row_provider"),
        q.provider.clone(),
        cx,
    ));
    col = col.child(dl_row(t!("trajectory.row_model"), q.model.clone(), cx));
    col = col.child(dl_row(
        t!("trajectory.row_tool_calls"),
        fmt_tok(q.tool_calls),
        cx,
    ));
    if let Some(e) = &q.reasoning_effort {
        col = col.child(dl_row(t!("trajectory.row_reasoning"), e.clone(), cx));
    }
    col = col.child(dl_row(
        t!("trajectory.row_started"),
        fmt_clock(q.started_at),
        cx,
    ));
    // Result:该请求产出的记录(message/compacted),`>` 跳转其 Summary
    if let Some(res) = s.view.records.iter().find(|r| {
        r.request_number == Some(q.number) && matches!(r.kind.as_str(), "message" | "compacted")
    }) {
        let label = if res.kind == "compacted" {
            t!("trajectory.request_result_compacted")
        } else {
            t!("trajectory.request_result_assistant")
        };
        let s2 = store.clone();
        let ix = res.index;
        col = col.child(dl_row(
            t!("trajectory.row_result"),
            nav_link("goto-req-result", label, cx).on_click(move |_, _, cx| {
                s2.update(cx, |st, cx| st.select_trajectory_record(ix, cx));
            }),
            cx,
        ));
    }
    col
}

/// Usage tab(请求:This request / Session cumulative 两组五桶)
pub(super) fn usage_body(q: &TrajectoryRequest, cx: &App) -> Div {
    let mut col = div().v_flex().gap(px(2.));
    match &q.usage {
        None => col = col.child(empty_text(t!("trajectory.usage_na"), cx)),
        Some(u) => col = col.child(usage_group(t!("trajectory.usage_this"), u, cx)),
    }
    col.child(section(
        "sec-cumulative",
        t!("trajectory.usage_cumulative"),
        cx,
    ))
    .child(usage_group("", &q.cumulative, cx))
}

/// 用量组(Input/Cached/Other/Output/Reasoning/Content)
pub(super) fn usage_group(
    title: impl Into<gpui_kit::SharedString>,
    u: &TrajectoryUsage,
    cx: &App,
) -> Div {
    let title = title.into();
    div()
        .v_flex()
        .when(!title.is_empty(), |el| {
            el.child(
                div()
                    .mb(px(2.))
                    .text_size(px(11.))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(theme::caption(cx))
                    .child(title.to_string()),
            )
        })
        .child(dl_row(
            t!("trajectory.legend_input"),
            format!("{} tok", fmt_tok(u.input)),
            cx,
        ))
        .child(dl_row(t!("trajectory.row_cached"), fmt_tok(u.cached), cx))
        .child(dl_row(
            t!("trajectory.row_kind_other"),
            fmt_tok(u.other),
            cx,
        ))
        .child(dl_row(
            t!("trajectory.row_output"),
            format!("{} tok", fmt_tok(u.output)),
            cx,
        ))
        .child(dl_row(
            t!("trajectory.row_reasoning"),
            fmt_tok(u.reasoning),
            cx,
        ))
        .child(dl_row(
            t!("trajectory.row_content"),
            fmt_tok(u.content()),
            cx,
        ))
}

/// Timing tab(请求)
pub(super) fn request_timing_body(q: &TrajectoryRequest, cx: &App) -> Div {
    div()
        .v_flex()
        .gap(px(2.))
        .child(dl_row(
            t!("trajectory.row_started"),
            fmt_clock(q.started_at),
            cx,
        ))
        .child(dl_row(
            t!("trajectory.row_completed"),
            if q.completed_at > 0 {
                fmt_clock(q.completed_at)
            } else {
                "—".into()
            },
            cx,
        ))
        .child(dl_row(
            t!("trajectory.row_total"),
            fmt_ms(q.duration_ms),
            cx,
        ))
        .child(dl_row(
            "TTFT",
            q.ttft_ms.map(fmt_ms).unwrap_or_else(|| "—".into()),
            cx,
        ))
}

/// 缺失文案
pub(super) fn empty_text(text: impl Into<gpui_kit::SharedString>, cx: &App) -> Div {
    let text = text.into();
    div()
        .py(px(14.))
        .text_size(px(12.))
        .text_color(theme::label_3(cx))
        .child(text.to_string())
}
