//! Mermaid 查看器:全交互、缩放防抖、拖拽平移、图源拖选

use super::support::*;
use super::*;

/// 提取文本中第一个 mermaid 围栏的源码(mermaid 插件卡片键的输入)
fn first_mermaid_source(text: &str) -> Option<String> {
    let start = text.find("```mermaid")? + "```mermaid".len();
    let rest = &text[start..];
    let end = rest.find("\n```")?;
    Some(rest[..end].trim().to_string())
}

/// 全程持单槽测试锁(开图同步渲染/关闭驱逐都触全局 VIEWER_SLOT,与
/// kits 单槽测试、防抖生命周期测试并发交叠会互相覆盖档位)。
#[gpui_kit::test]
fn mermaid_viewer_full_interaction(cx: &mut TestAppContext) {
    let _slot_guard = crate::kits::mermaid::VIEWER_SLOT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (store, mut wcx, root) = menu_harness(cx, "mermaid");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };

    // 发送一条消息 → fakes 演示首段(mermaid 演示)回流为助手回复
    let bounds = wcx
        .debug_bounds("composer-hit")
        .expect("composer 输入区缺失");
    wcx.simulate_click(
        gpui_kit::Point {
            x: bounds.origin.x + bounds.size.width / 2.,
            y: bounds.origin.y + bounds.size.height / 2.,
        },
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.simulate_input("查看 mermaid 演示");
    wcx.simulate_keystrokes("enter");
    wcx.run_until_parked();

    // 等待助手段落就绪(演示首段 = 第 1 块引导段 + 图在第 1 块)
    let mut fig_sel: Option<&'static str> = None;
    for _ in 0..80 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        redraw(cx, &mut wcx);
        if let Some(src) = cx.update(|app| {
            store
                .read(app)
                .current_nodes()
                .iter()
                .find_map(|n| match n {
                    ChatNode::Assistant { text, .. } if !text.is_empty() => {
                        first_mermaid_source(text)
                    }
                    _ => None,
                })
        }) {
            // 插件化后卡片键 = 源码 hash(不再依赖节点 key 与块序)
            let card_key = chat::mermaid_plugin::mermaid_card_key(&src);
            let sel: &'static str = Box::leak(format!("{card_key}-md-mermaid-0").into_boxed_str());
            if wcx.debug_bounds(sel).is_some() {
                fig_sel = Some(sel);
                break;
            }
        }
    }
    let sel = fig_sel.expect("内嵌图未渲染(演示首段无图?)");
    let card = sel; // 卡片外层 id

    // 卡片工具条应常显(图表/代码、±、下载、放大)——控件在卡片上
    // (card 是 'static;派生的 selector 也需 'static,经 Box::leak)
    let (toolbar, seg_chart, seg_code, copy, copy_done, download, enlarge, figure) = {
        let mk = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        (
            mk(format!("{card}-toolbar")),
            mk(format!("{card}-seg-chart")),
            mk(format!("{card}-seg-code")),
            mk(format!("{card}-copy")),
            mk(format!("{card}-copy-done")),
            mk(format!("{card}-download")),
            mk(format!("{card}-enlarge")),
            // figure 的 debug_selector = `{prefix}-md-mermaid-figure-{ix}`;
            // card key = `{prefix}-md-mermaid-{ix}`,将其尾部段替换即可
            mk(card.replacen("-md-mermaid-", "-md-mermaid-figure-", 1)),
        )
    };
    assert!(wcx.debug_bounds(toolbar).is_some(), "卡片工具条应出现");
    assert!(wcx.debug_bounds(copy).is_some(), "卡片复制按钮应出现");
    assert!(wcx.debug_bounds(seg_chart).is_some(), "卡片图表按钮应出现");
    assert!(wcx.debug_bounds(download).is_some(), "卡片下载按钮应出现");

    // 贴边锁:工具条行离卡片缘 = 卡片内距 6(正文另补回 10)。此前卡片
    // 整份 p(10)、控件再叠自己的内距,字形离上/左/右缘 21/25/23px ——
    // 比正文字距还远一倍,这正是「离容器边缘太远」的实测量。
    {
        let card_box = wcx.debug_bounds(card).expect("卡片 bounds");
        let pill = wcx.debug_bounds(seg_chart).expect("图表段 bounds");
        let bar = wcx.debug_bounds(toolbar).expect("工具条 bounds");
        let last = wcx.debug_bounds(enlarge).expect("放大钮 bounds");
        assert!(
            f32::from(bar.top() - card_box.top()) <= 6.,
            "工具条离卡片上缘 {} 过远(应 = 卡片内距 6)",
            f32::from(bar.top() - card_box.top())
        );
        assert!(
            f32::from(bar.left() - card_box.left()) <= 6.,
            "工具条离卡片左缘 {} 过远(应 = 卡片内距 6)",
            f32::from(bar.left() - card_box.left())
        );
        assert!(
            f32::from(card_box.right() - last.right()) <= 10.,
            "末位动作钮离卡片右缘 {} 过远(6 + 条内 4)",
            f32::from(card_box.right() - last.right())
        );
        assert!(
            f32::from(pill.left() - card_box.left()) <= 8.,
            "分段控件离卡片左缘 {} 过远(6 + 药丸内距 2)",
            f32::from(pill.left() - card_box.left())
        );
    }

    // 文字体量锁:钮**盒**高由 `.h(px(26.))` 钉死,字号变了它也纹丝不动
    // —— 收编期就是只量了盒(58×26 前后一致)才漏掉这条:库把可见内容放在
    // 子元素里并自设 `.button_text_size(self.size)`,写在钮根上的字号到不了
    // 文字,卡片标签一路是 Medium 档的 16px。故这里量**文字元素自身**。
    let copy_label = Box::leak(format!("{copy}-label").into_boxed_str());
    let label = wcx.debug_bounds(copy_label).expect("复制钮文字元素");
    assert!(
        f32::from(label.size.height) <= 18.,
        "卡片钮文字行高 {} 超出本仓体量(13px 档 = 16.25;库 Medium 是 20)",
        f32::from(label.size.height)
    );

    // 点击卡片图 body(`{card}-figure`)→ 查看器打开(纯图)
    click_sel(&mut wcx, figure);
    wcx.run_until_parked();
    redraw(cx, &mut wcx);
    assert!(wcx.debug_bounds("mv-canvas").is_some(), "查看器画布应出现");
    assert!(wcx.debug_bounds("mv-close").is_some(), "查看器关闭钮应出现");
    assert!(
        wcx.debug_bounds("mv-toolbar").is_none(),
        "查看器不应有工具栏(纯图)"
    );
    let zoom0 = cx.update(|app| store.read(app).chat.mermaid_viewer.as_ref().unwrap().zoom);
    assert!(zoom0 > 0.0, "自适应 zoom 未回写:{zoom0}");

    // 查看器画布内图有尺寸(非空)
    let fig = wcx.debug_bounds("mv-figure");
    if let Some(f) = &fig {
        assert!(
            f.size.width.as_f32() > 10.0 && f.size.height.as_f32() > 10.0,
            "查看器内图应有尺寸:{f:?}"
        );
    } else {
        panic!("mv-figure 未渲染");
    }
    // 居中:图中心应贴近画布中心(fit 全览的居中由 origin 计算,非
    // m_auto/flex —— 曾被 flex 收缩吸收拖拽位移,此断言锁住回归)
    if let (Some(cv), Some(fig)) = (wcx.debug_bounds("mv-canvas"), wcx.debug_bounds("mv-figure")) {
        let ccx = (cv.origin.x + cv.size.width / 2.).as_f32();
        let ccy = (cv.origin.y + cv.size.height / 2.).as_f32();
        let fcx = (fig.origin.x + fig.size.width / 2.).as_f32();
        let fcy = (fig.origin.y + fig.size.height / 2.).as_f32();
        let tol = 24.0; // 图小于画布时中心应重合(留像素容差)
        assert!(
            (fcx - ccx).abs() <= tol && (fcy - ccy).abs() <= tol,
            "查看器图应水平+垂直居中:figure 中心=({fcx:.1},{fcy:.1}) canvas 中心=({ccx:.1},{ccy:.1})"
        );
    } else {
        panic!("mv-canvas/mv-figure bounds 缺失");
    }

    // 查看器内 Esc → 关闭
    wcx.simulate_keystrokes("escape");
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_none()),
        "Esc 应关闭查看器"
    );

    // 卡片「复制」:源码进剪贴板 + **按钮级反馈**(✓ 已复制态切换,
    // 不靠异步通知);超窗复原(detach 定时任务;测试时钟显式推进)
    click_sel(&mut wcx, copy);
    redraw(cx, &mut wcx);
    let clip = cx.update(|app| app.read_from_clipboard());
    assert!(
        clip.as_ref()
            .and_then(|item| item.text())
            .is_some_and(|t| t.contains("flowchart")),
        "复制应把 mermaid 源码写入剪贴板:{clip:?}"
    );
    assert!(
        wcx.debug_bounds(copy_done).is_some() && wcx.debug_bounds(copy).is_none(),
        "复制后按钮应切换为「已复制」反馈态"
    );
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_none()),
        "复制不应打开查看器"
    );
    cx.executor()
        .advance_clock(crate::kits::mermaid::MERMAID_COPY_FEEDBACK * 2);
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    assert!(
        wcx.debug_bounds(copy).is_some() && wcx.debug_bounds(copy_done).is_none(),
        "反馈窗过后按钮应复原为「复制」"
    );

    // 卡片 图表 → 代码 → 回图表
    click_sel(&mut wcx, seg_code);
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store
            .read(app)
            .chat
            .mermaid_cards
            .get(card)
            .map(|c| c.show_code)
            .unwrap_or(false)),
        "show_code 应翻转"
    );
    click_sel(&mut wcx, seg_chart);
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store
            .read(app)
            .chat
            .mermaid_cards
            .get(card)
            .map(|c| !c.show_code)
            .unwrap_or(false)),
        "应回到图表模式"
    );

    // 下载:临时目录落 PNG(卡片下载按钮)
    let dl = std::env::temp_dir().join(format!("liuma-dl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dl);
    // SAFETY: 变量仅本测试的下载路径读取;测试内同步设置/清理
    unsafe { std::env::set_var("LIUMA_DOWNLOAD_DIR", &dl) };
    click_sel(&mut wcx, download);
    redraw(cx, &mut wcx);
    let saved: Vec<_> = std::fs::read_dir(&dl)
        .expect("下载目录应存在")
        .flatten()
        .map(|e| e.path())
        .collect();
    assert!(
        saved
            .iter()
            .any(|p| p.extension().is_some_and(|x| x == "png")),
        "应保存 PNG:{saved:?}"
    );
    let _ = std::fs::remove_dir_all(&dl);
    // SAFETY: 与上方 set_var 配对;测试内同步清理
    unsafe { std::env::remove_var("LIUMA_DOWNLOAD_DIR") };

    // 下载完成通知浮于右上角(正确层级:恰是它遮住查看器角落关闭钮
    // mv-close 的位置)——推进动画时钟让通知自动退场,再做后续点击
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(6));
    redraw(cx, &mut wcx);
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(600));
    redraw(cx, &mut wcx);

    // 卡片「放大」按钮 → 查看器打开;角落关闭钮 → 关闭
    click_sel(&mut wcx, enlarge);
    wcx.run_until_parked();
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_some()),
        "放大应打开查看器"
    );
    click_sel(&mut wcx, "mv-close");
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_none()),
        "角落关闭钮应关闭查看器"
    );

    // 卡片工具条的动作钮挂在库 `Toolbar` 上:方向键在条内移动,Enter
    // 激活**当前聚焦**的钮。收编前它们是纯 div(既不可聚焦也无 a11y
    // 角色),入条判定那步就过不去 → 本段在那时必红。
    // 入条手法同 `trajectory_toolbar_geometry_and_roving_focus`(点击
    // 不取焦、空焦点下 Tab 不响应,故用 focus_next 推进 + 方向键试探)。
    let focused = |wcx: &mut gpui_kit::VisualTestContext| wcx.update(|w, cx| w.focused(cx));
    let mut entered = false;
    for _ in 0..64 {
        wcx.update(|w, cx| w.focus_next(cx));
        redraw(cx, &mut wcx);
        let before = focused(&mut wcx);
        assert!(before.is_some(), "focus_next 未取得焦点");
        wcx.simulate_keystrokes("left");
        redraw(cx, &mut wcx);
        if focused(&mut wcx) != before {
            wcx.simulate_keystrokes("right");
            redraw(cx, &mut wcx);
            entered = true;
            break;
        }
    }
    assert!(entered, "Tab 环上前 64 站未进入卡片工具条(动作钮不可聚焦?)");
    // 条内首个钮 = 复制(挂载序):Right ×2 → 放大,Enter 应开查看器
    wcx.simulate_keystrokes("right");
    redraw(cx, &mut wcx);
    wcx.simulate_keystrokes("right");
    redraw(cx, &mut wcx);
    press_enter(&mut wcx);
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_some()),
        "Right ×2 后 Enter 未激活「放大」——roving 焦点未生效"
    );
    wcx.simulate_keystrokes("escape");
    redraw(cx, &mut wcx);

    let _ = std::fs::remove_dir_all(root);
}

/// 查看器缩放的防抖重光栅生命周期(store 级,不做 UI 断言):fit 落定/
/// 视口回写/每次滚轮都(重)排任务;静止满 300ms 任务收尾清位;窗口内
/// 连续滚轮只有最终意图生效;关闭取消未决任务。滚轮中心锚定 pan 断言。
/// 这是内存泄漏修复(同步逐帧重光栅 + atlas 纹理不回收 + 整图光栅随
/// zoom² 膨胀)的行为锁。任务会触全局单槽 → 与 kits 单槽测试互斥。
#[gpui_kit::test]
fn mermaid_viewer_zoom_debounce_lifecycle(cx: &mut TestAppContext) {
    // 全程持锁:任务/绘制触全局 VIEWER_SLOT 的时点不只在 advance 窗口内
    let _slot_guard = crate::kits::mermaid::VIEWER_SLOT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (store, _wcx, root) = menu_harness(cx, "mmd-debounce");
    // 超宽图:放大后整图 ≫ 视口,pan 中心锚定断言才会真正触发
    let source: std::sync::Arc<str> = "flowchart LR\n    N0[0] --> N1[1] --> N2[2] --> N3[3] --> N4[4] --> N5[5] --> N6[6] --> N7[7] --> N8[8] --> N9[9] --> N10[10] --> N11[11] --> N12[12] --> N13[13]\n".into();
    let has_task =
        |cx: &mut TestAppContext| cx.update(|app| store.read(app).chat.mermaid_reraster.is_some());

    // 打开 + 视口回写 + fit 落定 → 防抖任务就位(真实窗口绘制会把视口
    // 覆盖为窗口实况并可能已同步渲染首档 —— 任务凭 gen/upto_date 自洽)
    cx.update(|app| {
        store.update(app, |s, cx| {
            s.open_mermaid_viewer(source.clone(), None, cx);
            s.set_mermaid_viewer_viewport(1000., 800., cx);
            s.set_mermaid_viewer_fit(1.0, cx);
        })
    });
    assert!(has_task(cx), "fit 落定应排防抖重光栅任务");

    // 静止满防抖窗口 → 任务完成清位(含「单槽已精确档」早退路径)
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(350));
    cx.run_until_parked();
    assert!(!has_task(cx), "静止超窗后任务应完成并清位");

    // 窗口内连续滚轮:每次重排(timer 重置),最终意图 = 最后一次;
    // 视口中心锚定:pan=0、z 1→1.25⁸ → pan_x = c×(z′−z) 钳制 [0, 图−视口]
    cx.update(|app| {
        store.update(app, |s, cx| {
            for _ in 0..8 {
                s.set_mermaid_zoom(1.25, None, cx);
            }
        })
    });
    assert!(has_task(cx), "滚轮应(重)排防抖任务");
    let (settled_zoom, settled_pan, vp) = cx.update(|app| {
        let v = store.read(app).chat.mermaid_viewer.as_ref();
        (
            v.map(|v| v.zoom).unwrap_or(0.0),
            v.map(|v| v.pan).unwrap_or((0.0, 0.0)),
            v.map(|v| v.viewport).unwrap_or((0.0, 0.0)),
        )
    });
    let z8 = 1.25f32.powi(8);
    assert!((settled_zoom - z8).abs() < 1e-4, "八次 1.25 步进 = {z8}");
    let nat = cx.update(|app| {
        crate::kits::mermaid::natural_size(&source, crate::kits::mermaid::RenderTheme::of(app))
    });
    if let Some((nat_w, _)) = nat
        && nat_w * z8 > vp.0 + 1.0
    {
        let expect_x = (nat_w * z8 - vp.0).min(vp.0 / 2.0 * (z8 - 1.0));
        assert!(
            (settled_pan.0 - expect_x).abs() < 8.0 + 1e-3,
            "中心锚定 pan_x 应 ≈ {expect_x:.1},实测 {:.1}",
            settled_pan.0
        );
    } else {
        panic!("超宽图放大后应超出视口,断言未覆盖: nat={nat:?} z8={z8} vp={vp:?}");
    }
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(350));
    cx.run_until_parked();
    assert!(!has_task(cx), "静止后任务应完成");

    // 关闭 → 未决任务取消 + 查看器清空 + 单槽驱逐
    cx.update(|app| {
        store.update(app, |s, cx| {
            s.set_mermaid_zoom(1.25, None, cx); // 再排一个未决任务
            s.close_mermaid_viewer(cx);
        })
    });
    assert!(!has_task(cx), "关闭应取消未决任务");
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_none()),
        "查看器应关闭"
    );

    let _ = std::fs::remove_dir_all(root);
}

/// 查看器拖拽平移(UI 级,`simulate_mouse_*` 全链路):开图 → kick 首档
/// 后台渲染入槽 → 放大至超视口 → 画布内按下拖动 → pan 随动(指针左拖
/// = 原点右移)→ 松手清 drag 态并排最终档任务。这是「无法拖动/松不开」
/// 修复(监听器读渲染快照丢移动、画布外抬起滞留)的行为锁。
#[gpui_kit::test]
fn mermaid_viewer_drag_panning(cx: &mut TestAppContext) {
    let _slot_guard = crate::kits::mermaid::VIEWER_SLOT_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    let (store, mut wcx, root) = menu_harness(cx, "mmd-drag");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };
    let source: std::sync::Arc<str> = "flowchart LR\n    N0[0] --> N1[1] --> N2[2] --> N3[3] --> N4[4] --> N5[5] --> N6[6] --> N7[7] --> N8[8] --> N9[9] --> N10[10] --> N11[11] --> N12[12] --> N13[13]\n".into();

    // 开图 → 绘制(kick 首档 0 延迟任务,run_until_parked 收尾入槽)
    cx.update(|app| {
        store.update(app, |s, cx| {
            s.open_mermaid_viewer(source.clone(), None, cx);
        })
    });
    redraw(cx, &mut wcx);
    assert!(
        cx.update(|app| store.read(app).chat.mermaid_viewer.is_some()),
        "查看器应打开"
    );
    assert!(wcx.debug_bounds("mv-canvas").is_some(), "查看器画布应渲染");

    // 放大到整图 ≫ 视口(pan 有可动范围)
    cx.update(|app| {
        store.update(app, |s, cx| {
            for _ in 0..8 {
                s.set_mermaid_zoom(1.25, None, cx);
            }
        })
    });
    redraw(cx, &mut wcx);
    let pan0 = cx.update(|app| {
        store
            .read(app)
            .chat
            .mermaid_viewer
            .as_ref()
            .map(|v| v.pan)
            .unwrap_or((0.0, 0.0))
    });
    // 拖前图位。测试时钟不走真实时间:0 延迟 kick 与 300ms 防抖都要
    // 显式推进才触发;8× 缩放已换代,早先的 kick 过期不渲染,推进到
    // 最终防抖档落地(k=1 基准,拖拽期间 mv-figure 原点移动量 = pan
    // 增量 —— 视觉真的动了的行为锁)
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(350));
    cx.run_until_parked();
    redraw(cx, &mut wcx);
    let fig0 = wcx.debug_bounds("mv-figure").expect("拖前图 bounds");

    // 画布中心按下 → 左拖 120px → pan.x 应增大(图内容左移 = 看到右侧)
    let canvas = wcx.debug_bounds("mv-canvas").expect("画布 bounds");
    let center = gpui_kit::Point {
        x: canvas.origin.x + canvas.size.width / 2.,
        y: canvas.origin.y + canvas.size.height / 2.,
    };
    wcx.simulate_mouse_down(center, MouseButton::Left, gpui_kit::Modifiers::default());
    cx.run_until_parked();
    wcx.simulate_mouse_move(
        gpui_kit::Point {
            x: center.x - px(120.),
            y: center.y,
        },
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    let pan1 = cx.update(|app| {
        store
            .read(app)
            .chat
            .mermaid_viewer
            .as_ref()
            .map(|v| v.pan)
            .unwrap_or((0.0, 0.0))
    });
    assert!(
        pan1.0 > pan0.0 + 100.0,
        "左拖应增大 pan.x(原点右移):{pan0:?} → {pan1:?}"
    );
    // 视觉断言:图随手左移(此前 m_auto 布局吸收 margin 位移 → pan 变了
    // 但图纹丝不动;绝对定位后原点 = −pan 直跟)
    redraw(cx, &mut wcx);
    let fig1 = wcx.debug_bounds("mv-figure").expect("拖后图 bounds");
    assert!(
        fig1.origin.x.as_f32() < fig0.origin.x.as_f32() - 100.0,
        "拖拽后图原点应左移(图随手):{:?} → {:?}",
        fig0.origin.x,
        fig1.origin.x
    );

    // 抬起(画布外根层兜底同效):drag 态清空 + 排最终档任务
    wcx.simulate_mouse_up(
        gpui_kit::Point {
            x: px(2.),
            y: px(2.),
        }, // 环外遮罩位置 = 画布外
        MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(
        cx.update(|app| {
            store
                .read(app)
                .chat
                .mermaid_viewer
                .as_ref()
                .map(|v| v.drag_last.is_none())
                .unwrap_or(true)
        }),
        "松手(画布外)应清 drag 态"
    );
    // 松手后排的最终档任务:静止收尾
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(350));
    cx.run_until_parked();

    let _ = std::fs::remove_dir_all(root);
}

/// mermaid 卡的图源可经选中复制。手绘期这块是普通 div(不可选),「点一下
/// 回图表」还会把拖选一起挡掉;现走库 Base `TextView`。**gpui-base ≥0.7.2
/// 起块级 `MarkdownPlugin` 是原子选区单元(#3390):块内起止的拖拽不再选中
/// 任何内部文本(含代码态 TextView,迁移前正靠它自身选区工作)**;上游语义
/// 是跨块边界 / 全选时把整块并入选区,故改为验「拖出卡片上缘后选中含图源」
/// ——锁的是节点声明的图源文本随块选区一并可取(卡内 copy 按钮是一键路径)。
#[gpui_kit::test]
fn mermaid_source_selected_across_block_edge(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "mermaid-sel");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        // gpui-fast:换帧在 update 边界落地,补一拍访问再断言
        wcx.update(|_, _| ());
    };
    let bounds = wcx
        .debug_bounds("composer-hit")
        .expect("composer 输入区缺失");
    wcx.simulate_click(
        gpui_kit::Point {
            x: bounds.origin.x + bounds.size.width / 2.,
            y: bounds.origin.y + bounds.size.height / 2.,
        },
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.simulate_input("查看 mermaid 演示");
    wcx.simulate_keystrokes("enter");
    wcx.run_until_parked();
    // 等卡片出现(演示首段含 mermaid 围栏)
    let mut card_sel: Option<String> = None;
    for _ in 0..80 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        redraw(cx, &mut wcx);
        if let Some(src) = cx.update(|app| {
            store
                .read(app)
                .current_nodes()
                .iter()
                .find_map(|n| match n {
                    ChatNode::Assistant { text, .. } if !text.is_empty() => {
                        first_mermaid_source(text)
                    }
                    _ => None,
                })
        }) {
            let card_key = chat::mermaid_plugin::mermaid_card_key(&src);
            let sel: &'static str = Box::leak(format!("{card_key}-md-mermaid-0").into_boxed_str());
            if wcx.debug_bounds(sel).is_some() {
                card_sel = Some(sel.to_string());
                break;
            }
        }
    }
    let card = card_sel.expect("mermaid 卡片未渲染");
    // 切到代码态
    let seg_code = Box::leak(format!("{card}-seg-code").into_boxed_str());
    click_sel(&mut wcx, seg_code);
    let code_sel = Box::leak(format!("{card}-code").into_boxed_str());
    // 换视图渲染过帧队列,满载下单帧断言会抢跑——轮询
    wait_bounds_state(cx, &mut wcx, code_sel, true);
    redraw(cx, &mut wcx);
    // 跨卡片上边界拖:起点在代码态内,终点落回上方段落,块整体并入选区。
    // 满载下整段手势会落空,丢的是**按下**(实测选区为空——其后重发移动
    // 无济于事,松手重按即成),故按批重试:每批 悬停前置 → 重绘取新坐标 →
    // 按下 → 重发移动(同 click_sel / click_until 纪律),批间松手。拖选
    // 逻辑本身坏则批批落空,照旧红
    let card_static: &'static str = Box::leak(card.clone().into_boxed_str());
    let start_in = |b: Bounds<Pixels>| gpui_kit::Point {
        x: b.origin.x + px(20.),
        y: b.origin.y + b.size.height / 2.,
    };
    let mut selected = String::new();
    let mut last_end: Option<gpui_kit::Point<Pixels>> = None;
    for attempt in 1..=3 {
        if let Some(at) = last_end {
            // 上一批的按下可能仍被按住:先松手,回到可重新起拖的状态
            wcx.simulate_mouse_up(at, MouseButton::Left, gpui_kit::Modifiers::default());
            cx.run_until_parked();
            redraw(cx, &mut wcx);
        }
        let b = wcx.debug_bounds(code_sel).expect("代码态未渲染");
        let card_b = wcx.debug_bounds(card_static).expect("卡片边界缺失");
        let end = gpui_kit::Point {
            x: b.origin.x + px(20.),
            y: card_b.origin.y - px(40.),
        };
        last_end = Some(end);
        // 悬停前置 + 重绘 + 取新坐标(同 click_sel:命中盒随帧落地)
        wcx.simulate_mouse_move(
            start_in(b),
            None::<MouseButton>,
            gpui_kit::Modifiers::default(),
        );
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        let start = wcx
            .debug_bounds(code_sel)
            .map(start_in)
            .unwrap_or(start_in(b));
        wcx.simulate_mouse_down(start, MouseButton::Left, gpui_kit::Modifiers::default());
        cx.run_until_parked();
        for _ in 0..50 {
            wcx.simulate_mouse_move(end, MouseButton::Left, gpui_kit::Modifiers::default());
            cx.run_until_parked();
            selected = wcx.update(gpui_kit::base::TextSelection::selected_text);
            if selected.contains("WASM 组件") {
                break;
            }
        }
        if selected.contains("WASM 组件") {
            break;
        }
        eprintln!("[拖选] 第 {attempt} 批手势后选区未含图源,松手重按");
    }
    assert!(
        selected.contains("WASM 组件"),
        "跨块边界拖选应把图源并入选区,实际 {selected:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}
