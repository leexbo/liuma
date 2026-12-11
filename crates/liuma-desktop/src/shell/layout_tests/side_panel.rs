//! 右栏面板:标签 / 加号菜单、文件树与预览、交付卡、拖宽协商、折叠条

use super::support::*;
use super::*;

/// 面板拖宽协商:窄于 PANEL_MIN(540,320→640 实测
/// 过宽→终值 540)就地抬到下限 → 加宽越过当前形态上限时自动收左栏
/// (280→56)→ 继续加宽至新上限。以 store 动作直接驱动(viewport 经
/// begin 固定;2000 视口:展开态上限 = 2000−280−748 = 972,收起态 =
/// 2000−0−748 = 1196;面板默认 = 下限 540)
#[gpui_kit::test]
fn panel_resize_negotiation_collapses_sidebar(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "panel-nego");
    let viewport = 2000.;
    // 阶段0:向右拖缩窄(want = 540−400 < 0)→ 就地抬到下限 540,不收左栏
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.toggle_panel(cx);
            st.panel_resize_begin(1000., viewport, cx);
            st.panel_resize_move(1400., cx);
        });
    });
    let px0 = cx.update(|app| store.read(app).panel_px);
    assert!(
        (px0 - 540.).abs() < 1.,
        "窄于下限应抬到 PANEL_MIN,px0={px0}"
    );
    assert!(
        !cx.update(|app| store.read(app).sidebar_collapsed),
        "触下限不越上限,不应收左栏"
    );
    // 阶段1:加宽到 want 860(cursor 680;972 上限内)→ 面板随动,左栏不动
    cx.update(|app| {
        store.update(app, |st, cx| st.panel_resize_move(680., cx));
    });
    let (collapsed1, px1) = cx.update(|app| {
        let s = store.read(app);
        (s.sidebar_collapsed, s.panel_px)
    });
    assert!((px1 - 860.).abs() < 1., "上限内面板随拖加宽,px1={px1}");
    assert!(!collapsed1, "阶段1内不应收起左栏");
    // 阶段2:继续加宽到 want 1260(> 972)→ 自动收左栏,面板 1252(新上限
    // = 2000 − 0(收起隐藏)− 748)
    cx.update(|app| {
        store.update(app, |st, cx| st.panel_resize_move(280., cx));
    });
    let (collapsed2, px2) = cx.update(|app| {
        let s = store.read(app);
        (s.sidebar_collapsed, s.panel_px)
    });
    assert!(collapsed2, "越上限应自动收起左栏");
    assert!((px2 - 1140.).abs() < 1., "收左栏后面板到协商上限,px2={px2}");
    let _ = std::fs::remove_dir_all(root);
}

/// 面板拖宽全链路(真鼠标事件链:把手 mousedown → 窗口级 move → up):
/// 加宽随动 → 越当前形态上限自动收左栏 → 抬起收尾;渲染宽 = 协商宽
/// (无固定上限墙)。窗口 1600:展开态上限 572,收起态(隐藏)852。
#[gpui_kit::test]
fn panel_drag_widens_via_mouse_and_negotiates(cx: &mut TestAppContext) {
    let (store, wcx, root) = menu_harness(cx, "panel-drag");
    let mut wcx = wcx;
    wcx.simulate_resize(gpui_kit::size(px(1600.), px(1000.)));
    wcx.run_until_parked();
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();

    // 打开面板 → 把手在场
    cx.update(|app| {
        store.update(app, |st, cx| st.toggle_panel(cx));
    });
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();
    let handle = wcx.debug_bounds("panel-resize").expect("拖宽把手应在场");
    let start = gpui_kit::point(
        handle.origin.x + handle.size.width / 2.,
        handle.origin.y + handle.size.height / 2.,
    );

    // 面板默认 = 下限 540。按下 → 左移 100(want 640 > 展开态上限 572)
    // → 自动收左栏,面板 640(≤ 收起态上限 796)
    wcx.simulate_mouse_down(start, MouseButton::Left, gpui_kit::Modifiers::default());
    wcx.run_until_parked();
    wcx.refresh().expect("按下后刷新失败");
    wcx.run_until_parked();
    wcx.simulate_mouse_move(
        gpui_kit::point(start.x - px(100.), start.y),
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    let (px1, collapsed) = cx.update(|app| {
        let s = store.read(app);
        (s.panel_px, s.sidebar_collapsed)
    });
    assert!((px1 - 640.).abs() < 1., "面板随拖加宽到 640,px1={px1}");
    assert!(collapsed, "越展开态上限应自动收起左栏");

    // 继续左移至 want 840(≤ 收起态上限 852):上限内随动(收起侧栏
    // 不占宽,可再宽 56)
    wcx.simulate_mouse_move(
        gpui_kit::point(start.x - px(300.), start.y),
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.refresh().expect("拖拽中刷新失败");
    wcx.run_until_parked();
    let (collapsed2, px2) = cx.update(|app| {
        let s = store.read(app);
        (s.sidebar_collapsed, s.panel_px)
    });
    assert!(collapsed2, "左栏应保持收起");
    assert!((px2 - 740.).abs() < 1., "面板随动到协商上限 740,px2={px2}");
    let col = wcx.debug_bounds("right-panel").expect("面板列应渲染");
    assert!(
        (col.size.width - px(px2)).abs() < px(1.),
        "渲染宽应等于协商宽(无固定上限墙),col={col:?} px2={px2}"
    );

    // 抬起 → 拖拽态收尾(锚点清位)
    wcx.simulate_mouse_up(
        gpui_kit::point(start.x - px(300.), start.y),
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).panel_resize_anchor)
            .is_none(),
        "抬起应结束拖宽"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 最窄窗口(960×640 = window_min_size)布局协商(面板开着
/// 拖到最窄,导航轨/滚动条双双漂进内容区——面板列 flex_shrink_0 固定
/// 意愿宽不让位,聊天列被压破 MIN_COL)。回归口径:面板渲染宽必须真
/// 让位 = min(意愿宽, viewport − 侧栏 − MIN_COL) 且不让位到负数;
/// 聊天列拿足下限;宽窗行为不变。
#[gpui_kit::test]
fn narrow_window_panel_yields_and_column_holds(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "narrow-win");
    // 离开 hero 态 + 内容明显可滚(导航轨显示条件 = 有锚点且
    // scrollable > 视口 1/4):注入多条长消息
    cx.update(|app| {
        store.update(app, |st, cx| {
            use crate::features::chat::projection::{ChatNode, ChatState};
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            for ix in 0..4 {
                chat.nodes.push(ChatNode::User {
                    key: format!("user:{ix}"),
                    text: big_md(&format!("窄窗布局 {ix}")),
                    images: vec![],
                    files: Vec::new(),
                    time: 0,
                });
            }
            st.state.chats.insert(id, chat);
            cx.notify();
        })
    });
    let resize = |wcx: &mut gpui_kit::VisualTestContext, w: f32| {
        wcx.simulate_resize(gpui_kit::size(px(w), px(640.)));
        wcx.run_until_parked();
        wcx.refresh().expect("窗口刷新失败");
        wcx.run_until_parked();
    };
    let open_panel = |cx: &mut TestAppContext, store: &Entity<AppStore>| {
        cx.update(|app| store.update(app, |st, cx| st.toggle_panel(cx)));
    };

    // 场景 A:960 窗 + 面板意愿 540:装不下面板让位下限(320)→ 面板
    // 整体让位隐藏(避免细条),内容区全宽,聊天列恒 748
    resize(&mut wcx, 960.);
    open_panel(cx, &store);
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("right-panel").is_none(),
        "960 窗装不下面板下限,面板应整体让位隐藏(不得压成细条)"
    );
    let card = wcx.debug_bounds("content-card").expect("内容区应渲染");
    assert!(
        (card.size.width - px(960.)).abs() < px(1.),
        "面板让位后内容区全宽,card={card:?}"
    );
    let rail = wcx.debug_bounds("nav-rail").expect("导航轨应渲染");
    assert!(
        (rail.origin.x - card.origin.x).abs() < px(1.),
        "导航轨应贴内容区左缘,rail.x={} card.x={}",
        rail.origin.x,
        card.origin.x
    );

    // 场景 B:同窗展开侧栏(280):960 − 280 < 860(CHAT_AREA_MIN)
    // → 侧栏同样自动让位隐藏;面板保持让位隐藏,聊天列恒 748
    // (回归锁:让位协商不得沿用在「到最小宽度继续压缩对话列」)
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.sidebar_collapsed = false;
            cx.notify();
        })
    });
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("sidebar-card").is_none(),
        "窄窗不足应自动隐藏左侧栏"
    );
    assert!(
        wcx.debug_bounds("right-panel").is_none(),
        "空间不足面板应保持让位隐藏"
    );
    let card_b = wcx.debug_bounds("content-card").expect("内容区应渲染");
    assert!(
        (card_b.size.width - px(960.)).abs() < px(1.),
        "内容区应全宽 960,card={card_b:?}"
    );
    let rail_b = wcx.debug_bounds("nav-rail").expect("导航轨应渲染");
    assert!(
        (rail_b.origin.x - card_b.origin.x).abs() < px(1.),
        "导航轨应贴内容区左缘"
    );

    // 场景 C:宽窗(1800)不变量:面板意愿 540 足额渲染,聊天列 748
    resize(&mut wcx, 1800.);
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.sidebar_collapsed = true;
            cx.notify();
        })
    });
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let panel_c = wcx.debug_bounds("right-panel").expect("宽窗面板应渲染");
    assert!(
        (panel_c.size.width - px(540.)).abs() < px(1.),
        "宽窗面板应足额 540,panel={panel_c:?}"
    );
    let card_c = wcx.debug_bounds("content-card").expect("内容区应渲染");
    assert!(
        (card_c.size.width - px(1800. - 540.)).abs() < px(1.),
        "宽窗内容区 = 视口 − 面板(收起侧栏不占宽),card={card_c:?}"
    );

    // 场景 D:1600 窗展开侧栏 + 面板打开:侧栏保持展开
    // (1600 − 280 ≥ 860 + 320),面板 ≥ 让位下限 320(此处 460),
    // 内容卡 = 侧栏 + 面板 + 对话列需求宽 = 860,列恒 748
    resize(&mut wcx, 1600.);
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.sidebar_collapsed = false;
            if !st.panel_open {
                st.toggle_panel(cx);
            }
        })
    });
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let panel_d = wcx.debug_bounds("right-panel").expect("面板列应渲染");
    assert!(
        panel_d.size.width >= px(metrics::PANEL_YIELD_MIN),
        "面板应保住让位下限 320,panel={panel_d:?}"
    );
    let card_d = wcx.debug_bounds("content-card").expect("内容区应渲染");
    assert!(
        (card_d.size.width - px(860.)).abs() < px(1.),
        "面板打开时内容卡 = 侧栏 + 面板 + 对话列需求宽,card={card_d:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 最窄窗「边槽」回归(锚点和滚动条侵入内容区域:
/// 960 窗侧栏展开、列吃满内容区——刻度叠在文字左缘、滚动
/// 条 thumb 压着文字右缘)。锁:消息列左缘须让过锚点带最宽刻度(起点
/// 24 + 激活 26),右缘须让开滚动条槽(content 右缘 − SCROLLBAR_GUTTER)。
#[gpui_kit::test]
fn narrow_window_gutters_keep_anchors_and_scrollbar_out_of_text(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "edge-gutters");
    // 多条长消息:内容可滚(导航轨显示)+ node-0 在场
    cx.update(|app| {
        store.update(app, |st, cx| {
            use crate::features::chat::projection::{ChatNode, ChatState};
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            for ix in 0..4 {
                chat.nodes.push(ChatNode::User {
                    key: format!("user:{ix}"),
                    text: big_md(&format!("边槽 {ix}")),
                    images: vec![],
                    files: Vec::new(),
                    time: 0,
                });
            }
            st.state.chats.insert(id, chat);
            cx.notify();
        })
    });
    wcx.simulate_resize(gpui_kit::size(px(960.), px(640.)));
    wcx.run_until_parked();
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();

    let card = wcx.debug_bounds("content-card").expect("内容区应渲染");
    // Bottom 对齐虚拟化:顶部行滚出视口不绘制,取任一在场行断言
    let row = (0..4)
        .find_map(|ix| wcx.debug_bounds(Box::leak(format!("node-{ix}").into_boxed_str())))
        .expect("至少一条消息行应在场");
    // 左槽:刻度最右缘(content 左 + 起点 24 + 激活宽 26)不得触文字
    let tick_right = card.origin.x + px(24. + 26.);
    assert!(
        row.origin.x >= tick_right,
        "锚点刻度侵入文字列:刻度右缘 {} ≥ 行左缘 {}",
        tick_right,
        row.origin.x
    );
    // 右槽:滚动条占位(content 右 − 槽宽)不得压文字
    let thumb_left = bounds_right(card) - px(metrics::SCROLLBAR_GUTTER_W);
    assert!(
        bounds_right(row) <= thumb_left,
        "滚动条侵入文字列:行右缘 {} > 滚动条槽左缘 {}",
        bounds_right(row),
        thumb_left
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 面板标签生命周期:开计划标签 → 标签条 +
/// 计划视图在场;关最后标签 → 空态快捷菜单在场且面板列不自动收;
/// 空态行点击 → 计划视图恢复
#[gpui_kit::test]
fn panel_tab_lifecycle_and_empty_menu(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "panel-tabs");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    use crate::shell::panel::PanelTab;
    // 开面板 + 计划标签(⇧⌘P/「+」/空态行/chat chip 最终都归此动作)
    cx.update(|app| {
        store.update(app, |st, cx| st.open_panel_tab(PanelTab::Plan, cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-tab-plan").is_some(),
        "标签条应有计划标签"
    );
    assert!(
        wcx.debug_bounds("panel-plan-view").is_some(),
        "计划视图应在场"
    );
    // 「+」紧随标签条之后(不挂右缘控制组)
    let tab = wcx.debug_bounds("panel-tab-plan").expect("计划标签应在场");
    let plus = wcx.debug_bounds("panel-plus").expect("「+」应在场");
    assert!(
        plus.origin.x >= tab.right() - px(2.) && plus.origin.x <= tab.right() + px(40.),
        "「+」应紧随标签条,tab.right={:?} plus.x={:?}",
        tab.right(),
        plus.origin.x
    );
    // 关掉最后标签 → 空态菜单;面板不自动收
    cx.update(|app| {
        store.update(app, |st, cx| st.close_panel_tab(PanelTab::Plan, cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-empty-menu").is_some(),
        "关最后标签应显空态菜单"
    );
    assert!(
        wcx.debug_bounds("panel-plus").is_none(),
        "空态头部不应有「+」(三轮:默认标题与加号撤除)"
    );
    assert!(
        wcx.debug_bounds("panel-empty-row-plan").is_some(),
        "空态清单应有计划行"
    );
    let col = wcx.debug_bounds("right-panel").expect("面板列应在场");
    assert!(col.size.width > px(0.), "关最后标签不应收面板");
    // 空态行点击 → 计划标签恢复
    click_sel(&mut wcx, "panel-empty-row-plan");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-plan-view").is_some(),
        "空态行点击应开计划标签"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 面板「+」菜单:空态头部无「+」(三轮撤除默认标题与加号);有标签后
/// 点「+」→ 清单卡在场;点「计划」项 → 激活,菜单自关
#[gpui_kit::test]
fn panel_plus_menu_opens_plan(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "panel-plus");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    // 空态(无标签):正文显空态清单,头部无「+」
    cx.update(|app| {
        store.update(app, |st, cx| st.toggle_panel(cx));
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-empty-menu").is_some(),
        "开面板无标签应显空态菜单"
    );
    assert!(
        wcx.debug_bounds("panel-plus").is_none(),
        "空态头部不应有「+」"
    );
    // 有标签后:「+」在标签条旁,点开清单
    cx.update(|app| {
        store.update(app, |st, cx| st.open_panel_tab(panel::PanelTab::Plan, cx));
    });
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "panel-plus");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-plus-menu").is_some(),
        "「+」应开视图清单菜单"
    );
    click_sel(&mut wcx, "panel-plus-item-plan");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-plan-view").is_some(),
        "点计划项应开计划标签"
    );
    assert!(
        wcx.debug_bounds("panel-plus-menu").is_none(),
        "点项后清单菜单应自关"
    );
    assert_eq!(
        cx.update(|app| store.read(app).panel_active_tab.clone()),
        Some(panel::PanelTab::Plan),
        "计划标签应激活"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 文件标签:「+」清单/空态清单收录 + 进出视图(轨迹同构回归锁)
#[gpui_kit::test]
fn panel_files_tab_listing_and_entry(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "panel-files");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    cx.update(|app| {
        store.update(app, |st, cx| st.open_panel_tab(panel::PanelTab::Plan, cx));
    });
    redraw(cx, &mut wcx);
    click_sel(&mut wcx, "panel-plus");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-plus-item-files").is_some(),
        "「+」清单应有文件项"
    );
    click_sel(&mut wcx, "panel-plus-item-files");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-tab-files").is_some(),
        "标签条应有文件标签"
    );
    assert!(
        wcx.debug_bounds("panel-files-view").is_some(),
        "文件视图应在面板内渲染"
    );
    assert_eq!(
        cx.update(|app| store.read(app).panel_active_tab.clone()),
        Some(panel::PanelTab::Files),
        "文件标签应激活"
    );
    // 关掉全部标签 → 空态清单有文件行;点行恢复
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.close_panel_tab(panel::PanelTab::Files, cx);
            st.close_panel_tab(panel::PanelTab::Plan, cx);
        });
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-empty-row-files").is_some(),
        "空态清单应有文件行"
    );
    click_sel(&mut wcx, "panel-empty-row-files");
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("panel-files-view").is_some(),
        "空态行点击应开文件标签"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 文件树内容链回归锁:工作区夹具 → 排序(目录优先/点开头混排)→
/// 点目录行惰性展开 → 点文件行开预览 tab(rel 路径、markdown 体渲染)
/// → 同路径重点不重复开
#[gpui_kit::test]
fn files_tree_listing_expansion_and_preview_open(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "files-tree");
    let ws = root.join("ws");
    std::fs::create_dir_all(ws.join("src")).expect("建夹具目录");
    std::fs::write(ws.join(".gitignore"), "target\n").expect("写 .gitignore");
    std::fs::write(ws.join("readme.md"), "# 标题\n\n正文一段。\n").expect("写 readme");
    std::fs::write(ws.join("zz-notes.txt"), "note line\n").expect("写 notes");
    std::fs::write(ws.join("src").join("main.rs"), "fn main() {}\n").expect("写 main.rs");
    cx.update(|app| {
        store.update(app, |st, cx| st.open_panel_tab(panel::PanelTab::Files, cx));
    });
    // 根层装载(异步):目录优先,组内 collator 序(.gitignore <
    // readme.md < zz-notes.txt)
    wait_bounds(cx, &mut wcx, "files-row-src");
    let order: Vec<(&str, f32)> = [
        "files-row-src",
        "files-row-.gitignore",
        "files-row-readme.md",
        "files-row-zz-notes.txt",
    ]
    .iter()
    .map(|sel| {
        (
            *sel,
            f32::from(
                wcx.debug_bounds(sel)
                    .unwrap_or_else(|| panic!("行应在场: {sel}"))
                    .origin
                    .y,
            ),
        )
    })
    .collect();
    for pair in order.windows(2) {
        assert!(
            pair[0].1 < pair[1].1,
            "{} 应排在 {} 之上",
            pair[0].0,
            pair[1].0
        );
    }
    // 点目录行 → 惰性装载子层
    click_sel(&mut wcx, "files-row-src");
    wait_bounds(cx, &mut wcx, "files-row-main.rs");
    // 点文件行 → 预览 tab(路径去根为 rel;markdown 默认渲染器)
    click_sel(&mut wcx, "files-row-readme.md");
    wait_bounds(cx, &mut wcx, "preview-markdown-body");
    let active = cx.update(|app| store.read(app).panel_active_tab.clone());
    assert!(
        matches!(
            active,
            Some(panel::PanelTab::Preview(ref p)) if p.path == std::path::Path::new("readme.md")
        ),
        "激活标签应为 readme.md 的预览,实际 {active:?}"
    );
    // 同路径重复开 = reveal 不重开
    let abs = ws.join("readme.md").display().to_string();
    cx.update(|app| {
        store.update(app, |st, cx| st.open_file_preview(&abs, None, cx));
    });
    cx.run_until_parked();
    let preview_tabs = cx.update(|app| {
        store
            .read(app)
            .panel_tabs
            .iter()
            .filter(|t| matches!(t, panel::PanelTab::Preview(_)))
            .count()
    });
    assert_eq!(preview_tabs, 1, "同路径重点应聚焦不重复开");
    let _ = std::fs::remove_dir_all(root);
}

/// 预览「打开方式」菜单 + wrap 开关显隐 + 不可预览空态回归锁:
/// markdown(候选 3)显菜单、不显 wrap;切代码(同 mode 保内容)后
/// wrap 出现;mp4 空候选 → unsupported 空态
#[gpui_kit::test]
fn preview_renderer_menu_wrap_and_unsupported(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "preview-menu");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建夹具目录");
    std::fs::write(ws.join("readme.md"), "# 标题\n\n正文。\n").expect("写 readme");
    std::fs::write(ws.join("movie.mp4"), b"\x00\x01mp4").expect("写 mp4");
    let open = |cx: &mut TestAppContext, name: &str| {
        let abs = ws.join(name).display().to_string();
        cx.update(|app| {
            store.update(app, |st, cx| st.open_file_preview(&abs, None, cx));
        });
    };
    // markdown:菜单在(markdown/code/text 三候选)、wrap 无(markdown
    // 不消费换行)
    open(cx, "readme.md");
    wait_bounds(cx, &mut wcx, "preview-markdown-body");
    assert!(
        wcx.debug_bounds("preview-renderer-menu").is_some(),
        "多候选应显示「打开方式」"
    );
    assert!(
        wcx.debug_bounds("preview-wrap").is_none(),
        "markdown 渲染器不应显示换行开关"
    );
    // 开菜单 → 切代码(同 mode:内容保留,体切代码行视图,wrap 出现)
    click_sel(&mut wcx, "preview-renderer-menu");
    wait_bounds(cx, &mut wcx, "preview-renderer-menu-card");
    click_sel(&mut wcx, "preview-renderer-item-code");
    wait_bounds(cx, &mut wcx, "preview-lines-body");
    assert!(
        wcx.debug_bounds("preview-wrap").is_some(),
        "代码渲染器应显示换行开关"
    );
    // 不可预览:空候选 → unsupported 空态(无菜单)
    open(cx, "movie.mp4");
    wait_bounds(cx, &mut wcx, "preview-unsupported");
    let _ = std::fs::remove_dir_all(root);
}

/// 变更提示条回归锁:装载后改文件(mtime+长度)→ 1s stat 轮询点亮
/// 提示条(只提示不自动重载)→「重新载入」恢复
#[gpui_kit::test]
fn preview_changed_bar_polls_mtime(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "preview-changed");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建夹具目录");
    let notes = ws.join("notes.txt");
    std::fs::write(&notes, "v1\n").expect("写 notes");
    let abs = notes.display().to_string();
    cx.update(|app| {
        store.update(app, |st, cx| st.open_file_preview(&abs, None, cx));
    });
    wait_bounds(cx, &mut wcx, "preview-lines-body");
    // 外部改写 → 轮询点亮提示条(1s 节拍;测试态 background timer 走
    // 虚拟时钟,advance_clock 推过节拍 + park 收敛)
    std::fs::write(&notes, "v2 with more content\n").expect("改写 notes");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(1100));
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("preview-changed-bar").is_some(),
        "改写后应显示「文件已更新」提示条"
    );
    // 重新载入 → 提示条消失、体恢复
    click_sel(&mut wcx, "preview-changed-reload");
    wait_bounds(cx, &mut wcx, "preview-lines-body");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("preview-changed-bar").is_none(),
        "重载后提示条应消失"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// ⇧⌘P 键绑定:无焦点直接按键 → 面板开 + 计划标签激活(键表经
/// bind_global_keys 与 main.rs 同源;action 无焦点回落 root 分派路径)
#[gpui_kit::test]
fn panel_plan_shortcut_binding(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "panel-hotkey");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    assert!(!cx.update(|app| store.read(app).panel_open), "初始面板应关");
    wcx.simulate_keystrokes(&format!("shift-{SECONDARY_MOD}-p"));
    redraw(cx, &mut wcx);
    let (open, active) = cx.update(|app| {
        let s = store.read(app);
        (s.panel_open, s.panel_active_tab.clone())
    });
    assert!(open, "⇧⌘P 应开面板");
    assert_eq!(active, Some(panel::PanelTab::Plan), "⇧⌘P 应激活计划标签");
    assert!(wcx.debug_bounds("panel-plan-view").is_some());
    let _ = std::fs::remove_dir_all(root);
}

/// 计划卡「查看」chip:注入计划节点 → chip 在场;点击 → 面板开 +
/// 计划标签激活(且不触发行展开)
#[gpui_kit::test]
fn plan_card_view_chip_opens_panel(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "plan-view-chip");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let sid = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话应在场");
    cx.update(|app| {
        store.update(app, |st, cx| {
            let chat = st.state.chats.entry(sid).or_default();
            chat.nodes.push(ChatNode::Plan {
                key: "plan:test-1".into(),
                plan: "# 计划\n\n1. 先做 A\n2. 再做 B".into(),
                status: chat::PlanStatus::Approved,
            });
            cx.notify();
        });
    });
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds("plan-view-chip-0").is_some(),
        "计划卡应有「查看」chip"
    );
    click_sel(&mut wcx, "plan-view-chip-0");
    redraw(cx, &mut wcx);
    let (open, active) = cx.update(|app| {
        let s = store.read(app);
        (s.panel_open, s.panel_active_tab.clone())
    });
    assert!(open, "点「查看」应开面板");
    assert_eq!(
        active,
        Some(panel::PanelTab::Plan),
        "点「查看」应激活计划标签"
    );
    assert!(
        wcx.debug_bounds("panel-plan-view").is_some(),
        "计划视图应渲染"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 面板开关归位:关态钮在标题栏;开态挪入面板头右缘
/// (原 ✕ 关闭钮撤除);点头部开关收起面板,开关回标题栏
#[gpui_kit::test]
fn panel_toggle_lives_in_header_when_open(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "panel-toggle-move");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    // 关态:标题栏有开关,面板列不渲染
    assert!(
        wcx.debug_bounds("panel-toggle").is_some(),
        "关态标题栏应有面板开关"
    );
    assert!(
        wcx.debug_bounds("right-panel").is_none(),
        "关态面板列不渲染"
    );
    // 打开:开关挪入面板头(位于面板列界内);✕ 关闭钮不再存在
    cx.update(|app| {
        store.update(app, |st, cx| st.toggle_panel(cx));
    });
    redraw(cx, &mut wcx);
    let rp = wcx.debug_bounds("right-panel").expect("面板列应渲染");
    let tb = wcx
        .debug_bounds("panel-toggle")
        .expect("开态面板头应有面板开关");
    assert!(
        tb.origin.x >= rp.origin.x,
        "开态开关应挪入面板头,tb.x={:?} rp.x={:?}",
        tb.origin.x,
        rp.origin.x
    );
    assert!(
        wcx.debug_bounds("panel-close").is_none(),
        "✕ 关闭钮应已撤除"
    );
    // 点头部开关 → 收起;开关回标题栏
    click_sel(&mut wcx, "panel-toggle");
    redraw(cx, &mut wcx);
    assert!(
        !cx.update(|app| store.read(app).panel_open),
        "点面板头开关应收起面板"
    );
    assert!(
        wcx.debug_bounds("panel-toggle").is_some(),
        "收起后开关应回标题栏"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 产物 chip 点击 = 右栏预览 tab 打开(阅读流不离开应用;2026-09-19
/// 真机反馈曾回落系统编辑器跳出应用——open_deliverable 旧体是
/// cx.open_with_system 直开,68a78cc 标称修复但实际只重排了无关签名,
/// 行为从未落地)。恒走预览:文件事后被删时预览桶立 unsupported 空态,
/// 不回退系统打开(测试宿主 open_with_system 为 unimplemented panic,
/// 亦锁死「永不系统打开」语义)。回归锚:open_deliverable 打开后
/// active tab 应为 Preview{path=产物 rel 路径}(UI 点击面见
/// deliverable_cards_render_and_open_preview)。
#[gpui_kit::test]
fn deliverable_chip_opens_preview_panel(cx: &mut TestAppContext) {
    let (store, _wcx, root) = menu_harness(cx, "deliverable-preview");
    // 工作区夹具 + ws_paths 注入(current_workspace_dir 兜底取 values().next())
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建 ws");
    std::fs::write(ws.join("report.md"), "# 报告\n\n产物正文\n").expect("写产物");
    let rel_path = "report.md";
    let abs = ws.join(rel_path);
    cx.update(|app| {
        store.update(app, |st, _| {
            st.sessions.ws_paths.insert("w".to_string(), ws.clone());
        });
    });

    // ① 工作区内产物 → 预览 tab,不落系统打开
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.open_deliverable(&abs.display().to_string(), cx)
        });
    });
    cx.run_until_parked();
    let active = cx.update(|app| store.read(app).panel_active_tab.clone());
    assert!(
        matches!(
            active,
            Some(panel::PanelTab::Preview(ref p))
                if p.path == std::path::Path::new(rel_path)
        ),
        "产物 chip 应打开右栏预览 tab(rel 路径),实际 {active:?}"
    );
    assert!(cx.update(|app| store.read(app).panel_open), "面板应展开");

    // ② 已被删的产物 → 仍走预览(unsupported 空态),不回退系统打开
    //    (若走 open_with_system,测试宿主 unimplemented panic 即失败)
    let tabs_before = cx.update(|app| store.read(app).panel_tabs.len());
    let ghost_rel = "ghost-deliverable.md";
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.open_deliverable(&ws.join(ghost_rel).display().to_string(), cx)
        });
    });
    cx.run_until_parked();
    let (tabs_after, active2) = cx.update(|app| {
        let st = store.read(app);
        (st.panel_tabs.len(), st.panel_active_tab.clone())
    });
    assert_eq!(tabs_before + 1, tabs_after, "被删产物应新开预览 tab");
    assert!(
        matches!(
            active2,
            Some(panel::PanelTab::Preview(ref p))
                if p.path == std::path::Path::new(ghost_rel)
        ),
        "被删产物应激活对应预览 tab(unsupported 空态),实际 {active2:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 交付卡片网格:TurnTail 带交付宣告 → 卡片渲染
/// (类型 tile + 文件名 + 描述 + 右缘分体钮);>4 折叠(幽灵格展开);
/// 整卡点击开预览;chevron 菜单在场且不落入卡预览(层叠断言)。
/// 主钮/菜单行不点击(会真启动应用)
#[gpui_kit::test]
fn deliverable_cards_render_and_open_preview(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "deliverable-cards");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建 ws");
    std::fs::write(ws.join("report.md"), "# 报告\n").expect("写产物");
    std::fs::write(ws.join("out.svg"), "<svg/>").expect("写 svg");
    cx.update(|app| {
        store.update(app, |st, _| {
            st.sessions.ws_paths.insert("w".to_string(), ws.clone());
        });
    });
    // 播放 opener 清单(测试面不走挂窗探测,见 opener_ensure_probed;
    // 分体钮 apps 空则不渲染)
    cx.update(|app| {
        store.update(app, |st, cx| {
            if st.opener.apps.is_empty() {
                st.opener.apps = probe::detect_apps();
                st.opener.selected = st.opener.apps.first().map(|a| a.id);
            }
            cx.notify();
        });
    });
    // 注入带 6 条交付的 TurnTail(>4 折叠路径)
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("有会话");
    cx.update(|app| {
        store.update(app, |st, cx| {
            let chat = st.state.chats.get_mut(&id).expect("chat 在场");
            chat.nodes.push(ChatNode::TurnTail {
                key: "turn-end:9".into(),
                aborted: false,
                turn: 1,
                ended_ms: 1_758_000_000_000,
                run_ms: 30_000,
                deliverables: vec![
                    // 宣告卡(交付层,60px)
                    Deliverable {
                        path: "report.md".into(),
                        description: Some("季度汇总".into()),
                        stat: None,
                        announced: true,
                    },
                    Deliverable {
                        path: "out.svg".into(),
                        description: Some("圆形图标".into()),
                        stat: Some((6, 0)),
                        announced: true,
                    },
                    // 变更行(变更层,紧凑;5 条走折叠路径)
                    Deliverable {
                        path: "a.rs".into(),
                        description: None,
                        stat: Some((3, 0)),
                        announced: false,
                    },
                    Deliverable {
                        path: "b.rs".into(),
                        description: None,
                        stat: Some((3, 0)),
                        announced: false,
                    },
                    Deliverable {
                        path: "c.rs".into(),
                        description: None,
                        stat: Some((3, 0)),
                        announced: false,
                    },
                    Deliverable {
                        path: "d.rs".into(),
                        description: None,
                        stat: Some((3, 0)),
                        announced: false,
                    },
                    Deliverable {
                        path: "e.rs".into(),
                        description: None,
                        stat: Some((3, 0)),
                        announced: false,
                    },
                ],
            });
            st.chat.chat_version += 1;
            cx.notify();
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();

    // 双组形态:宣告卡 2 张在场(60px);变更行折叠态显 4 条,
    // 第 5 条不渲染,轻量折叠开关在场
    assert!(
        wcx.debug_bounds("deliv-report.md").is_some(),
        "宣告卡(report)未渲染"
    );
    assert!(
        wcx.debug_bounds("deliv-out.svg").is_some(),
        "宣告卡(svg)未渲染"
    );
    assert!(
        wcx.debug_bounds("deliv-row-a.rs").is_some(),
        "变更行(a.rs)未渲染"
    );
    assert!(
        wcx.debug_bounds("deliv-row-e.rs").is_none(),
        "折叠态不应渲染第 5 条变更行"
    );
    assert!(
        wcx.debug_bounds("deliv-more-turn-end:9").is_some(),
        "折叠开关未渲染"
    );
    // 展开:5 条变更行全现
    click_sel(&mut wcx, "deliv-more-turn-end:9");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("deliv-row-e.rs").is_some(),
        "展开后第 5 条变更行应出现"
    );

    // 层叠:chevron 点击不落入卡预览(active tab 应为 None),
    // 且应用菜单开出(分体钮结构在场)
    click_sel(&mut wcx, "deliv-open-chev-1");
    let mut menu_open = false;
    for _ in 0..50 {
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        if wcx.debug_bounds("open-with-row-finder").is_some() {
            menu_open = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(menu_open, "交付卡分体钮菜单未开出");
    let active = cx.update(|app| store.read(app).panel_active_tab.clone());
    assert!(
        active.is_none(),
        "chevron 点击不得触发卡预览,实际 {active:?}"
    );

    // 整卡点击(out.svg)→ 预览 tab(chip 预览语义继承)
    click_sel(&mut wcx, "deliv-out.svg");
    cx.run_until_parked();
    let active = cx.update(|app| store.read(app).panel_active_tab.clone());
    assert!(
        matches!(active,
            Some(panel::PanelTab::Preview(ref p))
                if p.path == std::path::Path::new("out.svg")
        ),
        "交付卡点击应打开预览 tab(rel 路径),实际 {active:?}"
    );

    // 变更紧凑行点击(a.rs)→ 同样开预览
    click_sel(&mut wcx, "deliv-row-a.rs");
    cx.run_until_parked();
    let active = cx.update(|app| store.read(app).panel_active_tab.clone());
    assert!(
        matches!(active,
            Some(panel::PanelTab::Preview(ref p))
                if p.path == std::path::Path::new("a.rs")
        ),
        "变更行点击应打开预览 tab,实际 {active:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 点折叠条的头行。**不取条心**:展开时条心落在面板里,而库 Accordion
/// 的根点击回调对面板内的点击同样会触发(`open_indices` 不变 → 结果是
/// 幂等的空操作),取条心点不动它。头行高 30px,取条顶内侧一点。
fn click_strip_head(wcx: &mut gpui_kit::VisualTestContext, sel: &'static str) {
    let b = wcx
        .debug_bounds(sel)
        .unwrap_or_else(|| panic!("selector {sel} bounds 缺失"));
    wcx.simulate_click(
        gpui_kit::Point {
            x: b.origin.x + px(40.),
            y: b.origin.y + px(15.),
        },
        gpui_kit::Modifiers::default(),
    );
}

/// 推进动画时钟直到面板卸载。库 Accordion 关闭时面板**不立即**卸载
/// (`keep_mounted(progress != 0.)`),要等弹簧收敛到 0。
fn settle_panel_gone(wcx: &mut gpui_kit::VisualTestContext, sel: &'static str) {
    for _ in 0..120 {
        wcx.refresh().expect("刷新失败");
        if wcx.debug_bounds(sel).is_none() {
            return;
        }
        wcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
    }
    panic!("面板 {sel} 未在 120 帧内卸载");
}

/// 折叠条的库 Accordion 收编端到端(计划条 + 子代理任务条,同一外壳):
/// 点折叠头 → 受控态写回 → 面板进出场;收起后条本身仍在场;关闭动画
/// 结束后面板才卸载。
/// 锁:`kits::collapse_strip` 的「触发器 = 头行、面板 = 行列表」契约,
/// 以及两处 store 的结果态写回(误用 toggle 会让面板内点击连带收起)。
#[gpui_kit::test]
fn collapse_strips_toggle_their_panels(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState, TodoItem};

    let (store, mut wcx, root) = menu_harness(cx, "strips");

    // 空会话处于 hero 态(聊天栈不渲染):注入一条用户消息进入对话视图;
    // 顺带注入两条 todo 与一个运行中子代理,让两条折叠条都在场
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "先列个计划".into(),
                images: vec![],
                files: Vec::new(),
                time: 0,
            });
            chat.todos = vec![
                TodoItem {
                    content: "第一步".into(),
                    status: "completed".into(),
                },
                TodoItem {
                    content: "第二步".into(),
                    status: "in_progress".into(),
                },
            ];
            st.state.chats.insert(id.clone(), chat);
            st.state.jobs_by_id.insert(
                id,
                vec![serde_json::json!({
                    "id": "sub-1", "kind": "subagent", "label": "统计仓库 TODO",
                    "status": "running", "startedAt": 1_000, "prompt": "请统计",
                })],
            );
            cx.notify();
        })
    });
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();

    // ── 计划条:默认折叠(todo_open 初值 false),面板行不在场
    // 两个 bounds 必须在同一次 refresh 之后连读:中间夹 `cx.update` 会让
    // 测试上下文跑一帧,坐标系随之漂移(实测条 y 挪了 29px)
    wcx.refresh().expect("刷新失败");
    let dock = wcx.debug_bounds("todo-dock").expect("计划条未出现");
    let count = wcx.debug_bounds("todo-dock-count").expect("计划条计数缺失");
    let collapsed = dock.size.height;
    // 头行是横排:图标 + 标题落在计数条左侧。若退化成竖排(库的触发器
    // 默认 `h_flex`,内容自己再套一层方向就会翻),计数条会顶到头行左
    // 内边距上,此时库追加的 chevron 也就没了右缘可落
    assert!(
        count.origin.x > dock.origin.x + px(40.),
        "头行未横排(图标/标题应在计数条左侧): dock={dock:?} count={count:?}"
    );
    assert!(
        !cx.update(|app| store.read(app).chat.todo_open),
        "计划条应默认折叠"
    );

    // 点折叠头 → 展开:受控态写回 + 条被面板撑高
    click_strip_head(&mut wcx, "todo-dock");
    cx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).chat.todo_open),
        "点折叠头未展开计划条"
    );
    advance_spring(&mut wcx, 60);
    cx.run_until_parked();
    let expanded = wcx
        .debug_bounds("todo-dock")
        .expect("计划条未出现")
        .size
        .height;
    assert!(
        expanded > collapsed,
        "展开后计划条未变高(面板未进场): {collapsed:?} → {expanded:?}"
    );

    // 面板内的点击会冒泡到库根节点的回调,而那里给的开集**没变** ——
    // 结果态写入在此是空操作。若把 store 的 set_* 退回 toggle,
    // 点一下面板就会把条误收起。
    let b = wcx.debug_bounds("todo-dock").expect("计划条未出现");
    wcx.simulate_click(
        gpui_kit::Point {
            x: b.origin.x + px(20.),
            y: b.origin.y + b.size.height - px(6.),
        },
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).chat.todo_open),
        "面板内点击把计划条误收起了(结果态写入退化成了 toggle)"
    );

    // 再点 → 收起
    click_strip_head(&mut wcx, "todo-dock");
    cx.run_until_parked();
    assert!(
        !cx.update(|app| store.read(app).chat.todo_open),
        "再点未收起计划条"
    );

    // ── 任务条:默认展开(task_bar_open 初值 true),chip 在场
    assert!(
        wcx.debug_bounds("task-chip").is_some(),
        "任务条 chip 未出现"
    );

    // 点折叠头 → 收起:条本身仍在场,面板待关闭动画结束后卸载
    click_strip_head(&mut wcx, "task-bar");
    cx.run_until_parked();
    assert!(
        !cx.update(|app| store.read(app).subagents.task_bar_open),
        "点折叠头未收起任务条"
    );
    assert!(
        wcx.debug_bounds("task-bar").is_some(),
        "收起后条本身应仍在场"
    );
    settle_panel_gone(&mut wcx, "task-chip");

    // 再点 → 面板回场
    click_strip_head(&mut wcx, "task-bar");
    cx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).subagents.task_bar_open),
        "再点未展开任务条"
    );
    advance_spring(&mut wcx, 60);
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("task-chip").is_some(),
        "重新展开后面板未回场"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 预览行可见性回归锁:text 与 code 行体必须有非零尺寸的行(修复前
/// list 裸挂塌 0 高、可见范围空、行闭包从不调用——体 selector 在场
/// 但内容全空)。未知后缀(.lock)落纯文本兜底,代码后缀(.rs)落
/// 代码渲染器,两者行都必须实际渲染。另锁行宽锚定:list 以
/// layout_as_root 布子项,行根 auto 宽收缩到内容(MaxContent 单行
/// 测量)——长行曾越出预览体被裁,行根 w_full 后右缘不得越体右缘。
#[gpui_kit::test]
fn preview_text_and_code_rows_visible(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "preview-rows");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建夹具目录");
    let long_line = format!("{}second\n", "LOCK_LINE_".repeat(60));
    std::fs::write(ws.join("a.lock"), long_line).expect("写 lock");
    std::fs::write(ws.join("b.rs"), "fn main() {}\n").expect("写 rs");
    for (name, sel) in [
        ("a.lock", "preview-text-row-0"),
        ("b.rs", "preview-code-line-0"),
    ] {
        let abs = ws.join(name).display().to_string();
        cx.update(|app| {
            store.update(app, |st, cx| st.open_file_preview(&abs, None, cx));
        });
        let row = wait_bounds(cx, &mut wcx, sel);
        assert!(
            f32::from(row.size.height) > 0. && f32::from(row.size.width) > 0.,
            "{name} 首行应有非零尺寸(实际 {:?})",
            row.size
        );
        // 行宽锚定:长行(文本 60×10 字符)右缘不得越预览体右缘
        let body = wcx.debug_bounds("preview-lines-body").expect("预览体缺失");
        assert!(
            row.right() <= body.right() + px(0.5),
            "{name} 长行右缘越预览体右缘({:?} > {:?})——行宽未锚定",
            row.right(),
            body.right()
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

/// 预览高亮后台化回归锁:code 文件行**先于**高亮可见(修复前整窗
/// syntect 高亮在渲染帧内同步跑,5000 行 ≈ 6s 冻结),spans 随后台
/// 任务渐进落桶。锁机制:行 bounds 在 spans 落桶前已非零;随后轮询
/// 桶内 spans 到位
#[gpui_kit::test]
fn preview_code_rows_render_before_highlight(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "preview-hl");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建夹具目录");
    let body: String = (0..600)
        .map(|i| format!("fn f{i}() -> u32 {{ {i} }}\n"))
        .collect();
    std::fs::write(ws.join("big.rs"), body).expect("写 big.rs");
    let abs = ws.join("big.rs").display().to_string();
    cx.update(|app| {
        store.update(app, |st, cx| st.open_file_preview(&abs, None, cx));
    });
    // 行先可见(高亮未到位也必须有行)
    let row = wait_bounds(cx, &mut wcx, "preview-code-line-0");
    assert!(f32::from(row.size.height) > 0., "首行应先于高亮可见");
    // spans 后台渐进落桶
    let mut spans_ready = false;
    for _ in 0..300 {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        if cx.update(|app| {
            store
                .read(app)
                .preview
                .buckets
                .values()
                .any(|b| b.spans.as_ref().is_some_and(|s| s.len() == 600))
        }) {
            spans_ready = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    assert!(spans_ready, "后台高亮应渐进落桶(600 行 spans)");
    let _ = std::fs::remove_dir_all(root);
}

/// 预览 XML/SVG 高亮回归锁:库的 tree-sitter 聚合集没有 XML 语法(预览
/// 原话「无 syntect 兜底」),修复前 `.svg`/`.xml` 在预览里整篇纯色。
/// 现入口 `highlight::code_spans` 在 tree-sitter 无语法时回退本仓
/// syntect 引擎。锁法:夹具落盘 → 开预览 → 行先可见 → 轮询本文件桶内
/// spans 到位且**首行 ≥2 色**(纯色时 0 色,红)
#[gpui_kit::test]
fn preview_svg_and_xml_files_get_syntax_colors(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "preview-svgxml");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).expect("建夹具目录");
    std::fs::write(
        ws.join("icon.svg"),
        "<svg viewBox=\"0 0 24 24\">\n  <!-- 图标 -->\n  <path d=\"M4 4h16\" fill=\"#fff\"/>\n</svg>\n",
    )
    .expect("写 icon.svg");
    std::fs::write(
        ws.join("note.xml"),
        "<?xml version=\"1.0\"?>\n<note id=\"1\">\n  <to>张三</to>\n</note>\n",
    )
    .expect("写 note.xml");
    for name in ["icon.svg", "note.xml"] {
        let abs = ws.join(name).display().to_string();
        cx.update(|app| {
            store.update(app, |st, cx| st.open_file_preview(&abs, None, cx));
        });
        // 行先于高亮可见(纯色首帧语义不变)
        let row = wait_bounds(cx, &mut wcx, "preview-code-line-0");
        assert!(f32::from(row.size.height) > 0., "{name} 首行应先于高亮可见");
        // 高亮后台落桶:本文件桶内首行必须有 ≥2 种颜色
        let bucket_key = std::path::PathBuf::from(name);
        let mut colored: Option<usize> = None;
        for _ in 0..300 {
            wcx.refresh().expect("刷新失败");
            cx.update(|_: &mut App| {});
            cx.run_until_parked();
            let hues = cx.update(|app| {
                store
                    .read(app)
                    .preview
                    .buckets
                    .get(&bucket_key)
                    .and_then(|b| b.spans.as_ref())
                    .and_then(|s| s.first())
                    .map(|line| line.iter().filter(|sp| line[0].color != sp.color).count())
            });
            if let Some(extra) = hues
                && extra > 0
            {
                colored = Some(extra);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert!(
            colored.is_some(),
            "{name} 预览首行应落 ≥2 色 spans(修复前 XML/SVG 无语法 = 纯色)"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

/// 「在编辑器中打开」分体钮:播种探测清单后可见(finder/terminal
/// fixed 恒在)→ chevron 开菜单列应用行 → 再点收起(store 开态断言;
/// debug_bounds 只增不清,关闭态不可用缺席断言)。行点击会真启动
/// 目标应用,不在集成面点击;启动链路 catalog 纯函数已覆盖。
#[gpui_kit::test]
fn opener_split_button_and_menu(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "opener-menu");
    // 测试面不走挂窗探测(见 opener_ensure_probed 的 cfg!(test) 早退),
    // 此处同步播种真实探测结果(一次 stat + xcode-select,毫秒级)
    cx.update(|app| {
        store.update(app, |s, cx| {
            s.opener.apps = probe::detect_apps();
            s.opener.selected = s.opener.apps.first().map(|a| a.id);
            cx.notify();
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("open-with").is_some(),
        "分体钮未出现(清单未就绪?)"
    );
    // chevron 开菜单:访达行在场(overlay_card 只有 .id 无
    // debug_selector,bounds 不可断;行 debug_selector + store 开态双证)
    click_sel(&mut wcx, "open-with-chevron");
    let mut opened = false;
    for _ in 0..150 {
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        if wcx.debug_bounds("open-with-row-finder").is_some() {
            opened = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(opened, "应用菜单访达行未开");
    assert!(
        cx.update(|app| store.read(app).opener.menu_open),
        "菜单开态应落地"
    );
    // 再点收起:开态翻转, bounds 缺席不可断(只增不清)
    click_sel(&mut wcx, "open-with-chevron");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert!(
        !cx.update(|app| store.read(app).opener.menu_open),
        "chevron 复点应收起菜单"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 选中切换:改选中后主钮结构不塌、选择落地(真启动路径不经集成
/// 面点击)。目标取清单末位(终端,fixed 恒在),不依赖机器装了
/// 哪些编辑器。
#[gpui_kit::test]
fn opener_selection_switch_keeps_button(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "opener-select");
    // 播种探测(同 opener_split_button_and_menu;测试面不走挂窗探测)
    let last = cx
        .update(|app| {
            store.update(app, |s, cx| {
                s.opener.apps = probe::detect_apps();
                let last = s.opener.apps.last().map(|a| a.id);
                s.opener.selected = s.opener.apps.first().map(|a| a.id);
                cx.notify();
                last
            })
        })
        .expect("清单未就绪");
    cx.update(|app| {
        store.update(app, |st, _| st.opener.selected = Some(last));
    });
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).opener.selected),
        Some(last),
        "选中应落地"
    );
    assert!(
        wcx.debug_bounds("open-with-main").is_some(),
        "选中切换后主钮应仍在"
    );
    let _ = std::fs::remove_dir_all(root);
}
