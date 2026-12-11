//! feature 门控的探针与真机全链路(rss-probe / real-llm / real-log)

//!
//! 默认构建里整个文件不参与编译;跑法见各用例文档。它们与未门控用例
//! 共用的装配(`send_roundtrip` 等)在 `support`,不受 feature 影响。

use super::*;

/// TextView **绘制路径** churn 复现(feature `rss-probe` 门控,默认不编译):
/// 真机 release 从头滚到尾 RSS 单调涨到 700MB,而纯状态建/毁是平的
/// (markdown_tv 的 tv_churn 实验)——嫌疑在布局/整形/绘制层的缓存。本实验
/// 开一个真实窗口,每轮换一段全新 markdown 并 refresh(等价滚动途经不同
/// 行),采 RSS 曲线:线性涨 = 框架绘制层泄漏;平 = 列表/应用层。
/// 诊断实验,只打印不断言。跑法:
///   cargo test -p liuma-desktop --release --features rss-probe \
///     tv_paint_churn -- --nocapture
#[cfg(feature = "rss-probe")]
#[gpui_kit::test]
fn tv_paint_churn_rss_curve(cx: &mut TestAppContext) {
    use gpui_kit::component::text::{TextView, TextViewState};
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    #[cfg(target_os = "macos")]
    fn rss_mb() -> f64 {
        let out = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .expect("ps");
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<u64>()
            .map(|kb| kb as f64 / 1024.0)
            .unwrap_or(0.)
    }
    #[cfg(not(target_os = "macos"))]
    fn rss_mb() -> f64 {
        0.
    }

    /// 单 TextView 挂窗:state 每轮换新(模拟滚动途经不同行)
    struct ChurnView {
        state: Option<Entity<TextViewState>>,
    }
    impl Render for ChurnView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            match &self.state {
                Some(s) => TextView::new(s).into_any_element(),
                None => div().into_any_element(),
            }
        }
    }

    let rounds = 600usize;
    let report_every = 100usize;
    let (view, vctx) = cx.add_window_view(|_w, _cx| ChurnView { state: None });
    vctx.run_until_parked();
    eprintln!("[pc] 基线 RSS = {:.0} MB", rss_mb());
    let t0 = std::time::Instant::now();
    for i in 0..rounds {
        let text = format!(
            "# 段落 {i}\n\n{}正文叙述,{}带 `code` 与**强调**。\n\n```rust\nfn step_{i}() -> u32 {{ {i} }}\n```\n\n- 项一\n- 项二\n",
            "较长的叙述文本,".repeat(60),
            "变化词,".repeat(20),
        );
        vctx.update(|_, cx| {
            let state = cx.new(|cx| TextViewState::markdown(&text, cx));
            view.update(cx, |v, _| v.state = Some(state));
        });
        let _ = vctx.refresh();
        vctx.run_until_parked();
        if (i + 1) % report_every == 0 {
            eprintln!("[pc] {:>4} 段后 RSS = {:.0} MB", i + 1, rss_mb());
        }
    }
    vctx.update(|_, cx| {
        view.update(cx, |v, _| v.state = None);
    });
    let _ = vctx.refresh();
    vctx.run_until_parked();
    eprintln!(
        "[pc] 释放后 RSS = {:.0} MB({:.1}s)",
        rss_mb(),
        t0.elapsed().as_secs_f64()
    );
}

/// 真实 provider 全链路(发送 → LLM → 流式回流)。feature `real-llm` 门控
/// (消耗一次极短对话的 API 额度,默认不编译)。跑法:
/// `cargo test -p liuma-desktop --features real-llm composer_real_roundtrip`
#[cfg(feature = "real-llm")]
#[gpui_kit::test]
fn composer_real_roundtrip(cx: &mut TestAppContext) {
    use super::support::send_roundtrip;

    send_roundtrip(cx, false, "只回复两个字:收到", None);
}

/// 带长历史的既有会话续发(复现「能发不能收」现场)。feature `real-llm`
/// 门控;种子是用户本地数据,不入仓,路径由环境变量给出:
/// `LIUMA_DESKTOP_TEST_SEED=<session.jsonl 路径> cargo test -p liuma-desktop \
///   --features real-llm composer_seeded_history_roundtrip`
/// 变量未设即失败(不静默跳过)
#[cfg(feature = "real-llm")]
#[gpui_kit::test]
fn composer_seeded_history_roundtrip(cx: &mut TestAppContext) {
    use super::support::send_roundtrip;

    let seed = std::env::var_os("LIUMA_DESKTOP_TEST_SEED")
        .unwrap_or_else(|| panic!("本测试需要 LIUMA_DESKTOP_TEST_SEED 指向本地 session.jsonl"));
    send_roundtrip(
        cx,
        false,
        "只回复两个字:收到",
        Some(std::path::Path::new(&seed)),
    );
}

/// 真实大会话日志全链路回归(种子 = 线上 58k 事件会话原样拷贝;全量
/// 加载 + 虚拟滚动架构):打开即整段投影(无分页)→ 当前轮标记绘制
/// (「不亮」回归)→ 点击任意远端锚点**直达**(无翻页)→ 滚动条比例
/// 域连续(thumb 位置 = 顶行序号/总条数,与测高解耦,「到顶跳中间/
/// 忽长忽短」回归)。feature `real-log` 门控:种子是用户本地数据,不入仓,
/// 路径由 `LIUMA_REAL_LOG` 给出(未设即失败)。跑法:
/// `LIUMA_REAL_LOG=<session.jsonl> cargo test -p liuma-desktop \
///   --features real-log real_log_full_load`
#[cfg(feature = "real-log")]
#[gpui_kit::test]
fn real_log_full_load_direct_anchor_and_stable_scrollbar(cx: &mut TestAppContext) {
    use super::support::allow_host_parking;
    use gpui_kit::component::scroll::ScrollbarHandle as _;
    let real_log = std::env::var("LIUMA_REAL_LOG")
        .unwrap_or_else(|_| panic!("本测试需要 LIUMA_REAL_LOG 指向本地 session.jsonl"));
    let real_log = real_log.as_str();
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-desktop-reallog-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (bridge, _rx) = HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
        .expect("桥构建失败");
    let sid = bridge.host().create_session(None, None, None);
    let proj_dir = std::fs::read_dir(root.join("sessions"))
        .expect("会话根可读")
        .flatten()
        .find(|e| e.path().is_dir())
        .map(|e| e.path())
        .expect("项目目录存在");
    std::fs::copy(real_log, proj_dir.join(&sid).join("session.jsonl")).expect("真实日志拷贝失败");

    chat::chat_pane::nav_marker_reset();
    let store_cell = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<AppStore>>));
    let store_capture = store_cell.clone();
    let (_view, wcx) = cx.add_window_view(|_window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        *store_capture.borrow_mut() = Some(store.clone());
        WorkspaceView::new(store, cx)
    });
    let mut wcx = wcx.clone();
    let store = store_cell.borrow().clone().expect("store 未捕获");

    // 全量投影 + 锚点索引落位(58k 事件翻译在后台,轮询收敛)
    let mut ok = false;
    for _ in 0..120 {
        wcx.refresh().expect("刷新失败");
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let ready = cx.update(|app| {
            let st = store.read(app);
            st.state
                .chats
                .get(&sid)
                .is_some_and(|c| c.nodes.len() > 1000)
                && !st.chat.anchor_index.is_empty()
        });
        if ready {
            ok = true;
            break;
        }
    }
    assert!(ok, "全量投影未落位(超时)");
    let nodes = cx.update(|app| store.read(app).state.chats.get(&sid).unwrap().nodes.len());
    assert!(nodes > 1000, "真实日志应整段投影: nodes={nodes}");

    // 诊断:导航轨显隐三条件
    let diag = cx.update(|app| {
        let st = store.read(app);
        let list = &st.chat.chat_list;
        (
            st.chat.anchor_index.len(),
            f32::from(list.viewport_bounds().size.height),
            f32::from(list.max_offset_for_scrollbar().y),
            list.item_count(),
        )
    });
    let rail = wcx.debug_bounds("nav-rail");
    eprintln!(
        "[diag] anchors={} vp={:?} scrollable={:?} items={:?} rail={:?}",
        diag.0,
        diag.1,
        diag.2,
        diag.3,
        rail.is_some()
    );

    // 思考链路探针:投影后 assistant 节点的 reasoning 留存量
    let rstat = cx.update(|app| {
        let st = store.read(app);
        let nodes = st.state.chats.get(&sid).expect("chat 已投影").nodes.clone();
        let assistant = nodes
            .iter()
            .filter(|n| matches!(n, ChatNode::Assistant { .. }))
            .count();
        let with_reasoning = nodes
            .iter()
            .filter_map(|n| match n {
                ChatNode::Assistant { reasoning, .. } => Some(reasoning),
                _ => None,
            })
            .filter(|r| !r.is_empty())
            .count();
        let reason_chars: usize = nodes
            .iter()
            .filter_map(|n| match n {
                ChatNode::Assistant { reasoning, .. } => Some(reasoning.len()),
                _ => None,
            })
            .sum();
        let with_text = nodes
            .iter()
            .filter_map(|n| match n {
                ChatNode::Assistant { text, .. } => Some(text),
                _ => None,
            })
            .filter(|t| !t.is_empty())
            .count();
        (assistant, with_reasoning, reason_chars, with_text)
    });
    eprintln!(
        "[diag] assistant 节点={} 带思考={} 思考总字符={} 带正文={}",
        rstat.0, rstat.1, rstat.2, rstat.3
    );

    // 当前轮标记已绘制且 x 在画布内(离屏 = 「不亮」)
    let marker = chat::chat_pane::nav_marker_last();
    let (_, _mix, mx, _my, mbx, mbw) = marker.expect("当前轮标记从未绘制(「不亮」)");
    assert!(
        mx >= mbx + 16. && mx <= mbx + mbw && mbw > 0.,
        "标记 x 应在画布内: x={mx} canvas=[{mbx}, {}]",
        mbx + mbw
    );

    // 滚动条比例域连续性:比例 = |offset.y| / extent 应恒等于
    // 顶行序号/总条数(构造保证;破坏即映射回退到了测高域)
    let check_ratio = |app: &App| -> (f32, f32) {
        let st = store.read(app);
        let handle = scroll::FullTrackHandle::new(&st.chat.chat_list, px(0.));
        let content = f32::from(handle.content_size().height);
        let offset = f32::from(-handle.offset().y);
        let top = st.chat.chat_list.logical_scroll_top().item_ix;
        let count = st.chat.chat_list.item_count();
        (offset / content.max(1.), top as f32 / count.max(1) as f32)
    };

    // 点击最远端(第一个)锚点:直达目标轮,无翻页等待
    let target = cx.update(|app| {
        let idx = &store.read(app).chat.anchor_index;
        idx.first()
            .map(|(seq, _)| format!("user:{seq}"))
            .expect("锚点索引非空")
    });
    cx.update(|app| {
        store.update(app, |s, cx| {
            let ix = s
                .chat
                .row_slots
                .iter()
                .position(|slot| match slot {
                    chat::RowSlot::Node { ix, .. } => {
                        s.current_nodes().get(*ix).map(|nd| nd.key()) == Some(target.as_str())
                    }
                    _ => false,
                })
                .expect("全量加载后首锚必在行槽内");
            s.jump_to_nav(ix, cx);
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();

    let at_target = cx.update(|app| {
        let st = store.read(app);
        let top = st.chat.chat_list.logical_scroll_top().item_ix;
        st.chat.row_slots.get(top).is_some_and(|s| match s {
            chat::RowSlot::Node { ix, .. } => {
                st.current_nodes().get(*ix).map(|nd| nd.key()) == Some(target.as_str())
            }
            _ => false,
        })
    });
    assert!(at_target, "点击首锚应直达目标轮 {target}");

    // 宽度锚定链(「右缘截断」回归锁):可见 assistant 正文盒
    // (asst-body)宽不得超出其外层行包裹(node-*,宽 = col_w)——
    // 链上任一层失去 Definite 宽(测量模式回落 MaxContent)即超宽
    let probe_pairs: Vec<(String, usize)> = cx.update(|app| {
        let st = store.read(app);
        let top = st.chat.chat_list.logical_scroll_top().item_ix;
        st.chat
            .row_slots
            .iter()
            .skip(top)
            .take(8)
            .filter_map(|slot| match slot {
                chat::RowSlot::Node { ix: n, .. } => match st.current_nodes().get(*n) {
                    Some(ChatNode::Assistant { key, text, .. }) if !text.is_empty() => {
                        Some((key.clone(), *n))
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect()
    });
    let mut samples = Vec::new();
    for (key, n) in &probe_pairs {
        let body_sel: &'static str = Box::leak(format!("asst-body-{key}").into_boxed_str());
        let node_sel: &'static str = Box::leak(format!("node-{n}").into_boxed_str());
        if let (Some(body), Some(node)) = (wcx.debug_bounds(body_sel), wcx.debug_bounds(node_sel)) {
            samples.push((f32::from(body.size.width), f32::from(node.size.width)));
        }
    }
    assert!(
        !samples.is_empty(),
        "可见区应有 assistant 正文样本(宽度链取证)"
    );
    for (body_w, node_w) in &samples {
        assert!(
            *body_w <= *node_w + 1.,
            "正文盒超出行宽(锚定链断): asst-body={body_w} node={node_w}"
        );
    }

    // 跳到顶部后滚动条比例 ≈ 0(顶行序号 0)——「到顶跳中间」回归:
    // 到顶再取一次读数,比例不得漂移(测高落定不得影响 thumb 位置)
    let (r1, l1) = cx.update(|app| check_ratio(app));
    assert!(l1 <= 0.05, "首锚在列表头部,逻辑比例应≈0: {l1}");
    assert!(
        (r1 - l1).abs() <= 0.03,
        "滚动条比例应等于逻辑比例(连续性构造): bar={r1} logical={l1}"
    );
    // 测高收尾(重测全量)后比例不变:thumb 位置与测高解耦
    cx.update(|app| {
        store.update(app, |s, cx| s.remeasure_chat_list(cx));
    });
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    let (r2, l2) = cx.update(|app| check_ratio(app));
    assert!(
        (r2 - l2).abs() <= 0.03 && (l2 - l1).abs() <= 0.01,
        "重测后滚动条比例不得漂移: bar={r2} logical={l2}(前值 {l1})"
    );

    // 滚到底:比例 ≈ 1(钉底跟随 = 条数比例)
    cx.update(|app| {
        store.update(app, |s, _| {
            s.chat.pinned = true;
            s.chat.chat_list.scroll_to(gpui_kit::ListOffset {
                item_ix: usize::MAX,
                offset_in_item: px(0.),
            });
        });
    });
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    let (_r3, l3) = cx.update(|app| check_ratio(app));
    assert!(l3 >= 0.95, "钉底后逻辑比例应≈1: {l3}");
    let _ = std::fs::remove_dir_all(root);
}
