//! ['台账单行(折叠钮 / Request 圆点 / kind 色 / 标题 / 用时)']

use super::*;
/// 记录行(30px):event 列 122px(轮角标 + Request 圆点 + kindTag)+
/// content 列(摘要 / 工具双栏)
pub(super) fn record_row(
    store: &Entity<AppStore>,
    s: &Snap<'_>,
    rec: &TrajectoryRecord,
    turn_start: bool,
    cx: &App,
) -> impl IntoElement {
    let selected = s.inspector == Some(InspectTarget::Record(rec.index));
    // 选中轮由 `snap()` 每帧算一次(原为每行全表扫)
    let selected_turn = s.inspector_turn.is_some_and(|t| Some(t) == rec.turn);

    let rail_color = if rec.is_error {
        mix(theme::danger(cx), theme::base(cx), 0.22)
    } else {
        mix(theme::brand(cx), theme::base(cx), 0.22)
    };

    // event 列
    let mut event = div()
        .relative()
        .w(px(122.))
        .flex_shrink_0()
        .h_full()
        .flex()
        .items_center()
        .pl(px(36.))
        .pr(px(4.));
    if selected_turn && !selected {
        event = event.child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(2.))
                .bg(rail_color),
        );
    }
    if turn_start && let Some(t) = rec.turn {
        event = event.child(
            div()
                .absolute()
                .left(px(2.))
                .top(px(1.))
                .rounded_b(px(2.))
                .bg(theme::dock(cx))
                .px(px(5.))
                .py(px(1.))
                .font_family("Menlo")
                .text_size(px(8.))
                .text_color(theme::label_3(cx))
                .child(t!("trajectory.turn_n", t = t)),
        );
    }
    if let Some(n) = rec.request_number {
        let s2 = store.clone();
        let dot_color = if s
            .view
            .requests
            .iter()
            .any(|q| q.number == n && q.status == "error")
        {
            theme::danger(cx)
        } else if s.inspector == Some(InspectTarget::Request(n)) {
            theme::brand(cx)
        } else {
            theme::caption(cx)
        };
        let active_req = s.inspector == Some(InspectTarget::Request(n));
        event = event.child(
            div()
                .id(("traj-request", n as usize))
                .size(px(16.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .debug_selector(move || format!("traj-request-{n}"))
                .child(
                    div()
                        .size(px(5.))
                        .rounded_full()
                        .bg(dot_color)
                        .when(active_req, |el| {
                            el.border_1().border_color(theme::brand(cx))
                        }),
                )
                .hover(|st| st.opacity(0.85))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    s2.update(cx, |st, cx| st.select_trajectory_request(n, cx));
                }),
        );
    }
    let (fg, bg) = kind_colors(&rec.kind, cx);
    event = event.child(div().flex_1());
    event = event.child(
        div()
            .h(px(19.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(3.))
            .rounded(px(4.))
            .bg(bg)
            .px(px(5.))
            .text_size(px(10.))
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(fg)
            .child(kind_label(&rec.kind).to_string()),
    );

    // content 列
    let content: gpui_kit::AnyElement = if rec.kind == "tool" {
        let (name, args) = split_tool_text(&rec.text);
        let result_color = if rec.is_error {
            theme::danger(cx)
        } else if rec.result.as_deref() == Some("No output") {
            theme::caption(cx)
        } else {
            theme::label_3(cx)
        };
        div()
            .flex()
            .min_w(px(0.))
            .flex_1()
            .items_center()
            .gap(px(7.))
            .px(px(8.))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(12.))
                    .font_family("Menlo")
                    .text_color(theme::label_2(cx))
                    .child(name.to_string()),
            )
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .truncate()
                    .text_size(px(12.))
                    .font_family("Menlo")
                    .text_color(theme::label_3(cx))
                    .child(args.to_string()),
            )
            .when_some(rec.result.clone(), |el, r| {
                el.child(
                    div()
                        .flex()
                        .min_w(px(0.))
                        .max_w(gpui_kit::relative(0.4))
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme::caption(cx))
                                .child("→"),
                        )
                        .child(
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(12.))
                                .text_color(result_color)
                                // "No output" 是 core 占位哨兵,展示层
                                // 词典化;颜色判定仍用线上原文
                                .child(if r == "No output" {
                                    t!("trajectory.no_output").to_string()
                                } else {
                                    r
                                }),
                        ),
                )
            })
            // 守卫裁决**(本次调用的一个阶段)**:不另立行,行尾一句话
            // 交代结论;细节进检查器「决策」页
            .when_some(rec.decision.clone(), |el, d| {
                el.child(decision_chip(rec.index, &d, cx))
            })
            .into_any_element()
    } else if rec.kind == "decision" {
        // 独立成行的裁决(stop/context,以及 decide 工具——它的 receipt
        // 由引擎在 step 收尾统一落档,到得比它那条调用晚):场景名 +
        // 答案摘要;细节进决策页
        div()
            .min_w(px(0.))
            .flex()
            .flex_1()
            .items_center()
            .gap(px(7.))
            .px(px(8.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::label_2(cx))
                    .child(decision_scenario_label(
                        rec.decision.as_ref().map(|d| d.scenario.as_str()),
                    )),
            )
            .child(
                div()
                    .min_w(px(0.))
                    .flex_1()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(theme::label_3(cx))
                    .child(
                        rec.decision
                            .as_ref()
                            .map(decision_summary)
                            .unwrap_or_default(),
                    ),
            )
            .into_any_element()
    } else if rec.kind == "compacted" {
        // 折叠行:左侧括线 + 富化单行(触发/条数/prefix token/已裁)
        // ——摘要在检查器,这里只留可扫的事实
        let mut row = div()
            .min_w(px(0.))
            .flex()
            .flex_1()
            .items_center()
            .gap(px(7.))
            .px(px(8.));
        if rec.fold.is_some() {
            row = row.child(
                div()
                    .flex_shrink_0()
                    .w(px(2.))
                    .h(px(16.))
                    .rounded(px(1.))
                    .bg(mix(theme::brand(cx), theme::base(cx), 0.45)),
            );
        }
        row = row.child(
            div()
                .min_w(px(0.))
                .flex_1()
                .truncate()
                .text_size(px(12.))
                .text_color(theme::label_3(cx))
                .child(match rec.text.as_str() {
                    "Context compacted" => t!("trajectory.compact_fallback").to_string(),
                    _ => rec.text.clone(),
                }),
        );
        if let Some(f) = &rec.fold {
            row = row.child(fold_chip(rec.index, f, cx));
        }
        row.into_any_element()
    } else {
        let color = match rec.kind.as_str() {
            "user" => theme::label(cx),
            "message" if rec.text == "(tool call only)" => theme::caption(cx),
            "message" => theme::label_2(cx),
            _ => theme::label_3(cx),
        };
        div()
            .min_w(px(0.))
            .flex_1()
            .truncate()
            .px(px(8.))
            .text_size(px(12.))
            .text_color(color)
            // liuma-core 自产的展示占位在渲染层词典化(检索面仍用线上
            // 原文,见 filter haystack);其余逐字
            .child(match rec.text.as_str() {
                "(tool call only)" => t!("trajectory.tool_call_only").to_string(),
                "Context compacted" => t!("trajectory.compact_fallback").to_string(),
                _ => record_title(rec).into_owned(),
            })
            .into_any_element()
    };

    let s2 = store.clone();
    let ix = rec.index;
    div()
        .id(("traj-row", ix as usize))
        .debug_selector(move || format!("traj-row-{ix}"))
        .relative()
        .flex()
        // 行宽锚定:list 以 layout_as_root 布子项,auto 宽收缩到内容
        // (MaxContent 单行测量,长命令行会把行撑出列表宽)。
        // w_full 在 prepaint 的 Definite 可用宽下解析为列表宽,行内
        // min_w(0)+truncate 才有界(同聊天列 div().w(col_w) 的锚定手法)
        .w_full()
        .h(px(30.))
        .flex_shrink_0()
        .items_center()
        .when(turn_start, |el| {
            el.border_t_2().border_color(theme::border(cx))
        })
        .when(selected, |el| el.bg(theme::layer(cx)))
        .when(!selected, |el| el.hover(|st| st.bg(theme::layer(cx))))
        .cursor_pointer()
        .debug_selector(move || format!("trajectory-row-{ix}"))
        .child(event)
        .child(content)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            s2.update(cx, |st, cx| st.select_trajectory_record(ix, cx));
        })
}
