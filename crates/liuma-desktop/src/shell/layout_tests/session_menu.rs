//! 会话行菜单:⋯ 菜单、归档钮、导出

use super::support::*;
use super::*;

/// 会话行 ⋯ 菜单:根级渲染(行内 absolute 被侧栏卡裁剪 + 内容卡
/// 遮挡);点击钮 → 菜单卡在场且锚在点击点左下
#[gpui_kit::test]
fn session_menu_renders_at_root(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "rowmenu");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let btn = wcx
        .debug_bounds("session-menu-btn")
        .expect("标题栏 ⋯ 钮缺失");
    click_sel(&mut wcx, "session-menu-btn");
    redraw(cx, &mut wcx);
    let card = wcx.debug_bounds("session-menu-card").expect("菜单卡未渲染");
    // 锚定:卡顶在钮下方、卡右缘对齐钮右缘(下拉向左展开)
    assert!(
        f32::from(card.origin.y) > f32::from(btn.origin.y),
        "菜单应在钮下方"
    );
    let btn_right = btn.origin.x + btn.size.width;
    assert!(
        (f32::from(card.right()) - f32::from(btn_right)).abs() <= 8.,
        "菜单应右对齐钮: card.right={:?} btn.right={:?}",
        card.right(),
        btn_right
    );
    // 导出入口已从顶栏药丸移入菜单(该窗口从未渲染过药丸,缺席可断言);
    // 导出为二级组:父项在场,子项展开后才在
    assert!(
        wcx.debug_bounds("menu-export").is_some(),
        "菜单应含「导出」组"
    );
    assert!(
        wcx.debug_bounds("menu-export-log").is_none(),
        "未展开时不应有导出子项"
    );
    click_sel(&mut wcx, "menu-export");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("menu-export-log").is_some(),
        "展开后应含「日志(ZIP)」子项"
    );
    assert!(
        wcx.debug_bounds("menu-export-markdown").is_some(),
        "展开后应含「Markdown 文档」子项"
    );
    assert!(
        wcx.debug_bounds("export-log").is_none(),
        "顶栏不应再有导出药丸"
    );
    // 菜单含 归档/分叉/导出日志;删除/复制工作目录已从菜单移除
    assert!(
        wcx.debug_bounds("menu-archive").is_some(),
        "菜单应含「归档」项"
    );
    assert!(
        wcx.debug_bounds("menu-fork").is_some(),
        "菜单应含「分叉」项"
    );
    assert!(wcx.debug_bounds("menu-delete").is_none(), "删除项应已移除");
    assert!(
        wcx.debug_bounds("menu-copy-cwd").is_none(),
        "复制工作目录项应已移除"
    );
    assert!(
        wcx.debug_bounds("menu-close").is_none(),
        "「关闭菜单」项应已移除"
    );
    let _ = store;
    let _ = std::fs::remove_dir_all(root);
}

/// 归档会话端到端:标题栏会话菜单「归档」当前会话 → 移出清单、
/// 自动切换到剩余会话、菜单收起
#[gpui_kit::test]
fn session_menu_archives_current_session(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "del");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    // 再建一个会话并置为当前;当前 = s3,旁观 = s2
    let (s2, s3) = cx.update(|app| {
        store.update(app, |st, cx| {
            let s2 = st.bridge.host().create_session(None, None, None);
            let s3 = st.bridge.host().create_session(None, None, None);
            st.refresh_list(cx);
            st.open_session(&s3, cx);
            (s2, s3)
        })
    });
    redraw(cx, &mut wcx);
    let first = cx.update(|app| {
        let st = store.read(app);
        st.state
            .sessions
            .iter()
            .map(|s| s.session_id.clone())
            .find(|id| id != &s2 && id != &s3)
            .expect("应存在首个会话")
    });

    // 穿透探针:打开标题栏菜单(卡体悬于内容区上方),点卡内空白
    // 垫区——occlude 必须挡住命中,内容区不应收到该点击
    click_sel(&mut wcx, "session-menu-btn");
    redraw(cx, &mut wcx);
    let card = wcx.debug_bounds("session-menu-card").expect("菜单卡缺失");
    let blank = gpui_kit::Point {
        x: card.origin.x + px(2.),
        y: card.origin.y + px(40.),
    };
    wcx.simulate_click(blank, gpui_kit::Modifiers::default());
    redraw(cx, &mut wcx);
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        Some(s3.clone()),
        "菜单区点击不得穿透到内容区"
    );

    // 菜单仍在(垫区点击只挡不关);点「归档」→ 当前会话移出清单
    assert!(
        wcx.debug_bounds("session-menu-card").is_some(),
        "卡内空白点击不应关菜单"
    );
    click_sel(&mut wcx, "menu-archive");
    redraw(cx, &mut wcx);
    let ids = cx.update(|app| {
        store
            .read(app)
            .state
            .sessions
            .iter()
            .map(|s| s.session_id.clone())
            .collect::<Vec<_>>()
    });
    assert!(!ids.contains(&s3), "s3 应被归档移出清单: {ids:?}");
    assert!(ids.contains(&first) && ids.contains(&s2), "其余会话保留");
    // 归档当前 → 回 hero(不隐式跳下一会话;单选互斥下无工作区选中)
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        None,
        "归档当前会话应清空会话选中"
    );
    assert!(
        cx.update(|app| store.read(app).hero()),
        "归档当前会话后右栏应为 hero 空态"
    );
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("session-menu-card").is_none(),
        "动作后菜单应收起"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 导出:先弹系统保存对话框由用户选路径(不再代选 ~/Downloads),
/// 结果经右上角通知呈现(不再插入消息流)。选定 → 落盘 ZIP + 恰一条
/// 通知、消息流无 Notice;取消 → 静默零副作用
#[gpui_kit::test]
fn session_export_prompts_for_path_then_notifies(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let (store, mut wcx, root) = menu_harness(cx, "export");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let out = root.join("导出目标.zip");

    // ① 取消:静默(无文件,无通知)。置于选定相之前——通知悬浮在
    // 右上角(会正确遮住标题栏 ⋯ 钮),先出通知会让后续点击落空
    click_sel(&mut wcx, "session-menu-btn");
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "menu-export");
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "menu-export-log");
    redraw(cx, &mut wcx);
    assert!(
        wcx.did_prompt_for_new_path(),
        "导出应弹保存对话框(不代选路径)"
    );
    wcx.simulate_new_path_selection(|_dir| None);
    redraw(cx, &mut wcx);
    redraw(cx, &mut wcx);
    assert!(!out.exists(), "取消不应落盘");
    assert_eq!(
        wcx.update(|window, cx| window.notifications(cx).len()),
        0,
        "取消不产生通知"
    );

    // ② 选定路径:落盘 + 恰一条通知
    click_sel(&mut wcx, "session-menu-btn");
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "menu-export");
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "menu-export-log");
    redraw(cx, &mut wcx);
    assert!(wcx.did_prompt_for_new_path(), "再次导出应再次弹对话框");
    let picked = out.clone();
    wcx.simulate_new_path_selection(move |_dir| Some(picked.clone()));
    // 应答经 oneshot 异步回传,轮询收敛(与真实日志轮询同款)
    let mut landed = false;
    for _ in 0..50 {
        redraw(cx, &mut wcx);
        if out.exists() {
            landed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(landed, "选定路径后应落盘:{}", out.display());
    let bytes = std::fs::read(&out).expect("导出文件可读");
    assert!(bytes.starts_with(b"PK"), "会话导出应为 ZIP(含 PK 魔数)");
    redraw(cx, &mut wcx);
    let notes = wcx.update(|window, cx| window.notifications(cx).len());
    assert_eq!(notes, 1, "导出结果应经右上角通知呈现");
    let notice_in_chat = cx.update(|app| {
        store
            .read(app)
            .state
            .chats
            .values()
            .any(|c| c.nodes.iter().any(|n| matches!(n, ChatNode::Notice { .. })))
    });
    assert!(!notice_in_chat, "导出提示不应再插入消息流");
}

/// Markdown 导出:行菜单格式项 → 保存对话框 → 落盘 .md(文档头 +
/// 消息流;人类可读形态)+ 恰一条通知。ZIP 项行为由上一用例锁定
#[gpui_kit::test]
fn session_export_markdown_prompts_and_writes_md(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let (store, mut wcx, root) = menu_harness(cx, "export-md");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let out = root.join("导出目标.md");
    let id = cx.update(|app| store.read(app).state.current_id.clone());
    click_sel(&mut wcx, "session-menu-btn");
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "menu-export");
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "menu-export-markdown");
    redraw(cx, &mut wcx);
    assert!(wcx.did_prompt_for_new_path(), "markdown 导出应弹保存对话框");
    let picked = out.clone();
    wcx.simulate_new_path_selection(move |_dir| Some(picked.clone()));
    let mut landed = false;
    for _ in 0..50 {
        redraw(cx, &mut wcx);
        if out.exists() {
            landed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(landed, "选定路径后应落盘:{}", out.display());
    let md = std::fs::read_to_string(&out).expect("markdown 可读");
    let Some(id) = id else {
        panic!("harness 应有当前会话");
    };
    assert!(
        md.starts_with(&format!("# Session {id}")),
        "文档头应为会话 id;got: {}",
        md.lines().next().unwrap_or_default()
    );
    redraw(cx, &mut wcx);
    let notes = wcx.update(|window, cx| window.notifications(cx).len());
    assert_eq!(notes, 1, "导出结果应经右上角通知呈现");
}

/// 会话行尾归档钮(hover 显隐,元素常在可命中):点击行右缘 →
/// 该会话归档移出清单,当前会话不受影响
#[gpui_kit::test]
fn session_row_archive_button(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "arch");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("前置:当前会话在场");
    // 再建一个旁观会话(非当前),按 id 几何定位其行右缘归档钮
    let s2 = cx.update(|app| {
        store.update(app, |st, _| {
            st.bridge.host().create_session(None, None, None)
        })
    });
    redraw(cx, &mut wcx);
    let s2_sel: &'static str = Box::leak(format!("session-row-{s2}").into_boxed_str());
    // 清单异步回填:轮询等 s2 行落地(单帧断言在并行负载下偶发落空)
    let mut s2_row = None;
    for _ in 0..50 {
        if let Some(b) = wcx.debug_bounds(s2_sel) {
            s2_row = Some(b);
            break;
        }
        redraw(cx, &mut wcx);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let s2_row = s2_row.expect("s2 行缺失");
    let arch = gpui_kit::Point {
        x: s2_row.right() - px(14.),
        y: s2_row.origin.y + s2_row.size.height / 2.,
    };
    wcx.simulate_click(arch, gpui_kit::Modifiers::default());
    redraw(cx, &mut wcx);
    let ids = cx.update(|app| {
        store
            .read(app)
            .state
            .sessions
            .iter()
            .map(|s| s.session_id.clone())
            .collect::<Vec<_>>()
    });
    assert!(!ids.contains(&s2), "s2 应被归档移出清单: {ids:?}");
    assert!(ids.contains(&current), "当前会话保留");
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        Some(current),
        "归档非当前会话不影响当前"
    );
    let _ = std::fs::remove_dir_all(root);
}
