//! MCP 详情页的表单页签:id / 传输形态 / 地址或命令 / 可增删的多行区 /
//! 超时 / 启用开关。卡片由 `detail` 传入,这里只往上挂字段。

use super::*;

pub(super) fn mcp_form(
    mut card: gpui_kit::Stateful<gpui_kit::Div>,
    store: &Entity<AppStore>,
    detail: &McpDetailState,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    // 通用字段行(标签 64px 左置 + 输入 flex_1)
    let id_field: gpui_kit::AnyElement = if let Some(id) = &detail.editing {
        div()
            .id("mcp-id-input")
            .debug_selector(|| "mcp-id-input".to_string())
            .flex_1()
            .min_w(px(0.))
            .h(px(32.))
            .flex()
            .items_center()
            .text_size(px(12.))
            .text_color(theme::caption(cx))
            .child(id.clone())
            .into_any_element()
    } else {
        div()
            .id("mcp-id-input")
            .debug_selector(|| "mcp-id-input".to_string())
            .flex_1()
            .min_w(px(0.))
            .h(px(32.))
            .children(
                detail
                    .form_id
                    .as_ref()
                    .map(|e| div().w_full().child(Input::new(e))),
            )
            .into_any_element()
    };
    card = card.child(
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .w(px(64.))
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .text_color(theme::caption(cx))
                    .child(t!("settings.name")),
            )
            .child(id_field),
    );
    // 传输形态(stdio / HTTP):字段集随形态显隐
    let form_http = detail.form_http;
    let st_transport = store.clone();
    let transport_chip =
        |sel: &'static str, label: &'static str, active: bool, want: bool, st: Entity<AppStore>| {
            let base = div()
                .id(sel)
                .flex()
                .h(px(26.))
                .items_center()
                .px(px(10.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(12.));
            let base = if active {
                base.bg(theme::ongoing(cx).opacity(0.14))
                    .text_color(theme::label_2(cx))
            } else {
                base.text_color(theme::caption(cx))
                    .hover(|s| s.bg(theme::dock(cx)).text_color(theme::label_2(cx)))
            };
            base.child(label)
                .on_click(move |_, _, cx| {
                    // 绝对值方向:点击目标形态与当前不同才切换(连发幂等)
                    let active_now = st
                        .read(cx)
                        .settings
                        .mcp_detail
                        .as_ref()
                        .map(|d| d.form_http)
                        .unwrap_or(false);
                    if active_now != want {
                        st.update(cx, |st, cx| st.toggle_mcp_transport(cx));
                    }
                })
                .into_any_element()
        };
    let transport_row = div()
        .flex()
        .items_center()
        .gap(px(4.))
        .child(transport_chip(
            "mcp-transport-stdio",
            "stdio",
            !form_http,
            false,
            st_transport.clone(),
        ))
        .child(transport_chip(
            "mcp-transport-http",
            "HTTP",
            form_http,
            true,
            st_transport,
        ));
    card = card.child(
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .w(px(64.))
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .text_color(theme::caption(cx))
                    .child(t!("settings.transport")),
            )
            .child(transport_row),
    );
    if detail.form_http {
        card = card.child(field_input("URL", "mcp-url-input", &detail.form_url, cx));
        // 请求头(键值对;原样透传,如 Authorization)
        card = card.child(kv_rows(
            store,
            &t!("settings.headers_desc"),
            "mcp-header-add",
            &t!("settings.add_header"),
            AppStore::add_mcp_header,
            detail.form_headers.iter().enumerate().map(|(ix, (k, v))| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().w(px(120.)).flex_shrink_0().child(Input::new(k)))
                    .child(div().flex_1().min_w(px(0.)).child(Input::new(v)))
                    .child(remove_row_button(
                        "mcp-header-rm",
                        ix,
                        store,
                        AppStore::remove_mcp_header,
                        cx,
                    ))
            }),
            cx,
        ));
    } else {
        card = card.child(field_input(
            "command",
            "mcp-command-input",
            &detail.form_command,
            cx,
        ));
        card = card.child(field_input("cwd", "mcp-cwd-input", &detail.form_cwd, cx));
        // 参数(每参数一条;含空格的参数单行化会吞内容)
        card = card.child(kv_rows(
            store,
            &t!("settings.args_desc"),
            "mcp-arg-add",
            &t!("settings.add_arg"),
            AppStore::add_mcp_arg,
            detail.form_args.iter().enumerate().map(|(ix, arg)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().min_w(px(0.)).child(Input::new(arg)))
                    .child(remove_row_button(
                        "mcp-arg-rm",
                        ix,
                        store,
                        AppStore::remove_mcp_arg,
                        cx,
                    ))
            }),
            cx,
        ));
        // 环境变量(键值对,平铺)
        card = card.child(kv_rows(
            store,
            &t!("settings.env_desc"),
            "mcp-env-add",
            &t!("settings.add_env"),
            AppStore::add_mcp_env,
            detail.form_env.iter().enumerate().map(|(ix, (k, v))| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().w(px(120.)).flex_shrink_0().child(Input::new(k)))
                    .child(div().flex_1().min_w(px(0.)).child(Input::new(v)))
                    .child(remove_row_button(
                        "mcp-env-rm",
                        ix,
                        store,
                        AppStore::remove_mcp_env,
                        cx,
                    ))
            }),
            cx,
        ));
    }
    card = card.child(field_input(
        t!("settings.timeout_ms_mcp"),
        "mcp-timeout-input",
        &detail.form_timeout,
        cx,
    ));
    // 启用开关(启停由表单随保存落盘)
    let st_enable = store.clone();
    card = card.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(if detail.form_enabled {
                        theme::label_2(cx)
                    } else {
                        theme::caption(cx)
                    })
                    .child(if detail.form_enabled {
                        t!("settings.enabled")
                    } else {
                        t!("settings.disabled")
                    }),
            )
            .child(
                Switch::new("mcp-enabled")
                    .small()
                    .checked(detail.form_enabled)
                    .color(theme::label(cx))
                    .on_click({
                        let st_enable = st_enable.clone();
                        move |_, _, cx| {
                            st_enable.update(cx, |st, cx| {
                                st.toggle_mcp_form_enabled(cx);
                            });
                        }
                    }),
            ),
    );
    card
}

/// 可增删的多行编辑区(请求头 / 参数 / 环境变量共用):说明行 + 行列表 +
/// 「添加」钮。行的形态由调用方逐行给出;添加钮的元素 id、文案与落盘动作
/// 逐处传入——i18n 键因此留在各调用点的字面量里。钮的 debug selector
/// 与元素 id 同形(测试按 id 驱动,见 layout_tests::settings_page)
fn kv_rows(
    store: &Entity<AppStore>,
    caption: &str,
    add_id: &'static str,
    add_label: &str,
    add: fn(&mut AppStore, &mut Window, &mut Context<AppStore>),
    rows: impl IntoIterator<Item = gpui_kit::Div>,
    cx: &App,
) -> gpui_kit::Div {
    let mut list = div().v_flex().gap(px(4.));
    for row in rows {
        list = list.child(row);
    }
    div()
        .v_flex()
        .gap(px(4.))
        .child(caption_line(caption, cx))
        .child(list)
        .child(
            div()
                .id(add_id)
                .debug_selector(move || add_id.to_string())
                .flex()
                .h(px(24.))
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(theme::caption(cx))
                .hover(|s| s.bg(theme::dock(cx)).text_color(theme::label_2(cx)))
                .on_click({
                    let store = store.clone();
                    move |_, window, cx| {
                        store.update(cx, |st, cx| add(st, window, cx));
                    }
                })
                .child(add_label.to_string()),
        )
}

/// 多行编辑区行尾的「移除」钮:元素 id = `(row_id, 行序号)`,点击落
/// `remove(st, 行序号)`。行序号是渲染时的下标,与列表当前内容同步
/// (增删后整段重渲);debug selector 为 `行 id-行序号`
fn remove_row_button(
    row_id: &'static str,
    ix: usize,
    store: &Entity<AppStore>,
    remove: fn(&mut AppStore, usize, &mut Context<AppStore>),
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id((row_id, ix))
        .debug_selector(move || format!("{row_id}-{ix}"))
        .flex()
        .h(px(22.))
        .items_center()
        .px(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(11.))
        .text_color(theme::caption(cx))
        .hover(|s| s.bg(theme::dock(cx)).text_color(theme::danger(cx)))
        .on_click({
            let store = store.clone();
            move |_, _, cx| {
                store.update(cx, |st, cx| remove(st, ix, cx));
            }
        })
        .child(t!("common.remove"))
}
