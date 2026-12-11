//! MCP 详情页外壳:标题与说明、表单 / JSON 页签、✕ 返回、页内错误通告、
//! 底部按钮组。表单页签的字段在 `form`,这里只接回挂好字段的卡片。

use super::*;

pub(super) fn mcp_detail(
    store: &Entity<AppStore>,
    detail: &McpDetailState,
    cx: &App,
) -> gpui_kit::AnyElement {
    let (title, intro) = match &detail.editing {
        Some(id) => (
            t!("settings.mcp_edit_card", id = id).into_owned(),
            t!("settings.mcp_edit_desc").to_string(),
        ),
        None => (
            t!("settings.mcp_new_card").to_string(),
            t!("settings.mcp_new_desc").to_string(),
        ),
    };
    let json_open = detail.mode == McpDetailMode::Json;
    let (st_close, st_save, _st_env_toggle, _st_env_add, st_uninstall) = (
        store.clone(),
        store.clone(),
        store.clone(),
        store.clone(),
        store.clone(),
    );
    let st_form = store.clone();
    let st_json = store.clone();
    let st_cancel = st_close.clone();

    // 标题 + 说明 + 页签(右上,一体胶囊组)
    let mut head = div()
        .flex()
        .items_start()
        .gap(px(12.))
        .child(
            div()
                .v_flex()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme::label(cx))
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme::caption(cx))
                        .child(intro),
                ),
        )
        .child(div().flex_1())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .rounded(px(10.))
                .bg(theme::layer(cx))
                .p(px(2.))
                .child(
                    div()
                        .id("mcp-tab-form")
                        .debug_selector(|| "mcp-tab-form".to_string())
                        .flex()
                        .h(px(22.))
                        .items_center()
                        .px(px(10.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(if json_open {
                            theme::caption(cx).into()
                        } else {
                            gpui_kit::white()
                        })
                        .bg(if json_open {
                            theme::layer(cx)
                        } else {
                            theme::brand(cx)
                        })
                        .on_click(move |_, window, cx| {
                            st_form.update(cx, |st, cx| {
                                if st.settings.mcp_detail.as_ref().map(|d| d.mode)
                                    != Some(McpDetailMode::Form)
                                {
                                    st.switch_mcp_mode(McpDetailMode::Form, window, cx);
                                }
                            });
                        })
                        .child(t!("settings.form_section")),
                )
                .child(
                    div()
                        .id("mcp-tab-json")
                        .debug_selector(|| "mcp-tab-json".to_string())
                        .flex()
                        .h(px(22.))
                        .items_center()
                        .px(px(10.))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(if json_open {
                            gpui_kit::white()
                        } else {
                            theme::caption(cx).into()
                        })
                        .bg(if json_open {
                            theme::brand(cx)
                        } else {
                            theme::layer(cx)
                        })
                        .on_click(move |_, window, cx| {
                            st_json.update(cx, |st, cx| {
                                if st.settings.mcp_detail.as_ref().map(|d| d.mode)
                                    != Some(McpDetailMode::Json)
                                {
                                    st.switch_mcp_mode(McpDetailMode::Json, window, cx);
                                }
                            });
                        })
                        .child("JSON"),
                ),
        );
    // ✕(返回列表)
    head = head.child(
        div()
            .id("mcp-detail-close")
            .size(px(24.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme::caption(cx))
            .hover(|s| s.bg(theme::dock(cx)))
            .on_click(move |_, _, cx| {
                st_close.update(cx, |st, cx| st.close_mcp_detail(cx));
            })
            .child(fixed(IconName::Close, 12.)),
    );

    // 详情卡(中性边框;蓝 BRAND 只给主钮)
    let mut card = div()
        .id("mcp-add-card")
        .debug_selector(|| "mcp-add-card".to_string())
        .v_flex()
        .gap(px(14.))
        .rounded(px(10.))
        .border_1()
        .border_color(theme::border(cx))
        .bg(theme::layer(cx))
        .p(px(14.))
        .child(head);

    // 页签内容
    if json_open {
        if let Some(input) = &detail.json_input {
            card = card.child(
                div()
                    .v_flex()
                    .gap(px(6.))
                    .child(caption_line(t!("settings.full_config"), cx))
                    .child(
                        div()
                            .id("mcp-json-input")
                            .debug_selector(|| "mcp-json-input".to_string())
                            .w_full()
                            .min_w(px(0.))
                            .child(gpui_kit::component::input::Editor::new(input).h(px(280.))),
                    ),
            );
        }
        if let Some(Ok(entries)) = &detail.json_preview {
            let mut list = div().v_flex().gap(px(4.));
            for e in entries {
                list = list.child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme::label_2(cx))
                        .child(format!("{} · {}", e.id, e.command)),
                );
            }
            card = card.child(list);
        }
    } else {
        card = form::mcp_form(card, store, detail, cx);
    }
    // 页内错误通告(两页签共享:JSON 校验诊断 / 表单字段校验;错误行
    // 同时由行号条与滚动条轨道装饰定位,见 validate_mcp_json)。
    // test_text 供测试侧 painted-text 查询(非 test-support 构建原样返回)
    if let Some(Err(e)) = &detail.json_preview {
        let msg = format!("⚠ {e}");
        card = card.child(
            div()
                .id("mcp-detail-error")
                .debug_selector(|| "mcp-detail-error".to_string())
                .text_size(px(11.))
                .text_color(theme::danger(cx))
                .child(msg.clone())
                .test_text(msg),
        );
    }
    // 底部按钮组:左 = 卸载(编辑态);右 = 保存(统一动作)+ 取消
    let mut footer = div().flex().items_center().gap(px(8.));
    if detail.editing.is_some() {
        footer = footer.child(
            div()
                .id("mcp-uninstall")
                .flex()
                .h(px(28.))
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(theme::danger(cx))
                .hover(|s| s.bg(theme::dock(cx)))
                .on_click(move |_, _, cx| {
                    st_uninstall.update(cx, |st, cx| st.uninstall_mcp_detail(cx));
                })
                .child(t!("common.uninstall")),
        );
    }
    footer = footer.child(div().flex_1()).child(
        div()
            .id("mcp-submit")
            .debug_selector(|| "mcp-submit".to_string())
            .flex()
            .h(px(28.))
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(theme::label(cx))
            .px(px(18.))
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(theme::base(cx))
            .hover(|s| s.opacity(0.9))
            .on_click(move |_, _, cx| {
                st_save.update(cx, |st, cx| st.save_mcp_detail(cx));
            })
            .child(t!("common.save")),
    );
    footer = footer.child(
        div()
            .id("mcp-cancel")
            .flex()
            .h(px(28.))
            .items_center()
            .px(px(10.))
            .rounded(px(8.))
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(theme::label_2(cx))
            .hover(|s| s.bg(theme::dock(cx)))
            .on_click(move |_, _, cx| {
                st_cancel.update(cx, |st, cx| st.close_mcp_detail(cx));
            })
            .child(t!("common.cancel")),
    );
    card = card.child(footer);
    card.into_any_element()
}
