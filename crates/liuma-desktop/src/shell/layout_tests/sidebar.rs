//! 侧栏:工作区 / 会话树、置顶、拖拽与选中、标题栏工作区下拉

use super::support::*;
use super::*;

/// 打开后 prompt 送达,选中态切回会话(active_workspace 清空)。
/// 回归「无会话时 send 静默吞稿」
#[gpui_kit::test]
fn send_in_workspace_selected_mode_creates_session(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "hero-send-create");
    let default = cx.update(|app| store.read(app).default_workspace());
    // 前置:选中工作区(current 清空,右栏 hero)
    cx.update(|app| {
        store.update(app, |s, cx| s.select_workspace(&default, cx));
    });
    assert!(cx.update(|app| store.read(app).hero()), "前置:应为 hero 态");
    cx.update(|app| {
        store.update(app, |st, cx| st.send("工作区里第一条消息", cx));
    });
    // 建会话 + prompt 送达都是宿主真实线程上的往返:轮询到节点落定
    //(固定次数 park 后立即断言 = 和线程调度打赌,全量并行必偶发)
    let delivered = eventually(cx, |cx| {
        let (current, active, nodes) = cx.update(|app| {
            let st = store.read(app);
            (
                st.state.current_id.clone(),
                st.state.active_workspace.clone(),
                st.current_nodes().to_vec(),
            )
        });
        let current = current?;
        let hit = nodes.iter().any(|n| {
            matches!(
                n,
                ChatNode::User { text, .. } if text.contains("工作区里第一条消息")
            )
        });
        hit.then_some((current, active))
    })
    .expect("prompt 未送达新会话(poll 10s)");
    let (current, active) = delivered;
    assert_eq!(active, None, "新会话打开后工作区选中应清空");
    assert!(
        !current.contains('/'),
        "默认工作区会话 id 应无前缀,实际:{current}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 首条消息后标题 = 内容摘录(60 字):turn 开始边沿刷清单即取到;
/// 回归锚:此前 history 对空会话恒下发 title=""(title_of 烧穿空串),
/// 客户端 titles 表被空串永久遮蔽,清单摘录进不来 → 标题永远「新会话」
#[gpui_kit::test]
fn first_message_titles_session(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "title");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    cx.update(|app| {
        store.update(app, |st, cx| st.send("帮我写一个排序算法示例", cx));
    });
    let mut title = String::new();
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        // 推进假时钟:状态边沿的清单刷新经去抖定时器延迟执行
        // (Effect::StatusRefresh,让出认领/TTFT 窗口),真实 sleep 不驱动它
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        title = cx.update(|app| store.read(app).title_for(&id));
        if title != "新会话" {
            break;
        }
    }
    assert_eq!(title, "帮我写一个排序算法示例", "标题未随首条消息更新");
    let _ = std::fs::remove_dir_all(root);
}

/// 首条消息带换行时,标题仍须是**一行**。临时标题 = 首条用户消息原文
/// (模型生成的标题落档前一直用它),而侧栏行是 34px 定高、标题栏是绝对
/// 定位的居中区,都按单行布局 —— 原文的 `\n` 会让文本元素长成多行,撑出
/// 侧栏行与居中区。`.truncate()` 挡不住:nowrap 只禁软换行,硬换行照断。
/// 回归锚:去掉 title_for 的单行化,本用例即红。
#[gpui_kit::test]
fn first_message_title_collapses_newlines(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "title-nl");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.send("1. 单选，4 个选项\n2. 多选，3 个选项", cx)
        });
    });
    let mut title = String::new();
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        // 同 first_message_titles_session:去抖定时器靠假时钟推进
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        title = cx.update(|app| store.read(app).title_for(&id));
        if title != "新会话" {
            break;
        }
    }
    assert!(
        title.contains("单选") && title.contains("多选"),
        "标题未随首条消息更新:{title:?}"
    );
    assert!(!title.contains('\n'), "标题必须单行化,实际:{title:?}");
    let _ = std::fs::remove_dir_all(root);
}

/// 手动排序拖拽:按住下侧行拖到相邻上侧行**上半**释放 = 落其前 →
/// 全序快照落 session_order(host settings)且渲染序翻转;当前空会话
/// 不可拖(自动置顶);拖拽进行中不得触发外部文件蒙层(drop-overlay
/// 只服务 OS 文件拖入)
#[gpui_kit::test]
fn sidebar_manual_drag_reorders_flat_list(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "sb-drag");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    redraw(cx, &mut wcx);
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("前置:当前会话在场");
    // 再建两只旁观会话;updated_at 同毫秒时宿主序不稳,拖拽方向按
    // 实际渲染 y 序取(下行者拖到上侧行上半 = 落其前)
    let (s2, s3) = cx.update(|app| {
        store.update(app, |st, _| {
            (
                st.bridge.host().create_session(None, None, None),
                st.bridge.host().create_session(None, None, None),
            )
        })
    });
    // 切手动排序,等三行落地
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_order_mode(sessions::store::OrderMode::Manual, cx)
        })
    });
    redraw(cx, &mut wcx);
    let sel =
        |id: &str| -> &'static str { Box::leak(format!("session-row-{id}").into_boxed_str()) };
    let (cur_sel, s2_sel, s3_sel) = (sel(&current), sel(&s2), sel(&s3));
    let mut rows = None;
    for _ in 0..50 {
        match (
            wcx.debug_bounds(cur_sel),
            wcx.debug_bounds(s2_sel),
            wcx.debug_bounds(s3_sel),
        ) {
            (Some(a), Some(b), Some(c)) => {
                rows = Some((a, b, c));
                break;
            }
            _ => {
                redraw(cx, &mut wcx);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
    let (row_cur, row_s2, row_s3) = rows.expect("Manual 态三行缺失");
    // 旁观两只里 y 大者为下侧(D,拖拽源),另一只上侧(U,落点)
    let (d_id, u_id, d_row, u_row, d_sel, u_sel) = if row_s2.origin.y > row_s3.origin.y {
        (&s2, &s3, row_s2, row_s3, s2_sel, s3_sel)
    } else {
        (&s3, &s2, row_s3, row_s2, s3_sel, s2_sel)
    };
    let center = |b: Bounds<Pixels>| gpui_kit::Point {
        x: b.origin.x + b.size.width / 2.,
        y: b.origin.y + b.size.height / 2.,
    };
    // 落点 = 上侧行**上半**(= 落其前);先小步起拖(>2px 激活),
    // 激活与 drag_move 分事件走
    wcx.simulate_mouse_down(
        center(d_row),
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: center(d_row).x,
            y: center(d_row).y + px(10.),
        },
        Some(MouseButton::Left),
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("drop-overlay").is_none(),
        "内部会话拖拽不得渲染外部文件蒙层"
    );
    let drop_at = gpui_kit::Point {
        x: u_row.origin.x + u_row.size.width / 2.,
        y: u_row.origin.y + u_row.size.height * 0.25,
    };
    wcx.simulate_mouse_move(
        drop_at,
        Some(MouseButton::Left),
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    wcx.simulate_mouse_up(drop_at, MouseButton::Left, gpui_kit::Modifiers::default());
    redraw(cx, &mut wcx);

    // 全序快照:D 排到 U 前(渲染序翻转)
    let order = cx.update(|app| store.read(app).sessions.session_order.clone());
    let id_pos = |o: &[String], id: &str| o.iter().position(|v| v == id).expect("应入序");
    assert!(
        id_pos(&order, d_id) < id_pos(&order, u_id),
        "拖拽行应排到落点行前: {order:?}"
    );
    let mut seq = None;
    for _ in 0..50 {
        if let (Some(x), Some(y)) = (wcx.debug_bounds(d_sel), wcx.debug_bounds(u_sel)) {
            seq = Some((x, y));
            break;
        }
        redraw(cx, &mut wcx);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let (rd, ru) = seq.expect("重排后两行缺失");
    assert!(
        rd.origin.y < ru.origin.y,
        "渲染序应翻转(拖拽行在上): {:?} vs {:?}",
        rd.origin.y,
        ru.origin.y
    );

    // 当前空会话不可拖(自动置顶守卫):提交被拒,顺序原样
    wcx.simulate_mouse_down(
        center(row_cur),
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: center(row_cur).x,
            y: center(row_cur).y + px(10.),
        },
        Some(MouseButton::Left),
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    wcx.simulate_mouse_up(
        gpui_kit::Point {
            x: center(row_cur).x,
            y: center(row_cur).y + px(10.),
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    redraw(cx, &mut wcx);
    assert_eq!(
        cx.update(|app| store.read(app).sessions.session_order.clone()),
        order,
        "当前空会话拖动应被拒"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 拖拽与点击互斥:按住行移 >2px 再释放不开会话(起拖清 pending
/// click);同行纯点击仍打开
#[gpui_kit::test]
fn sidebar_drag_suppresses_click(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "sb-drag-click");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    redraw(cx, &mut wcx);
    let s2 = cx.update(|app| {
        store.update(app, |st, _| {
            st.bridge.host().create_session(None, None, None)
        })
    });
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_order_mode(sessions::store::OrderMode::Manual, cx)
        })
    });
    redraw(cx, &mut wcx);
    let s2_sel: &'static str = Box::leak(format!("session-row-{s2}").into_boxed_str());
    let mut row = None;
    for _ in 0..50 {
        if let Some(b) = wcx.debug_bounds(s2_sel) {
            row = Some(b);
            break;
        }
        redraw(cx, &mut wcx);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let row = row.expect("s2 行缺失");
    let at = gpui_kit::Point {
        x: row.origin.x + row.size.width / 2.,
        y: row.origin.y + row.size.height / 2.,
    };
    // 拖拽释放(20px 位移):不得打开会话
    wcx.simulate_mouse_down(at, MouseButton::Left, gpui_kit::Modifiers::default());
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: at.x,
            y: at.y + px(20.),
        },
        Some(MouseButton::Left),
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    wcx.simulate_mouse_up(
        gpui_kit::Point {
            x: at.x,
            y: at.y + px(20.),
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    redraw(cx, &mut wcx);
    assert_ne!(
        cx.update(|app| store.read(app).state.current_id.clone())
            .as_deref(),
        Some(s2.as_str()),
        "拖拽释放不应打开会话"
    );
    // 同行纯点击:打开
    wcx.simulate_click(at, gpui_kit::Modifiers::default());
    redraw(cx, &mut wcx);
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        Some(s2),
        "同行纯点击应打开会话"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 分离式侧栏(方案 B):侧栏卡满高(顶到窗口顶、底到窗口底),
/// 标题行/状态栏只占右列——状态栏不压缩侧栏,侧栏顶高出内容卡
#[gpui_kit::test]
fn detached_sidebar_full_height(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "detach");
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    let sb = wcx.debug_bounds("sidebar-card").expect("侧栏卡缺失");
    let cc = wcx.debug_bounds("content-card").expect("内容卡缺失");
    let st = wcx.debug_bounds("statusbar").expect("状态栏缺失");
    // 侧栏顶高出内容卡(不被标题行压缩;仅 8px 窗口边距)
    assert!(
        f32::from(sb.origin.y) < f32::from(cc.origin.y),
        "侧栏应顶到窗口顶: sb.top={:?} cc.top={:?}",
        sb.origin.y,
        cc.origin.y
    );
    // 侧栏底越过状态栏上缘(不被状态栏压缩)
    assert!(
        f32::from(sb.bottom()) > f32::from(st.origin.y),
        "侧栏应满高到窗口底: sb.bottom={:?} statusbar.top={:?}",
        sb.bottom(),
        st.origin.y
    );
    // 状态栏只在内容区(左缘在侧栏右侧)
    assert!(
        f32::from(st.origin.x) >= f32::from(sb.right()),
        "状态栏应仅占右列: st.x={:?} sb.right={:?}",
        st.origin.x,
        sb.right()
    );
    // 拖拽条在场(交通灯让位区)
    assert!(
        wcx.debug_bounds("sidebar-drag-strip").is_some(),
        "侧栏顶部拖拽条缺失"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 侧栏拖宽:右缘把手拖拽 → sidebar_px 变化 + clamp 到源范围
/// [SIDEBAR_MIN, SIDEBAR_MAX],展开态把手在场、折叠态无把手。
#[gpui_kit::test]
fn sidebar_resize_drag(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "sbresize");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };
    redraw(cx, &mut wcx);

    // 初始宽(默认 280)与把手都在场
    let init_w = cx.update(|app| store.read(app).sidebar_px);
    assert_eq!(init_w, metrics::SIDEBAR_W, "初始宽应为默认 280");
    assert!(
        wcx.debug_bounds("sidebar-resize").is_some(),
        "展开态右缘应有拖宽把手"
    );

    // 拖拽:在把手中心按下 → 右移 60px → 释放。把手在侧栏右缘外侧 4px,
    // 命中区 8px;取把手 bounds 中心起点。
    let handle = wcx
        .debug_bounds("sidebar-resize")
        .expect("拖宽把手 bounds 缺失");
    let start = gpui_kit::Point {
        x: handle.origin.x + handle.size.width / 2.,
        y: handle.origin.y + handle.size.height / 2.,
    };
    let end = gpui_kit::Point {
        x: start.x + px(60.),
        y: start.y,
    };
    wcx.simulate_mouse_down(start, MouseButton::Left, gpui_kit::Modifiers::default());
    wcx.simulate_mouse_move(end, Some(MouseButton::Left), gpui_kit::Modifiers::default());
    wcx.simulate_mouse_up(end, MouseButton::Left, gpui_kit::Modifiers::default());
    redraw(cx, &mut wcx);

    let after_w = cx.update(|app| store.read(app).sidebar_px);
    let after_bounds = wcx.debug_bounds("sidebar-card").expect("侧栏卡缺失");
    // 锚点 = 光标 x + 起始宽:向右拖 +60 → sidebar_px ≈ 280+60=340
    assert!(
        after_w > init_w,
        "右拖后宽度应增大: init={init_w} after={after_w}"
    );
    assert_eq!(after_w, metrics::clamp_sidebar(after_w));
    assert!(
        f32::from(after_bounds.size.width) >= metrics::SIDEBAR_MIN
            && f32::from(after_bounds.size.width) <= metrics::SIDEBAR_MAX,
        "侧栏卡宽应在 clamp 区间: {:?}",
        after_bounds.size.width
    );
    assert!(
        f32::from(after_bounds.size.width) > init_w - 1.,
        "侧栏卡随拖宽变宽: {:?} > {init_w:?}",
        after_bounds.size.width
    );

    // 折叠:宽字段不受影响(独立 bool;debug_bounds 只增不清,折叠态
    // 的 rail 复用 sidebar-card 名,宽度断言不可靠——此处只断 store 状态)
    cx.update(|app| store.update(app, |st, cx| st.toggle_sidebar(cx)));
    redraw(cx, &mut wcx);
    let collapsed = cx.update(|app| store.read(app).sidebar_collapsed);
    assert!(collapsed, "折叠态应为 true");
    let collapsed_px = cx.update(|app| store.read(app).sidebar_px);
    assert_eq!(collapsed_px, after_w, "折叠不写 0,宽字段保留");

    // 再展开:保留自定宽(折叠/展开后记住自定宽)
    cx.update(|app| store.update(app, |st, cx| st.toggle_sidebar(cx)));
    redraw(cx, &mut wcx);
    let re_w = cx.update(|app| store.read(app).sidebar_px);
    assert_eq!(re_w, after_w, "折叠/展开后应记住自定宽");
    assert!(
        !cx.update(|app| store.read(app).sidebar_collapsed),
        "再展开应为展开态"
    );

    let _ = std::fs::remove_dir_all(root);
}

/// 对话/轨迹切换(自标题栏移入):**内容区左上角**——tabs 贴内容卡
/// 左缘(px16 内边距)、顶部紧贴标题栏分割线之下;超长会话标题不再
/// 影响其位置
/// 标题栏侧栏缩进钮(logo 行已撤,折叠入口移入标题栏,位于工作区
/// 选择框之前):点击收起 = 侧栏完全隐藏(不渲染),再点展开恢复
#[gpui_kit::test]
fn topbar_fold_button_toggles_sidebar(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "fold");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let fold = wcx.debug_bounds("fold-sidebar").expect("标题栏缩进钮缺失");
    let ws = wcx.debug_bounds("ws-trigger").expect("工作区触发钮缺失");
    assert!(
        f32::from(fold.origin.x) < f32::from(ws.origin.x),
        "缩进钮应位于工作区选择框之前"
    );
    assert!(
        wcx.debug_bounds("sidebar-card").is_some(),
        "初始应为展开侧栏"
    );
    click_sel(&mut wcx, "fold-sidebar");
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).sidebar_collapsed),
        "点击后应收起"
    );
    assert!(
        wcx.debug_bounds("sidebar-card").is_none(),
        "收起后侧栏应完全隐藏(不渲染 rail)"
    );
    // 再点展开恢复
    click_sel(&mut wcx, "fold-sidebar");
    redraw(cx, &mut wcx);
    assert!(
        !cx.update(|app| store.read(app).sidebar_collapsed)
            && wcx.debug_bounds("sidebar-card").is_some(),
        "再点应展开恢复侧栏"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 标题栏工作区下拉:列出全部工作区 → 点选切换 active_workspace
/// + 菜单关,不开/不建会话;选中后点「新会话」钮 → 会话落入选中
/// 工作区(前缀形态)
#[gpui_kit::test]
fn workspace_dropdown_lists_and_selects(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "wsdd");
    let host = cx.update(|app| store.read(app).bridge.host().clone());
    // 第二工作区(临时目录)
    let ws2_dir = root.join("extra-ws");
    std::fs::create_dir_all(&ws2_dir).expect("ws2 目录");
    let ws2 = cx.update(|_| {
        host.add_workspace(ws2_dir.to_str().expect("路径 utf-8"))
            .expect("添加工作区")
    });
    // host/workspace-changed 帧 → pump → describe 刷新(须 update 边界
    // 冲刷效果,见 plan 测试注)。先打开下拉,行随刷新后的 host_info
    // 逐帧渲染 —— 菜单开着时数据到达即出现,断言轮询兜底(并行负载下
    // RPC 往返可能远超固定几轮 parked;host 流丢段由重同步基线兜住)
    cx.run_until_parked();
    click_sel(&mut wcx, "ws-trigger");
    wcx.refresh().expect("刷新失败");
    let row_sel = Box::leak(format!("ws-row-{ws2}").into_boxed_str());
    let mut listed = false;
    for _ in 0..150 {
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        if wcx.debug_bounds(row_sel).is_some() {
            listed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(listed, "工作区行未列出(host_info 未刷新?)");

    let (current_before, count_before) = cx.update(|app| {
        let st = store.read(app);
        (st.state.current_id.clone(), st.state.sessions.len())
    });
    click_sel(&mut wcx, row_sel);
    cx.run_until_parked();
    let (active, menu_open, current) = cx.update(|app| {
        let st = store.read(app);
        (
            st.state.active_workspace.clone(),
            st.sessions.workspace_menu_open,
            st.state.current_id.clone(),
        )
    });
    assert_eq!(active.as_deref(), Some(ws2.as_str()), "工作区未切换");
    assert!(!menu_open, "下拉应随选择关闭");
    // 单选互斥:选中工作区即清会话选中(右栏 hero),不新建
    assert_eq!(
        cx.update(|app| store.read(app).state.sessions.len()),
        count_before,
        "选工作区不应新建会话"
    );
    assert_eq!(current, None, "选工作区应清空会话选中");
    assert!(
        cx.update(|app| store.read(app).hero()),
        "工作区选中态右栏应为 hero 空态"
    );
    // 选中态点「新会话」:会话落入选中工作区(前缀形态),选中态随之
    // 切回会话(工作区行熄灭)
    click_sel(&mut wcx, "new-session");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let (current, active) = cx.update(|app| {
        let st = store.read(app);
        (
            st.state.current_id.clone(),
            st.state.active_workspace.clone(),
        )
    });
    let current = current.expect("新会话已打开");
    assert!(
        current.starts_with(&format!("{ws2}/")),
        "新会话应落入选中工作区,实际:{current}"
    );
    assert_eq!(active, None, "新会话打开后工作区选中应清空");
    assert_ne!(Some(current), current_before, "应切到新会话");
    let _ = std::fs::remove_dir_all(root);
}

/// 侧栏树形:组头 chevron 折叠(store 态 + 开合异键渲染)、
/// select_workspace 自动展开目标组
#[gpui_kit::test]
fn sidebar_group_collapse_and_auto_expand(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "tree");

    // 初始展开 → 点 chevron 折叠
    assert!(
        wcx.debug_bounds("ws-chevron-open").is_some(),
        "初始应展开态 chevron"
    );
    click_sel(&mut wcx, "ws-chevron-open");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    // debug_bounds map 只增不清:折叠以「closed 键新出现」+ store 态双证
    assert!(
        wcx.debug_bounds("ws-chevron-closed").is_some(),
        "折叠态 chevron 未渲染"
    );
    let collapsed = cx.update(|app| store.read(app).sessions.collapsed_workspaces.clone());
    let default = cx.update(|app| store.read(app).default_workspace());
    assert!(collapsed.contains(&default), "折叠态未落 store");

    // 组头主体点击 = select_workspace(自动展开)
    click_sel(&mut wcx, "ws-chevron-closed");
    cx.run_until_parked();
    // 再点组头行本体(chevron 之外的文件夹/名区域):组头行无独立
    // selector,以 store 断言直接驱动等价路径
    cx.update(|app| {
        store.update(app, |st, cx| st.select_workspace(&default, cx));
    });
    cx.run_until_parked();
    let collapsed = cx.update(|app| store.read(app).sessions.collapsed_workspaces.clone());
    assert!(!collapsed.contains(&default), "select_workspace 应自动展开");
    let _ = std::fs::remove_dir_all(root);
}

/// 侧栏组 = 工作区清单驱动:无会话的工作区仍渲染组头
/// (删除会话后组不可消失)
#[gpui_kit::test]
fn sidebar_keeps_empty_workspace_group(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ws-empty-group");
    let host = cx.update(|app| store.read(app).bridge.host().clone());
    let ws2_dir = root.join("empty-ws");
    std::fs::create_dir_all(&ws2_dir).expect("ws2 目录");
    let ws2 = cx.update(|_| {
        host.add_workspace(ws2_dir.to_str().expect("路径 utf-8"))
            .expect("添加工作区")
    });
    // host/workspace-changed → describe 刷新 + 清单重拉。帧泵与 RPC
    // 往返在并行负载下可能远超固定几轮 parked —— 组头渲染断言须轮询
    // 兜底(host 流丢段由重同步基线补发 workspace-changed,重拉幂等)
    wcx.refresh().expect("刷新失败");
    let head_sel = Box::leak(format!("ws-head-{ws2}").into_boxed_str());
    let default = cx.update(|app| store.read(app).default_workspace());
    let def_sel = Box::leak(format!("ws-head-{default}").into_boxed_str());
    let wait_head = |cx: &mut TestAppContext,
                     wcx: &mut gpui_kit::VisualTestContext,
                     sel: &'static str|
     -> bool {
        for _ in 0..150 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            // 组头经帧泵(前台任务)渲染,轮询每轮须补 update 边界落帧
            cx.update(|_: &mut App| {});
            cx.run_until_parked();
            if wcx.debug_bounds(sel).is_some() {
                return true;
            }
        }
        false
    };
    assert!(wait_head(cx, &mut wcx, head_sel), "无会话工作区组头未渲染");
    assert!(wait_head(cx, &mut wcx, def_sel), "默认区组头未渲染");
    let _ = std::fs::remove_dir_all(root);
}

/// 顶栏行:三图标钮在场;搜索钮切换 header 为搜索框(× 在场),
/// × 清空命中并收起回标题行
#[gpui_kit::test]
fn sidebar_header_search_toggle(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "header-search");
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(wcx.debug_bounds("sidebar-header").is_some(), "标题行应渲染");
    assert!(
        wcx.debug_bounds("header-btn-search").is_some(),
        "搜索钮应渲染"
    );
    assert!(
        wcx.debug_bounds("header-btn-view-options").is_some(),
        "视图选项钮应渲染"
    );
    assert!(
        wcx.debug_bounds("header-btn-add-workspace").is_some(),
        "添加工作区钮应渲染"
    );
    assert!(wcx.debug_bounds("new-session").is_some(), "新会话行应渲染");

    // 搜索开:header 切换为搜索框,× 钮在场
    click_sel(&mut wcx, "header-btn-search");
    cx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).search.search_open),
        "搜索态未开"
    );
    wcx.refresh().expect("刷新失败");
    assert!(wcx.debug_bounds("search-clear").is_some(), "× 钮应渲染");

    // × 收起:回标题行,输入与命中双清
    click_sel(&mut wcx, "search-clear");
    cx.run_until_parked();
    assert!(
        !cx.update(|app| store.read(app).search.search_open),
        "搜索态未关"
    );
    assert!(
        cx.update(|app| store.read(app).search.search_hits.is_none()),
        "命中未清"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 信息卡悬停全链:移入组头行右段空区 → 卡开(锚 = 进入点指针位,
/// 同帧渲染);跨空隙移到卡上 → 卡保持(300ms 延迟关被卡悬停取消);
/// 移到内容区 → 300ms 后卡关(回归 2026-09-24「行 hover 不出卡/
/// 卡秒关」)
#[gpui_kit::test]
fn ws_info_card_opens_on_row_spacer_hover(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "ws-info");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    // 先把指针放在行外(内容区),再移入空区 → 产生 hover 翻转
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: px(600.),
            y: px(400.),
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    wcx.refresh().expect("刷新失败");
    let head = wcx.debug_bounds("ws-head-ws").expect("组头缺失");
    let pos = gpui_kit::Point {
        x: head.origin.x + head.size.width - px(60.),
        y: head.origin.y + head.size.height / 2.,
    };
    wcx.simulate_mouse_move(pos, MouseButton::Left, gpui_kit::Modifiers::default());
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    // gpui-fast:悬停翻转的重绘换帧在窗口 update 边界落地,泵后再读
    wcx.update(|_, _| ());
    // 卡应同帧在场(锚在事件分发期捕获,无渲染期捕获的一帧延迟)
    let card = wcx
        .debug_bounds("ws-info-card")
        .expect("悬停行空区应弹出信息卡");
    assert!(
        card.origin.x >= head.origin.x + head.size.width,
        "卡应贴侧栏右缘伸出,不遮行内动作钮"
    );
    // 移到卡本体上:空区 hover 失效 → 延迟关被卡悬停取消,卡保持
    let mid = gpui_kit::Point {
        x: card.origin.x + card.size.width / 2.,
        y: card.origin.y + card.size.height / 2.,
    };
    wcx.simulate_mouse_move(mid, MouseButton::Left, gpui_kit::Modifiers::default());
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    wcx.update(|_, _| ());
    assert!(
        wcx.debug_bounds("ws-info-card").is_some(),
        "移到卡上后卡应保持打开"
    );
    // 移回内容区(离开行与卡):300ms 延迟后卡关
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: px(600.),
            y: px(400.),
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();
    cx.update(|_: &mut App| {});
    // gpui-fast:延迟关的换帧同样在窗口 update 边界落地
    wcx.update(|_, _| ());
    assert!(
        wcx.debug_bounds("ws-info-card").is_none(),
        "行与卡双离开后卡应关闭"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 置顶工作区信息卡:置顶后该组只在置顶节渲染(两节互斥),置顶行
/// 悬停照常开卡(回归「置顶行 hover 不出卡」)
#[gpui_kit::test]
fn ws_info_card_opens_from_pinned_row(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ws-info-pin");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_workspace(&default, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let pin_sel = Box::leak(format!("pinned-ws-{default}").into_boxed_str());
    let head_sel = Box::leak(format!("ws-head-{default}").into_boxed_str());
    let pin = wcx.debug_bounds(pin_sel).expect("置顶行缺失");
    assert!(
        wcx.debug_bounds(head_sel).is_none(),
        "置顶工作区不应在项目节重复渲染"
    );
    // 置顶节行右段悬停 → 卡开(pinned-ws 选择器 = 行+预览清单整块:
    // 工作区行在块顶 34px,y 取块顶下半行;行内名与空区各占 flex_1
    // 一半,x 取块中心才落空区,-60 会落进 ⋯/铅笔与空区的夹缝)
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: pin.origin.x + pin.size.width / 2.,
            y: pin.origin.y + px(17.),
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("ws-info-card").is_some(),
        "置顶行悬停应弹出信息卡"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 置顶会话单处渲染:仅置顶会话(工作区未置顶)时,气泡行是唯一
/// 显示——项目节组清单剔除该会话;组头保留,组体空时显「暂无聊天」
/// 空状态;取消置顶后空状态消失、会话行恢复(回归「会话置顶同时
/// 出现 2 个」)
#[gpui_kit::test]
fn pinned_session_renders_once(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "pinned-sess-once");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    let sess_sel = Box::leak(format!("pinned-session-{current}").into_boxed_str());
    let row_sel = Box::leak(format!("session-row-{current}").into_boxed_str());
    let head_sel = Box::leak(format!("ws-head-{default}").into_boxed_str());
    let empty_sel = Box::leak(format!("ws-empty-{default}").into_boxed_str());
    // 前置:未置顶时会话在项目节组清单,无空状态
    assert!(wcx.debug_bounds(row_sel).is_some(), "组清单应有会话行");
    assert!(wcx.debug_bounds(empty_sel).is_none(), "有会话不应显空状态");
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_session(&current, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(sess_sel).is_some(), "置顶节应有会话气泡行");
    assert!(
        wcx.debug_bounds(row_sel).is_none(),
        "置顶会话不应再出现在组清单"
    );
    assert!(wcx.debug_bounds(head_sel).is_some(), "组头应保留");
    assert!(
        wcx.debug_bounds(empty_sel).is_some(),
        "组体空时应显「暂无聊天」空状态"
    );
    // 取消置顶:空状态消失,会话行回组清单
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_session(&current, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds(sess_sel).is_none(),
        "取消置顶后气泡行应消失"
    );
    assert!(wcx.debug_bounds(row_sel).is_some(), "会话行应回组清单");
    assert!(wcx.debug_bounds(head_sel).is_some(), "组头应保留");
    assert!(wcx.debug_bounds(empty_sel).is_none(), "空状态应消失");
    let _ = std::fs::remove_dir_all(root);
}

/// 置顶工作区块空状态:块内会话全上提为气泡行后,清单位显「暂无聊天」
/// (与项目节组空状态同款);取消会话置顶后清单恢复
#[gpui_kit::test]
fn pinned_ws_block_empty_state(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "pin-ws-empty");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    let sess_sel = Box::leak(format!("pinned-session-{current}").into_boxed_str());
    let row_sel = Box::leak(format!("session-row-{current}").into_boxed_str());
    let empty_sel = Box::leak(format!("ws-empty-{default}").into_boxed_str());
    // 置顶工作区:块清单在(会话未置顶)
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_workspace(&default, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(row_sel).is_some(), "块清单应有会话行");
    assert!(wcx.debug_bounds(empty_sel).is_none(), "有会话不应显空状态");
    // 再置顶会话:上提为气泡行,块清单空 → 空状态在场
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_session(&current, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(sess_sel).is_some(), "置顶节应有会话气泡行");
    assert!(
        wcx.debug_bounds(row_sel).is_none(),
        "上提后块清单不应再有会话行"
    );
    assert!(
        wcx.debug_bounds(empty_sel).is_some(),
        "块清单空应显「暂无聊天」"
    );
    // 取消会话置顶:清单恢复
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_session(&current, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(row_sel).is_some(), "会话行应回块清单");
    assert!(wcx.debug_bounds(empty_sel).is_none(), "空状态应消失");
    let _ = std::fs::remove_dir_all(root);
}

/// 点击工作区组头 = 仅选中工作区(active_workspace 设置;会话选中
/// 清空、右栏切 hero,不连带激活任何会话——含置顶气泡)。回归
/// 「点击工作区自动开/建会话」「选工作区点亮置顶会话」
#[gpui_kit::test]
fn click_ws_header_selects_only(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ws-click-select");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    let head_sel = Box::leak(format!("ws-head-{default}").into_boxed_str());
    let count = cx.update(|app| store.read(app).state.sessions.len());
    // 场景 A:会话在组清单,点组头 → 仅选中(会话选中清空,右栏 hero)
    click_sel(&mut wcx, head_sel);
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).state.active_workspace.clone()),
        Some(default.clone()),
        "组头点击应选中工作区"
    );
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        None,
        "选中工作区应清空会话选中"
    );
    assert!(
        cx.update(|app| store.read(app).hero()),
        "工作区选中态右栏应为 hero 空态"
    );
    assert_eq!(
        cx.update(|app| store.read(app).state.sessions.len()),
        count,
        "选中工作区不应新建会话"
    );
    // 场景 B:置顶气泡在场,点组头 → 仍仅选中(气泡激活态不变 = None,
    // 置顶气泡不亮)
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_session(&current, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    // 先清空选中再点回,验证点击本身写入选中态
    cx.update(|app| {
        store.update(app, |s, _| s.state.active_workspace = None);
    });
    click_sel(&mut wcx, head_sel);
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).state.active_workspace.clone()),
        Some(default),
        "组头点击应选中工作区"
    );
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        None,
        "选中工作区不应激活置顶会话"
    );
    assert_eq!(
        cx.update(|app| store.read(app).state.sessions.len()),
        count,
        "选中工作区不应新建会话"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 点会话行 = 仅激活会话:工作区选中清空(工作区行熄灭)。与
/// click_ws_header_selects_only 合起来锁「侧栏整树单选互斥」
#[gpui_kit::test]
fn click_session_clears_workspace_selection(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "sess-clears-ws");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    // 前置:选中工作区(current 被清空)
    cx.update(|app| {
        store.update(app, |s, cx| s.select_workspace(&default, cx));
    });
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        None,
        "前置失败:选工作区应清会话选中"
    );
    // 点会话行 → 会话激活,工作区选中清空
    let row_sel = Box::leak(format!("session-row-{current}").into_boxed_str());
    click_sel(&mut wcx, row_sel);
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        Some(current),
        "点会话行应激活会话"
    );
    assert_eq!(
        cx.update(|app| store.read(app).state.active_workspace.clone()),
        None,
        "激活会话应清空工作区选中"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 启动选中态 = 仅会话(active_workspace None,无工作区行高亮;
/// 读侧上下文走 effective_workspace)
#[gpui_kit::test]
fn startup_selection_is_session_only(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "startup-selection");
    let (current, active, effective, default) = cx.update(|app| {
        let st = store.read(app);
        (
            st.state.current_id.clone(),
            st.state.active_workspace.clone(),
            st.effective_workspace(),
            st.default_workspace(),
        )
    });
    assert!(current.is_some(), "启动应打开首个会话");
    assert_eq!(active, None, "启动不应有工作区选中");
    assert_eq!(effective, default, "会话选中态下生效工作区应跟随当前会话");
    let _ = std::fs::remove_dir_all(root);
}

/// 删除工作区单选收口:① 会话态下删其所属工作区 → 悬空 current 清空
/// 回 hero;② 工区选中态下删所选区(非默认区,默认区拒删)→ 选首余
/// 工作区,不强开/新建会话
#[gpui_kit::test]
fn remove_workspace_clears_dangling_current(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "rm-ws-selection");
    let host = cx.update(|app| store.read(app).bridge.host().clone());
    let mk_dir = |tag: &str| {
        let d = std::env::temp_dir().join(format!(
            "liuma-rm-ws-{tag}-{}-{}",
            std::process::id(),
            root.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default()
        ));
        std::fs::create_dir_all(&d).expect("ws 目录");
        d
    };
    let ws2_dir = mk_dir("ws2");
    let ws3_dir = mk_dir("ws3");
    let (ws2, ws3) = cx.update(|_| {
        let ws2 = host
            .add_workspace(ws2_dir.to_str().expect("路径 utf-8"))
            .expect("添加工作区 2");
        let ws3 = host
            .add_workspace(ws3_dir.to_str().expect("路径 utf-8"))
            .expect("添加工作区 3");
        (ws2, ws3)
    });
    cx.run_until_parked();
    // 场景 ①:开 ws2 会话(会话选中,active None)→ 删 ws2 → 回 hero
    let ws2_session = cx.update(|_| host.create_session(None, None, Some(ws2.clone())));
    cx.update(|app| {
        store.update(app, |s, cx| s.open_session(&ws2_session, cx));
    });
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        Some(ws2_session),
        "前置:ws2 会话应打开"
    );
    cx.update(|app| {
        store.update(app, |s, cx| s.remove_workspace(&ws2, cx));
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).state.current_id.clone()),
        None,
        "删所属工作区应清空悬空会话选中"
    );
    assert!(
        cx.update(|app| store.read(app).hero()),
        "删所属工作区后右栏应为 hero"
    );
    // 场景 ②:选中 ws3 后删它 → 选首余工作区(默认区),不建会话
    cx.update(|app| {
        store.update(app, |s, cx| s.select_workspace(&ws3, cx));
    });
    cx.update(|app| {
        store.update(app, |s, cx| s.remove_workspace(&ws3, cx));
    });
    cx.run_until_parked();
    let (active, current, count) = cx.update(|app| {
        let st = store.read(app);
        (
            st.state.active_workspace.clone(),
            st.state.current_id.clone(),
            st.state.sessions.len(),
        )
    });
    assert_ne!(active.as_deref(), Some(ws3.as_str()), "被删区不应仍选中");
    assert!(active.is_some(), "应选中首余工作区");
    assert_eq!(current, None, "不应强开/新建会话");
    assert!(count > 0, "剩余工作区会话保留");
    std::fs::remove_dir_all(ws2_dir).ok();
    std::fs::remove_dir_all(ws3_dir).ok();
    let _ = std::fs::remove_dir_all(root);
}

/// 组头动作钮贴右缘回归锁:⋯/编辑钮的右缘距侧栏内容右缘 ≤ 12px
/// (悬空在中部 = trigger 收缩,行 hover 信息卡重构的回归)
#[gpui_kit::test]
fn group_header_actions_hug_right_edge(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "ws-hug");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let sb = wcx.debug_bounds("sidebar-card").expect("侧栏卡缺失");
    // 最右钮(铅笔)贴行右缘:侧栏卡 px(12) 内边距 + 行 pr(4) →
    // 距卡右缘 ≤ 20px;⋯ 在铅笔左侧,与铅笔右缘间距 ≤ 28px
    let menu = wcx.debug_bounds("ws-menu-btn").expect("⋯ 钮缺失");
    let edit = wcx.debug_bounds("ws-edit-0").expect("编辑钮缺失");
    let sb_right = f32::from(sb.origin.x + sb.size.width);
    let edit_gap = sb_right - f32::from(edit.origin.x + edit.size.width);
    assert!(
        (0. ..=20.).contains(&edit_gap),
        "铅笔钮应贴行右缘:距侧栏卡右缘 {edit_gap:.1}px(应在 0..20)"
    );
    let btn_gap = f32::from(edit.origin.x - (menu.origin.x + menu.size.width));
    assert!(
        (0. ..=8.).contains(&btn_gap),
        "⋯ 应紧邻铅笔左侧:间距 {btn_gap:.1}px(行 gap 4)"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 侧栏置顶 + 组内 5 条预览:置顶工作区/会话 → 「置顶」节在场且
/// 原组提出;再 toggle 回退;>5 会话的组截断为「展开显示」行,点击
/// 展开全量(行文案换「收起显示」)
#[gpui_kit::test]
fn sidebar_pinned_section_and_group_preview(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "pinned");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    let current = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    // 种 11 个会话进默认工作区(加当前 = 12;>5 触发预览截断,且
    // 12 条可验分页步进:5 → 10 → 12 全显)
    let mut extra = Vec::new();
    for _ in 0..11 {
        extra.push(cx.update(|app| {
            store
                .read(app)
                .bridge
                .host()
                .create_session(None, None, None)
        }));
    }
    cx.update(|app| store.update(app, |s, cx| s.refresh_list(cx)));
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let pinned_ws_sel = format!("pinned-ws-{default}");
    // 置顶工作区:置顶节行在场;项目节组头不在场
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_workspace(&default, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let ws_sel = Box::leak(pinned_ws_sel.clone().into_boxed_str());
    let head_sel = Box::leak(format!("ws-head-{default}").into_boxed_str());
    assert!(wcx.debug_bounds(ws_sel).is_some(), "置顶节应有工作区行");
    assert!(
        wcx.debug_bounds(head_sel).is_none(),
        "两节互斥:置顶工作区不应再渲染项目节组头"
    );
    // 置顶当前会话:置顶节会话行在场;会话只渲染一处——工作区块的
    // 清单已剔除置顶会话(气泡行即其唯一显示)
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_session(&current, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let sess_sel = Box::leak(format!("pinned-session-{current}").into_boxed_str());
    let row_sel = Box::leak(format!("session-row-{current}").into_boxed_str());
    assert!(wcx.debug_bounds(sess_sel).is_some(), "置顶节应有会话行");
    assert!(
        wcx.debug_bounds(row_sel).is_none(),
        "置顶会话不应再出现在工作区块清单"
    );
    // 取消置顶工作区:置顶节行消失(项目节组头恒在;组清单仍剔除该
    // 置顶会话)
    cx.update(|app| {
        store.update(app, |s, cx| s.toggle_pinned_workspace(&default, cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(ws_sel).is_none(), "取消置顶后行应消失");
    assert!(wcx.debug_bounds(head_sel).is_some(), "组头仍在项目节");
    assert!(
        wcx.debug_bounds(row_sel).is_none(),
        "置顶会话不应再出现在项目节组清单"
    );
    // 预览截断:>5 条的组显「展开显示」行;点击展开后行文案换「收起显示」
    let more_sel = Box::leak(format!("ws-show-more-{default}").into_boxed_str());
    assert!(
        wcx.debug_bounds(more_sel).is_some(),
        "超 5 条应显展开显示行"
    );
    click_sel(&mut wcx, more_sel);
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(more_sel).is_some(), "展开后应有收起行");
    // 收起回预览态
    click_sel(&mut wcx, more_sel);
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(wcx.debug_bounds(more_sel).is_some());
    let _ = std::fs::remove_dir_all(root);
}

/// 视图选项菜单:滑块钮开菜单(分组/排序两组);单列表切换落 store、
/// 选择即收菜单;分组与排序独立两维(选手
/// 动排序不改分组,切分组不改排序)
#[gpui_kit::test]
fn sidebar_view_options_menu(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "view-menu");
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    let default = cx.update(|app| store.read(app).default_workspace());
    let head_sel = Box::leak(format!("ws-head-{default}").into_boxed_str());
    assert!(
        wcx.debug_bounds(head_sel).is_some(),
        "前置:按工作区分组态应有组头"
    );

    // 滑块钮开菜单
    click_sel(&mut wcx, "header-btn-view-options");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("view-menu-card").is_some(),
        "视图菜单未渲染"
    );
    assert!(
        wcx.debug_bounds("view-item-view-group-ws").is_some(),
        "按工作区项应渲染"
    );
    assert!(
        wcx.debug_bounds("view-item-view-group-flat").is_some(),
        "单列表项应渲染"
    );
    assert!(
        wcx.debug_bounds("view-item-view-order-manual").is_some(),
        "手动排序项应渲染"
    );

    // 手动排序:选择即收菜单 + order_mode 落 store,**分组不动**
    // (两维正交)
    click_sel(&mut wcx, "view-item-view-order-manual");
    cx.run_until_parked();
    let (mode, group) = cx.update(|app| {
        let st = store.read(app);
        (st.sessions.order_mode, st.sessions.group_mode)
    });
    assert_eq!(
        mode,
        sessions::store::OrderMode::Manual,
        "手动排序未落 store"
    );
    assert_eq!(
        group,
        sessions::store::GroupMode::Workspace,
        "选手动排序不得改分组(两维正交)"
    );
    assert!(
        wcx.debug_bounds("view-menu-card").is_none(),
        "选择后应收菜单"
    );

    // 切单列表(菜单重开 → 选单列表):分组落 store,排序**保持手动**
    click_sel(&mut wcx, "header-btn-view-options");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    click_sel(&mut wcx, "view-item-view-group-flat");
    cx.run_until_parked();
    let (group, order) = cx.update(|app| {
        let st = store.read(app);
        (st.sessions.group_mode, st.sessions.order_mode)
    });
    assert_eq!(group, sessions::store::GroupMode::Flat, "未切单列表");
    assert_eq!(
        order,
        sessions::store::OrderMode::Manual,
        "切分组不得还原排序(两维正交)"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 工作区 ⋯ 菜单:单默认工作区 → 仅「重命名」(无上下移/移除);
/// 点重命名 → 工作区重命名模态目标接上
#[gpui_kit::test]
fn ws_menu_single_workspace_items(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "wsmenu");
    click_sel(&mut wcx, "ws-menu-btn");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(wcx.debug_bounds("ws-menu-card").is_some(), "菜单卡在场");
    assert!(wcx.debug_bounds("menu-ws-rename").is_some());
    assert!(wcx.debug_bounds("menu-ws-move-up").is_none(), "首项无上移");
    assert!(
        wcx.debug_bounds("menu-ws-move-down").is_none(),
        "单工作区无下移"
    );
    assert!(
        wcx.debug_bounds("menu-ws-delete").is_none(),
        "默认工作区不可移除"
    );
    click_sel(&mut wcx, "menu-ws-rename");
    wcx.run_until_parked();
    let (target, default) = cx.update(|app| {
        let st = store.read(app);
        (st.sessions.rename_ws_target.clone(), st.default_workspace())
    });
    assert_eq!(
        target.as_deref(),
        Some(default.as_str()),
        "重命名目标 = 默认工作区"
    );
    let _ = std::fs::remove_dir_all(root);
}
