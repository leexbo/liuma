//! ['检查器面板:标签页表、面板骨架、dl 行 / 节 / 导航链接 / 等宽块']

use super::*;
// ── 检查器──────────────────────────────────

/// 检查器标签页集合(按数据在场裁剪;diff_available = 更新记录且
/// 前一 SYSTEM 快照在场)
pub(super) fn inspector_tabs_for(
    rec: Option<&TrajectoryRecord>,
    diff_available: bool,
) -> Vec<&'static str> {
    let Some(r) = rec else {
        return vec!["summary", "usage", "timing"]; // 请求
    };
    match r.kind.as_str() {
        "tool" => {
            // tab 集:Summary / Payload?/ Result?/ Decision?/ Schema / Timing
            // —— Schema、Timing 恒在(数据缺席由页内缺省文案兜底);
            // Decision 仅在本次调用被裁决过时在场(守卫另一次调用前问过)
            let mut tabs = vec!["summary"];
            if r.payload.is_some() {
                tabs.push("payload");
            }
            if r.result.is_some() || r.output_detail.is_some() {
                tabs.push("result");
            }
            if r.decision.is_some() {
                tabs.push("decision");
            }
            tabs.push("schema");
            tabs.push("timing");
            tabs
        }
        // 无调用可挂的裁决(stop/context)独立成行,本体即决策页
        "decision" => vec!["decision"],
        "message" => {
            // message 恒三页:[Summary, Preview, Raw]
            // (内容缺席由页内缺省文案兜底)
            vec!["summary", "preview", "raw"]
        }
        "context" => {
            // context 基础三页 [Summary, Preview, Raw],
            // source 染色在场 → 尾加 Source
            let mut tabs = vec!["summary", "preview", "raw"];
            if r.source.is_some() {
                tabs.push("source");
            }
            tabs
        }
        "user" => vec!["summary", "payload"],
        "system" => {
            // 无 Summary 页:Diff 在场时置首,System Prompt + Tools 恒在
            // (老日志无快照由页内缺省文案兜底)
            let mut tabs = Vec::new();
            if diff_available {
                tabs.push("diff");
            }
            tabs.push("system");
            tabs.push("tools");
            tabs
        }
        "compacted" => {
            // 折叠事实页置首(那是这次压缩「为什么/怎么压」的答案);
            // 摘要在 Summary、裁定 receipt 在 Decision
            let mut tabs = Vec::new();
            if r.fold.is_some() {
                tabs.push("fold");
            }
            tabs.push("summary");
            if r.output_detail.is_some() {
                tabs.push("result");
            }
            if r.decision.is_some() {
                tabs.push("decision");
            }
            tabs
        }
        _ => vec!["summary"],
    }
}

/// 台账表最小渲染宽:检查器让位的下限(面板让位到 320 时检查器
/// 至多 120,右缘不再溢出面板被裁)
pub(super) const LEDGER_MIN_W: f32 = 200.;

pub(super) fn inspector(
    store: &Entity<AppStore>,
    window: &mut Window,
    cx: &mut App,
) -> Option<impl IntoElement> {
    let s = snap(store.read(cx));
    let target = s.inspector?;
    // 渲染期钳制检查器宽:存储宽(inspector_width,拖宽协商 320..720)
    // 不知道面板当前渲染宽(面板让位可压到 320),固定宽 + flex_shrink_0
    // 会把行区顶穿、检查器右缘被面板 overflow_hidden 裁掉。与面板拖宽
    // 同哲学(metrics::panel_width_for 注释):钳制只是视图让位,不改
    // 存储值——窗口拉宽自然回意愿宽
    let (panel_open, panel_px, sidebar_collapsed, sidebar_px) = {
        let st = store.read(cx);
        (
            st.panel_open,
            st.panel_px,
            st.sidebar_collapsed,
            st.sidebar_px,
        )
    };
    let panel_w = f32::from(crate::shell::metrics::panel_width_for(
        panel_open,
        panel_px,
        f32::from(window.viewport_size().width),
        sidebar_collapsed,
        sidebar_px,
    ));
    let inspector_w = s.inspector_width.min((panel_w - LEDGER_MIN_W).max(0.));
    let record = match target {
        InspectTarget::Record(ix) => s.index.and_then(|i| i.get(&s.view.records, ix)),
        InspectTarget::Request(_) => None,
    };
    let request = match target {
        InspectTarget::Request(n) => s.view.requests.iter().find(|q| q.number == n),
        InspectTarget::Record(_) => record
            .and_then(|r| r.request_number)
            .and_then(|n| s.view.requests.iter().find(|q| q.number == n)),
    };

    // 初始提示词无前序快照(置顶首条),不提供 Diff;哨兵判定
    // 收敛在 system_sentinel_key,字面量不外散
    let diff_available = record.is_some_and(|r| {
        r.kind == "system"
            && system_sentinel_key(&r.text) != Some("trajectory.initial_system_prompt")
            && s.index
                .is_some_and(|i| i.previous_system_snapshot(&s.view.records, r).is_some())
    });
    let tabs = inspector_tabs_for(record, diff_available);
    let active = s
        .inspector_tab
        .filter(|t| tabs.contains(t))
        .unwrap_or_else(|| {
            if tabs.contains(&s.last_tab) {
                s.last_tab
            } else {
                // 记忆页不在 tab 集合 → 回退首页
                tabs.first().copied().unwrap_or("summary")
            }
        });

    // 头(请求 = 圆点 + Request #N + Turn;记录 = kindTag + Turn · Step)
    let header: gpui_kit::AnyElement = match (target, record, request) {
        (InspectTarget::Request(n), _, Some(q)) => div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .size(px(5.))
                    .rounded_full()
                    .bg(if q.status == "error" {
                        theme::danger(cx)
                    } else {
                        theme::brand(cx)
                    }),
            )
            .child(
                div()
                    .font_family("Menlo")
                    .text_size(px(12.))
                    .text_color(theme::label_2(cx))
                    .child(t!("trajectory.request_n", n = n)),
            )
            .child(
                div()
                    .font_family("Menlo")
                    .text_size(px(11.))
                    .text_color(theme::caption(cx))
                    .child(t!("trajectory.turn_n", t = q.turn)),
            )
            .into_any_element(),
        (_, Some(r), _) => {
            let (fg, bg) = kind_colors(&r.kind, cx);
            // 位置槽样式:11px 等宽/三级色,
            // min_w(0)+truncate 防长标题顶飞关闭钮
            div()
                .flex()
                .items_center()
                .min_w(px(0.))
                .gap(px(8.))
                .child(
                    div()
                        .h(px(19.))
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .rounded(px(4.))
                        .bg(bg)
                        .px(px(5.))
                        .text_size(px(10.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(kind_label(&r.kind).to_string()),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .truncate()
                        .font_family("Menlo")
                        .text_size(px(11.))
                        .text_color(theme::caption(cx))
                        .child(inspector_header_location(r)),
                )
                .into_any_element()
        }
        _ => div().into_any_element(),
    };

    let close_store = store.clone();
    // 正文派生缓存(refresh_inspector_cache 已在渲染前按签名重建;
    // 纯数据,渲染期只建 div)
    let cached = store
        .read(cx)
        .trajectory
        .inspector_cache
        .as_ref()
        .map(|c| &c.body);
    let body: gpui_kit::AnyElement = match (record, request, active) {
        // ── 请求 ──
        (None, Some(q), "usage") => usage_body(q, cx).into_any_element(),
        (None, Some(q), "timing") => request_timing_body(q, cx).into_any_element(),
        (None, Some(q), _) => request_summary_body(store, &s, q, cx).into_any_element(),
        // ── 记录 ──
        (Some(r), _, "payload") => payload_body(store, &s, r, cx).into_any_element(),
        (Some(r), _, "result") => result_body(store, &s, r, cx).into_any_element(),
        (Some(r), _, "raw") => raw_body(store, &s, r, cx).into_any_element(),
        (Some(r), _, "preview") => match r.kind.as_str() {
            "message" => assistant_preview_body(store, &s, r, cx).into_any_element(),
            _ => preview_tab_body(r, cx).into_any_element(),
        },
        (Some(r), _, "source") => source_tab_body(r, cached, cx).into_any_element(),
        (Some(r), _, "system") => system_body(store, r, cx).into_any_element(),
        (Some(r), _, "tools") => tools_body(store, &s, r, cached, cx).into_any_element(),
        (Some(r), _, "diff") => diff_body(r, cached, cx).into_any_element(),
        (Some(r), _, "schema") => schema_body(store, &s, r, cached, cx).into_any_element(),
        (Some(r), _, "decision") => decision_tab_body(r, cx).into_any_element(),
        (Some(r), _, "fold") => fold_tab_body(r, cx).into_any_element(),
        (Some(r), _, "timing") => timing_body(r, cx).into_any_element(),
        (Some(r), _, _) => summary_body(store, &s, r, cx).into_any_element(),
        // 目标数据已不在窗口(翻页/直播后):占位
        (None, None, _) => div()
            .child(empty_text(t!("trajectory.na"), cx))
            .into_any_element(),
    };

    let resize_store = store.clone();
    Some(
        div()
            .id("trajectory-inspector")
            .relative()
            .flex_shrink_0()
            .v_flex()
            .min_h(px(0.))
            .w(px(inspector_w))
            // 水平裁剪收在检查器自身:内部 json/mono 单行不折行,无此
            // 约束会长画到面板右缘才被 trajectory-view 裁掉
            .overflow_hidden()
            .border_l_1()
            .border_color(theme::border(cx))
            .bg(theme::layer(cx))
            .debug_selector(|| "trajectory-inspector".to_string())
            // 左缘拖宽把手(320..720;move/up 在 render 期窗口级注册)
            .child(
                div()
                    .id("inspector-resize")
                    .absolute()
                    .left(px(-4.))
                    .top_0()
                    .bottom_0()
                    .w(px(8.))
                    .cursor(CursorStyle::ResizeLeftRight)
                    .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        resize_store.update(cx, |st, cx| {
                            st.inspector_resize_begin(f32::from(ev.position.x), cx)
                        });
                    }),
            )
            .child(
                // 头行 chrome:padding 12/8、
                // 关闭钮 28px
                div()
                    .flex()
                    .h(px(42.))
                    .flex_shrink_0()
                    .items_center()
                    .pl(px(12.))
                    .pr(px(8.))
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme::border(cx))
                    .child(header)
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("inspector-close")
                            .flex()
                            .size(px(28.))
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_color(theme::label_3(cx))
                            .hover(|st| st.bg(theme::dock(cx)))
                            .child(fixed(IconName::Close, 14.))
                            .on_click(move |_, _, cx| {
                                close_store.update(cx, |st, cx| st.close_inspector(cx));
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .h(px(34.))
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(2.))
                    .px(px(8.))
                    .border_b_1()
                    .border_color(theme::border(cx))
                    .children(tabs.iter().enumerate().map(|(ti, t)| {
                        let s2 = store.clone();
                        let name = *t;
                        let is_active = name == active;
                        div()
                            .id(("inspector-tab", ti))
                            .flex()
                            .h(px(24.))
                            .items_center()
                            .px(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .when(is_active, |el| {
                                el.bg(theme::glass_bg(cx))
                                    .text_color(theme::label(cx))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                            })
                            .when(!is_active, |el| {
                                el.text_color(theme::label_3(cx))
                                    .hover(|st| st.text_color(theme::label_2(cx)))
                            })
                            .debug_selector(move || format!("inspector-tab-{name}"))
                            .child(tab_label(name).to_string())
                            .on_click(move |_, _, cx| {
                                s2.update(cx, |st, cx| st.set_inspector_tab(name, cx));
                            })
                    })),
            )
            .child(
                // 检查器正文:整页滚动 + 滚动条(此前裸
                // overflow_y_scroll 无条,长内容不知可滚)
                div()
                    .id("inspector-body")
                    .flex_1()
                    .min_h(px(0.))
                    .p(px(12.))
                    .child(body)
                    .overflow_y_scrollbar(),
            ),
    )
}

pub(super) fn tab_label(name: &str) -> std::borrow::Cow<'static, str> {
    match name {
        "payload" => t!("trajectory.tab_payload"),
        "result" => t!("trajectory.tab_result"),
        "timing" => t!("trajectory.tab_timing"),
        "raw" => t!("trajectory.tab_raw"),
        "usage" => t!("trajectory.tab_usage"),
        "system" => t!("trajectory.tab_system_prompt"),
        "preview" => t!("trajectory.tab_preview"),
        "source" => t!("trajectory.tab_source"),
        "tools" => t!("trajectory.tab_tools"),
        "diff" => t!("trajectory.tab_diff"),
        "schema" => t!("trajectory.tab_schema"),
        "decision" => t!("trajectory.tab_decision"),
        "fold" => t!("trajectory.tab_fold"),
        _ => t!("trajectory.tab_summary"),
    }
}

// ── 检查器主体(tab 内容)──────────────────────────────────────

/// 信息行(96px 标签列)
pub(super) fn dl_row(
    label: impl Into<gpui_kit::SharedString>,
    value: impl IntoElement,
    cx: &App,
) -> Div {
    let label = label.into();
    div()
        .flex()
        .items_start()
        .gap(px(8.))
        .py(px(2.))
        .child(
            div()
                .w(px(96.))
                .flex_shrink_0()
                .text_size(px(11.))
                .text_color(theme::caption(cx))
                .child(label.to_string()),
        )
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .text_size(px(12.))
                .text_color(theme::label_2(cx))
                .line_height(gpui_kit::relative(1.5))
                .child(value),
        )
}

/// 小节标题(Stateful 供调用方链 on_click)
pub(super) fn section(
    id: &'static str,
    title: impl Into<gpui_kit::SharedString>,
    cx: &App,
) -> gpui_kit::Stateful<Div> {
    let title = title.into();
    let sel = id.to_string();
    // 标题 + `>` 跳转箭头(点击进完整 tab;调用方挂 on_click)
    div()
        .id(id)
        .mt(px(6.))
        .mb(px(2.))
        .flex()
        .items_center()
        .gap(px(2.))
        .cursor_pointer()
        .text_size(px(11.))
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(theme::caption(cx))
        .hover(|st| st.text_color(theme::label_3(cx)))
        .child(title.to_string())
        .child(fixed(IconName::ChevronRight, 11.).text_color(theme::caption(cx)))
        .debug_selector(move || sel.clone())
}

/// 层级跳转链接(文字 + 小箭头)
pub(super) fn nav_link(
    id: &'static str,
    text: impl Into<gpui_kit::SharedString>,
    cx: &App,
) -> gpui_kit::Stateful<Div> {
    let text = text.into();
    let sel = id.to_string();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(2.))
        .font_family("Menlo")
        .text_size(px(12.))
        .text_color(theme::brand(cx))
        .cursor_pointer()
        .hover(|st| st.opacity(0.8))
        .child(text)
        .child(fixed(IconName::ChevronRight, 10.).text_color(theme::brand(cx)))
        .debug_selector(move || sel.clone())
}

/// 等宽文本块(限高容器内滚动;长非断行 token 水平裁剪不折行——
/// 溢出由检查器 overflow_hidden 收口)
pub(super) fn mono_block(
    id: impl Into<gpui_kit::ElementId>,
    text: &str,
    color: Rgba,
    cx: &App,
) -> impl IntoElement {
    div()
        .id(id)
        .min_w(px(0.))
        .overflow_hidden()
        .rounded(px(8.))
        .bg(theme::code(cx))
        .p(px(10.))
        .text_size(px(12.))
        .text_color(color)
        .font_family("Menlo")
        .line_height(gpui_kit::relative(1.55))
        .child(text.to_string())
}
