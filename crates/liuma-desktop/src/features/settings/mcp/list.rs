//! MCP 列表页:行卡(id / command / 启停 Switch / 编辑 / 卸载)+ 添加钮。

use super::*;

pub(super) fn mcp_list(store: &Entity<AppStore>, cx: &App) -> gpui_kit::AnyElement {
    let st = store.read(cx);
    let st_add = store.clone();
    // ── 列表页:行卡(id / command / 启停 Switch / 编辑 / 卸载)+ 添加钮 ──
    let servers = st.settings.settings_snapshot["mcpServers"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut col = div()
        .v_flex()
        .gap(px(12.))
        .child(section_title(t!("settings.mcp_servers_title")))
        .children(st.settings.settings_notice.as_ref().map(|(ok, msg)| {
            div()
                .debug_selector(|| "mcp-settings-notice".to_string())
                .text_size(px(12.))
                .text_color(if *ok {
                    theme::success(cx)
                } else {
                    theme::danger(cx)
                })
                .child(format!("{} {msg}", if *ok { "✓" } else { "⚠" }))
        }))
        .child(intro_line(t!("settings.mcp_intro"), cx));
    // 列表头:「已安装 N」+ 新建主钮
    let total = servers.len();
    col = col.child(
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .mt(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(11.))
                    .text_color(theme::caption(cx))
                    .child(t!("settings.installed", total = total)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("mcp-add")
                    .debug_selector(|| "mcp-add".to_string())
                    .flex()
                    .h(px(28.))
                    .items_center()
                    .px(px(12.))
                    .rounded(px(8.))
                    .bg(theme::label(cx))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(theme::base(cx))
                    .hover(|s| s.opacity(0.9))
                    .on_click({
                        let st_open = st_add.clone();
                        move |_, window, cx| {
                            st_open.update(cx, |st, cx| st.open_mcp_add(window, cx));
                        }
                    })
                    .child(t!("settings.add_new")),
            ),
    );

    let mut rows = div().v_flex().gap(px(8.));
    if servers.is_empty() {
        rows = rows.child(caption_line(t!("settings.mcp_none"), cx));
    }
    for (ix, s) in servers.into_iter().enumerate() {
        let id = s["id"].as_str().unwrap_or_default().to_string();
        let command = s["command"].as_str().unwrap_or_default().to_string();
        let args: Vec<String> = s["args"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        let enabled = s["enabled"].as_bool().unwrap_or(false);
        let status = st
            .settings
            .mcp_status_by_id
            .get(&id)
            .cloned()
            .or_else(|| {
                // 帧未达时的兜底:设置快照里的宿主已知状态
                st.settings.settings_snapshot["mcpStatus"]["servers"]
                    .as_array()?
                    .iter()
                    .find(|s| s["id"].as_str() == Some(id.as_str()))
                    .map(|s| {
                        (
                            s["status"].as_str().unwrap_or_default().to_string(),
                            s["error"].as_str().unwrap_or_default().to_string(),
                        )
                    })
            })
            .unwrap_or_else(|| ("stopped".into(), String::new()));
        let (st_switch, st_edit, st_remove) = (store.clone(), store.clone(), store.clone());
        let (id_switch_click, id_edit_click, id_remove_click) =
            (id.clone(), id.clone(), id.clone());
        let (id_sw_dbg, id_sw_click) = (id_switch_click.clone(), id_switch_click.clone());
        let (id_ed_dbg, id_ed_click) = (id_edit_click.clone(), id_edit_click.clone());
        let (id_rm_dbg, id_rm_click) = (id_remove_click.clone(), id_remove_click.clone());
        let (dot_color, status_text) = match status.0.as_str() {
            "ready" => (theme::success(cx), String::new()),
            "connecting" => (
                theme::label_2(cx),
                t!("settings.status_connecting").to_string(),
            ),
            "reconnecting" => (
                theme::label_2(cx),
                t!("settings.status_reconnecting").to_string(),
            ),
            "failed" => (theme::danger(cx), t!("settings.status_failed").to_string()),
            _ => (theme::caption(cx), String::new()),
        };
        // 摘要随传输形态:url 在场 = http(host),否则 stdio(命令+参数)
        let is_http = s["url"].as_str().is_some_and(|u| !u.is_empty());
        let summary = if is_http {
            let url = s["url"].as_str().unwrap_or_default();
            let host = url
                .split("://")
                .nth(1)
                .unwrap_or(url)
                .split('/')
                .next()
                .unwrap_or(url);
            format!("http · {host}")
        } else {
            let mut sm = format!("stdio · {command}");
            if !args.is_empty() {
                sm.push(' ');
                sm.push_str(&args.join(" "));
            }
            sm
        };
        rows = rows.child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(10.))
                .bg(theme::layer(cx))
                .px(px(12.))
                .py(px(10.))
                // 左列:名称行(状态点 + id)/ 摘要行
                .child(
                    div()
                        .v_flex()
                        .gap(px(2.))
                        .flex_1()
                        .min_w(px(0.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(div().size(px(7.)).rounded_full().bg(dot_color))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(theme::label(cx))
                                        .child(id_switch_click.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .min_w(px(0.))
                                        .text_size(px(11.))
                                        .text_color(theme::caption(cx))
                                        .child(summary),
                                )
                                .children((!status_text.is_empty()).then(|| {
                                    div()
                                        .text_size(px(11.))
                                        .text_color(status_color_of(&status, cx))
                                        .child(status_text)
                                })),
                        ),
                )
                .child(
                    // 库 Switch(组件库迁移):on_click 收 &bool,点击/
                    // 键盘语义由库托管(此前 on_mouse_down 拖走也触发)
                    div()
                        .id(("mcp-switch", ix))
                        .debug_selector(move || format!("mcp-switch-{id_sw_dbg}"))
                        .child(
                            Switch::new(("mcp-switch-toggle", ix))
                                .checked(enabled)
                                .color(theme::label(cx))
                                .on_click({
                                    let st_switch = st_switch.clone();
                                    let id_sw = id_sw_click.clone();
                                    move |_, _, cx| {
                                        st_switch
                                            .update(cx, |st, cx| st.toggle_mcp_server(&id_sw, cx));
                                    }
                                }),
                        ),
                )
                .child(
                    div()
                        .id(("mcp-edit", ix))
                        .debug_selector(move || format!("mcp-edit-{id_ed_dbg}"))
                        .flex()
                        .h(px(22.))
                        .items_center()
                        .px(px(8.))
                        .rounded(px(11.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(theme::label_2(cx))
                        .hover(|s| s.bg(theme::dock(cx)))
                        .on_click(move |_, window, cx| {
                            st_edit.update(cx, |st, cx| st.open_mcp_edit(&id_ed_click, window, cx));
                        })
                        .child(t!("common.edit")),
                )
                .child(
                    div()
                        .id(("mcp-remove", ix))
                        .debug_selector(move || format!("mcp-remove-{id_rm_dbg}"))
                        .flex()
                        .h(px(22.))
                        .items_center()
                        .px(px(8.))
                        .rounded(px(11.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(theme::danger(cx))
                        .hover(|s| s.bg(theme::dock(cx)))
                        .on_click(move |_, _, cx| {
                            st_remove.update(cx, |st, cx| st.remove_mcp_server(&id_rm_click, cx));
                        })
                        .child(t!("common.uninstall")),
                ),
        );
    }
    col = col.child(rows);
    col.into_any_element()
}
