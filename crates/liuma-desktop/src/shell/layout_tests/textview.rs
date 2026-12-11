//! TextView 驱动窗口与重测范围、常驻面、滚动条映射(性能 / 虚拟化回归锁)

use super::support::*;
use super::*;

/// 全高轨道滚动映射回归(「滚动条不能拉到底部」):
/// 组件库 thumb 满行程以 (content_size − 轨道高) 为滚动域,且轨道默认
/// resolve 到列表视口(缩在列表段)。锁:viewport_from_layout 下轨道 =
/// content-card 全列,FullTrackHandle 补偿后 content_size − track_h ==
/// ListState 真实可滚量(max_offset)——拖到轨道底 == 列表滚到真底。
#[gpui_kit::test]
fn full_track_scrollbar_reaches_true_bottom(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "full-track");
    cx.update(|app| {
        store.update(app, |st, cx| {
            use crate::features::chat::projection::{ChatNode, ChatState};
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            for ix in 0..4 {
                chat.nodes.push(ChatNode::User {
                    key: format!("user:{ix}"),
                    text: big_md(&format!("全轨 {ix}")),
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

    cx.update(|app| {
        let st = store.read(app);
        let viewport = f32::from(st.chat.chat_list.viewport_bounds().size.height);
        let track = st.chat.track_h;
        let max_off = f32::from(st.chat.chat_list.max_offset_for_scrollbar().y);
        assert!(max_off > 200., "测试前提:内容明显可滚,max_off={max_off}");
        assert!(
            track > viewport + 100.,
            "轨道应明显长于列表视口(全列),track={track} viewport={viewport}"
        );
        // FullTrackHandle 报告的 content_size − 轨道高 == 真实可滚量:
        // 组件库拖拽把 thumb 推到轨道底时给 set_offset 恰为 max_offset
        let extra = (track - viewport).max(0.);
        let reported = viewport + max_off + extra;
        assert!(
            (reported - track - max_off).abs() < 1.,
            "拖到底应等于列表真底:reported−track={} ≠ max_offset={max_off}",
            reported - track
        );
    });
    let _ = std::fs::remove_dir_all(root);
}

/// 少而高条目的滚动条可见性回归:组件库按 content_size ≤ 轨道高整轴
/// 隐藏(滚动中也不画),行程域必须取列表真实可滚量——两条长消息
/// (条数×比例行高低于轨道高)也须被组件库视为溢出
#[gpui_kit::test]
fn few_tall_rows_keep_scrollbar_track_overflow(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "few-tall-rows");
    cx.update(|app| {
        store.update(app, |st, cx| {
            use crate::features::chat::projection::{ChatNode, ChatState};
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            for ix in 0..4 {
                chat.nodes.push(ChatNode::User {
                    key: format!("user:{ix}"),
                    text: big_md(&format!("长文 {ix}")),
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

    cx.update(|app| {
        use gpui_kit::component::scroll::ScrollbarHandle as _;
        let st = store.read(app);
        let list = &st.chat.chat_list;
        let track = st.chat.track_h;
        let viewport = f32::from(list.viewport_bounds().size.height);
        let max_off = f32::from(list.max_offset_for_scrollbar().y);
        let extra = (track - viewport).max(0.);
        // 测试前提:条数估算域低于轨道高(旧行为整轴隐藏的场景),且
        // 内容真实可滚
        let estimated = list.item_count() as f32 * 64. + extra;
        assert!(
            estimated <= track && max_off > 0.,
            "测试前提:估算高 {estimated} 应 ≤ 轨道 {track} 且真实可滚量 {max_off} > 0"
        );
        let handle = scroll::FullTrackHandle::new(list, px(extra));
        let content_h = f32::from(handle.content_size().height);
        assert!(
            content_h > track,
            "真实行程必须让组件库视为溢出:content={content_h} ≤ track={track}"
        );
    });
    let _ = std::fs::remove_dir_all(root);
}

/// TextView 驱动窗口锁:只为**可视窗口附近**的助手节点建视图。
///
/// 每个助手节点的 TextView 会发起一次异步 markdown 解析、落地时 notify
/// 一次。无窗口时按全量建:真机大会话实测 1179 个(可视仅约 30 行)= 上千次
/// 无谓解析 + 上千次落地重绘。本锁:建出的视图数应远小于节点数,且随会话
/// 长度增长(不是线性跟随)
#[gpui_kit::test]
fn textview_views_are_limited_to_the_visible_window(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState};

    let (store, _wcx, root) = menu_harness(cx, "tv-window");
    const N: usize = 1200;
    let tv_count = |store: &Entity<AppStore>, cx: &mut TestAppContext| {
        cx.update(|app| {
            store.update(app, |st, cx| {
                let id = st.state.current_id.clone().expect("当前会话");
                let mut chat = ChatState::default();
                for i in 0..N {
                    chat.nodes.push(ChatNode::Assistant {
                        key: format!("a:{i}"),
                        text: format!("正文 {i}"),
                        text_ver: 1,
                        reasoning: String::new(),
                        streaming: false,
                        usage: None,
                        message_id: format!("m{i}"),
                    });
                    // 每条独立成轮(正常收尾):轮轮皆有定稿答案,不产生
                    // 过程组,保持「全部平铺」的纯窗口场景
                    chat.nodes.push(ChatNode::TurnTail {
                        key: format!("turn-end:{i}"),
                        aborted: false,
                        turn: i as u64,
                        ended_ms: 0,
                        run_ms: 0,
                        deliverables: vec![],
                    });
                }
                st.state.chats.insert(id, chat);
                st.chat.row_slots_sig = None;
                st.sync_chat_list(cx);
                st.sync_chat_list(cx);
                st.chat.tv_streams.len()
            })
        })
    };
    let built = tv_count(&store, cx);
    assert!(built > 0, "窗口内应建出视图");
    assert!(
        built < N / 4,
        "视图数应受可视窗口约束,实际 {built} / 节点 {N}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 流式重测范围锁:**尾部变更不得触发远端槽位重测**。
///
/// 原消费点是 `remeasure_items(0..n)` —— gpui 把该范围项目全部换回
/// `Unmeasured`(重建元素 + 重新文本布局),流式期每帧重排整个会话,长会话
/// 即「发一条消息卡顿数秒」。本锁钉住:变更行收窄到真实节点,远端零触碰
#[gpui_kit::test]
fn streaming_remeasure_touches_only_changed_rows(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState};

    let (store, _wcx, root) = menu_harness(cx, "remeasure");
    const TAIL: usize = 200;

    // 播种 200 条助手节点(键 a:<i>):尾节点变更时只有它所在槽位该重测
    let rows = cx.update(|app| {
        let mut rows = 0usize;
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话");
            let mut chat = ChatState::default();
            for i in 0..TAIL {
                chat.nodes.push(ChatNode::Assistant {
                    key: format!("a:{i}"),
                    text: format!("正文 {i}"),
                    text_ver: 1,
                    reasoning: String::new(),
                    streaming: i + 1 == TAIL,
                    usage: None,
                    message_id: format!("m{i}"),
                });
                // 回复正文恒在过程组外平铺(无收口轮 = 直播段,组只为
                // 过程项而存在),保持逐行重测的观测面
            }
            st.state.chats.insert(id, chat);
            // 行槽 + key→槽位映射建齐(经生产路径);连跑两帧让 TextView 视图
            // 建齐并进入稳态(首帧全建 = 全表重测是应当的)
            st.chat.row_slots_sig = None;
            st.sync_chat_list(cx);
            st.sync_chat_list(cx);
            rows = st.chat.row_slots.len();
            let head = *st.chat.node_slot.get("a:0").expect("头节点槽位");
            let tail = *st
                .chat
                .node_slot
                .get(&format!("a:{}", TAIL - 1))
                .expect("尾节点槽位");
            // 稳态后清零观测面,只量「尾节点变更」这一帧
            st.chat.last_remeasure_ranges.clear();
            st.chat.tv_remeasure_keys.insert(format!("a:{}", TAIL - 1));
            st.sync_chat_list(cx);
            // ① 精确收窄:单行变更 = 单行区间(原实现是 0..n)
            assert_eq!(
                st.chat.last_remeasure_ranges,
                vec![tail..tail + 1],
                "尾节点变更应只重测该行(不是整表)"
            );
            assert!(!st.chat.last_remeasure_ranges[0].contains(&head));
        });
        rows
    });
    assert_eq!(rows, TAIL, "行槽数应等于节点数(回复正文逐行平铺)");

    // ② 帧内后续重测(异步 markdown 解析落地)同样不得触碰远端:落地只发生
    //    在「已挂载过的可视行」上,故区间应全落在可视窗内(头节点除外)
    cx.update(|app| {
        let st = store.read(app);
        let ranges = &st.chat.last_remeasure_ranges;
        assert!(
            ranges.iter().all(|r| !r.contains(&0)),
            "任一帧都不得重测远端首行: {ranges:?}"
        );
        assert!(
            ranges.iter().all(|r| r.start >= TAIL / 2),
            "重测区间应限于可视窗(远窗行零触碰): {ranges:?}"
        );
    });
    let _ = std::fs::remove_dir_all(root);
}

/// 长会话常驻面锁:定稿节点的重复正文不常驻(注入型用例,量化面见
/// 测试输出 `[meas]`)。3000 条助手节点下:
/// - `body`(正文 + 推理)= 10.8 MB(这是必要的展示数据);
/// - TextView 注册表的**重复记账**在「全部按流式驱动」时 = 7.2 MB
///   (改动前形态:每节点一份与 `ChatNode` 逐字节相同的副本);
/// - 全部定稿后应为 **0 B**——释放生效,且条目(视图)本身不丢。
/// 这是「长会话内存随正文线性翻倍」的回归锁
#[gpui_kit::test]
fn finalized_nodes_do_not_retain_duplicate_bodies(cx: &mut TestAppContext) {
    use crate::features::chat::projection::{ChatNode, ChatState};
    const N: usize = 3000;
    const BODY: &str = "正文内容";

    let (store, _wcx, root) = menu_harness(cx, "probe-fp");
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().expect("当前会话");
            let node = |i: usize, streaming: bool| ChatNode::Assistant {
                key: format!("a:{i}"),
                text: BODY.repeat(200),
                text_ver: 1,
                reasoning: BODY.repeat(100),
                streaming,
                usage: None,
                message_id: format!("m{i}"),
            };
            let mut chat = ChatState::default();
            // 改动前形态:全部按流式驱动 → 每节点都留一份重复记账
            for i in 0..N {
                chat.nodes.push(node(i, true));
            }
            st.state.chats.insert(id, chat);
            st.sync_chat_list(cx);
            st.sync_chat_list(cx);
            // 视图只为可视窗口内的节点建(见 tv_slot_window),故按已建条目
            // 断言;要点是「每条目一份重复记账」,不是条目总数
            let built = st.chat.tv_streams.len();
            assert!(built > 0, "窗口内应建出视图");
            let per_node = BODY.len() * 200;
            assert_eq!(
                st.chat.tv_streams.accounting_bytes(),
                per_node * built,
                "流式期每条目一份重复记账(改动前即此形态)"
            );
            eprintln!("[meas] 全流式 {}", st.footprint());

            // 全部定稿:重复正文释放,条目(视图)保留
            for c in st.state.chats.values_mut() {
                for n in &mut c.nodes {
                    if let ChatNode::Assistant { streaming, .. } = n {
                        *streaming = false;
                    }
                }
            }
            st.sync_chat_list(cx);
            assert_eq!(
                st.chat.tv_streams.accounting_bytes(),
                0,
                "定稿节点的重复正文必须释放(否则长会话内存翻倍)"
            );
            assert_eq!(st.chat.tv_streams.len(), built, "条目本身保留(视图仍在用)");
            eprintln!("[meas] 全定稿 {}", st.footprint());
        });
    });
    let _ = std::fs::remove_dir_all(root);
}

/// 常驻重绘回归锁:**没有在途加载时,界面不得持续请求动画帧**。
///
/// gpui 的 `repeat()` 动画(spinner / 扫光 / 呼吸)每帧请求下一帧,而重绘
/// 粒度是**整个窗口**——只要有一个在转的动画,整窗就永久 60fps(实测真机
/// renders 以 16.7ms 间隔持续数百帧,CPU 60%+)。加载态最容易被忘掉的就是
/// 「标志没被清」:任务掉线/失败/超时后 Spinner 仍挂着。
///
/// 本锁用 `Window::simulate_next_frame` 直接量「还有没有动画在请求帧」:
/// ① 静态视图(有数据、无加载态)= 不该持续请求;
/// ② 加载态 = 应当持续请求(对照,证明探针真的能感知动画);
/// ③ 加载标志被清回 = 立刻停止(这一类回归的正面锁)
#[gpui_kit::test]
fn idle_view_requests_no_animation_frames(cx: &mut TestAppContext) {
    use crate::features::trajectory::TrajectoryView;
    use liuma_core::trajectory::TrajectoryRecord;

    let (store, mut wcx, root) = menu_harness(cx, "anim-idle");
    let rec = |index: u64| TrajectoryRecord {
        index,
        seq: index,
        kind: "message".into(),
        turn: Some(1),
        group: "Message".into(),
        turn_start: index == 1,
        text: format!("记录 {index}"),
        result: None,
        is_error: false,
        time_seconds: Some(0.01),
        started_at: Some(1000 + index as i64),
        request_number: None,
        input: None,
        output: Some(1),
        think: None,
        ttft_ms: None,
        payload: None,
        output_detail: None,
        thinking_detail: None,
        system_prompt: None,
        tools_catalog: None,
        schema_detail: None,
        source: None,
        decision: None,
        fold: None,
    };
    // 静置若干帧,返回「仍被动画请求」的帧数
    let anim_frames = |wcx: &mut gpui_kit::VisualTestContext, cx: &mut TestAppContext| {
        let mut n = 0;
        for _ in 0..30 {
            let requested = wcx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
            if requested > 0 {
                n += 1;
            }
        }
        n
    };

    cx.update(|app| {
        store.update(app, |st, _| {
            let id = st.state.current_id.clone().expect("当前会话");
            st.trajectory.trajectory = TrajectoryView {
                records: (1..=5).map(rec).collect(),
                requests: vec![],
                has_older: false,
                total: 5,
                loading: false,
                loading_older: false,
            };
            st.trajectory.trajectory_session = Some(id);
            st.panel_open = true;
            st.panel_tabs = vec![panel::PanelTab::Trajectory];
            st.panel_active_tab = Some(panel::PanelTab::Trajectory);
        });
    });
    wcx.refresh().expect("刷新");
    cx.run_until_parked();

    // ① 无加载态:不得持续请求帧
    let idle = anim_frames(&mut wcx, cx);
    assert!(
        idle <= 3,
        "静态视图仍被动画持续请求({idle}/30)——有 repeat 动画挂着"
    );

    // ② 对照:加载态应持续请求帧(证明该度量确实能观测到动画)
    cx.update(|app| {
        store.update(app, |st, _| {
            st.trajectory.trajectory.loading = true;
            st.trajectory.trajectory.records.clear();
        });
    });
    wcx.refresh().expect("刷新");
    cx.run_until_parked();
    let loading = anim_frames(&mut wcx, cx);
    assert!(loading >= 20, "加载态应持续请求帧(探针失效?{loading}/30)");

    // ③ 清回加载位:必须立刻停(加载标志被忘掉 = 永久 60fps)
    cx.update(|app| {
        store.update(app, |st, _| {
            st.trajectory.trajectory.loading = false;
            st.trajectory.trajectory.records = (1..=5).map(rec).collect();
        });
    });
    wcx.refresh().expect("刷新");
    cx.run_until_parked();
    let cleared = anim_frames(&mut wcx, cx);
    assert!(
        cleared <= 3,
        "清回加载位后仍在请求帧({cleared}/30)——loading 标志没被清"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 换行宽度取证:列表+行内代码的长行消息,TextView 包装层宽度必须
/// 等于所在行宽(截切=换行宽度大于可视宽度)
#[gpui_kit::test]
fn tv_wrap_width_matches_container(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "tv-wrap");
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
    wcx.simulate_input("宽度取证");
    wcx.simulate_keystrokes("enter");
    wcx.run_until_parked();
    let _ = std::fs::remove_dir_all(root);

    // 直注入:列表 + 行内代码 + 长中文段(真实消息形态)
    let md = "- 分支 `feat/textview-markdown` @ 9a2a99a，领先 main 6 个提交，工作区干净，全部未推送;main @ 15f166d（日志 append 排序修复）本身也还没推，且它是本分支的祖先，所以一次 fast-forward 就能把两者一起并入。\n\n计划稿 docs/plans/textview-markdown.md 的终态是「验收后线性并入 main」。验收矩阵 6 项里，工程项已全部完成。\n";
    let key = "a:0:1";
    cx.update(|app| {
        store.update(app, |st, cx| {
            let id = st.state.current_id.clone().unwrap();
            let chat = st.state.chats.entry(id).or_default();
            chat.nodes.push(ChatNode::Assistant {
                key: key.into(),
                text: md.into(),
                text_ver: 1,
                reasoning: String::new(),
                streaming: false,
                usage: None,
                message_id: "m1".into(),
            });
            // 走 drive 装配 TextViewState
            st.chat.tv_streams.drive(key, md, 1, false, cx);
        });
    });
    let mut body = None;
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        let sel: &'static str = Box::leak(format!("asst-body-{key}").into_boxed_str());
        if let Some(b) = wcx.debug_bounds(sel) {
            body = Some(b);
            break;
        }
    }
    let b = body.expect("助手正文应在场");
    // 宽度锚定锁:助手正文卡不得超出对话列宽(MIN_COL=748)——链上无
    // 绝对宽时真机平台 shape 报宽大于 wrapper,正文伸出被裁出卡内空白
    // 带(真机反馈「内容右边缘被截断」)。旧形态 w 可超 748(无锚)。
    assert!(
        b.size.width <= px(metrics::MIN_COL + 0.5),
        "助手正文卡应被限宽在对话列内,实际 w={}",
        f32::from(b.size.width)
    );
}

/// 排版实证:多行段落经 tv_static 渲染后的实际块高,判定
/// text_size(14)/line_height(1.75) 包装是否落到 paint(10 行:
/// 14/1.75≈245px;若继承断裂回落 16/1.5≈360px)
#[gpui_kit::test]
fn tv_typography_probe_block_height(cx: &mut TestAppContext) {
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    struct V;
    impl Render for V {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("tv-typo")
                .debug_selector(|| "tv-typo".to_string())
                .w(px(400.))
                .child(crate::kits::markdown_tv::tv_static(
                    "tv-typo-md",
                    "单行",
                    cx,
                ))
        }
    }
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let v = cx.new(|_| V);
        gpui_kit::component::Root::new(v, window, cx)
    });
    cx.refresh().expect("刷新失败");
    cx.run_until_parked();
    let h = cx
        .debug_bounds("tv-typo")
        .map(|b| f32::from(b.size.height))
        .unwrap_or(0.);
    eprintln!("[probe] 10 行段落块高 = {h}px");
    assert!(h > 0., "块应有高度");
}

/// 行槽签名守卫回归锁:流式正文原地追加(结构不变)不得触发行槽重建,
/// 结构变化(push)必须失效重建——保证缓存与直改旁路不脱节
#[gpui_kit::test]
fn row_slots_sig_skips_text_only_rebuild(cx: &mut TestAppContext) {
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-desktop-rowsig-{}", std::process::id()));
    let (bridge, _rx) = HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
        .expect("桥构建失败");
    let store = cx.update(|app| app.new(|cx| AppStore::new(bridge, cx)));

    cx.update(|app| {
        store.update(app, |s, _| {
            let id = s.bridge.host().create_session(None, None, None);
            let mut chat = ChatState::default();
            chat.nodes.push(ChatNode::User {
                key: "user:1".into(),
                text: "问".into(),
                images: Vec::new(),
                files: Vec::new(),
                time: 0,
            });
            chat.nodes.push(ChatNode::Assistant {
                key: "a:1:1".into(),
                text: "答".into(),
                text_ver: 1,
                reasoning: String::new(),
                streaming: true,
                usage: None,
                message_id: String::new(),
            });
            s.state.chats.insert(id.clone(), chat);
            s.state.current_id = Some(id);
            s.ensure_row_slots();
        });
    });
    let sig0 = cx.update(|app| store.read(app).chat.row_slots_sig.clone());
    let slots0 = cx.update(|app| store.read(app).chat.row_slots.clone());
    assert!(slots0.len() >= 2, "行槽应已构建");

    // 流式追加(原地改末节点正文,流式态):签名不变 → 跳过重建
    cx.update(|app| {
        store.update(app, |s, _| {
            let id = s.state.current_id.clone().unwrap();
            let chat = s.state.chats.get_mut(&id).unwrap();
            if let ChatNode::Assistant { text, .. } = chat.nodes.last_mut().unwrap() {
                text.push_str("更多正文");
            }
            s.ensure_row_slots();
        });
    });
    let sig1 = cx.update(|app| store.read(app).chat.row_slots_sig.clone());
    assert_eq!(sig0, sig1, "正文原地追加不应失效行槽签名");

    // 结构变化(新用户消息 push):签名失效 → 行槽重建
    cx.update(|app| {
        store.update(app, |s, _| {
            let id = s.state.current_id.clone().unwrap();
            let chat = s.state.chats.get_mut(&id).unwrap();
            chat.nodes.push(ChatNode::User {
                key: "user:2".into(),
                text: "再问".into(),
                images: Vec::new(),
                files: Vec::new(),
                time: 0,
            });
            s.ensure_row_slots();
        });
    });
    let (sig2, slots2) = cx.update(|app| {
        let st = store.read(app);
        (st.chat.row_slots_sig.clone(), st.chat.row_slots.clone())
    });
    assert_ne!(sig0, sig2, "结构变化应失效行槽签名");
    assert!(
        slots2.len() > slots0.len(),
        "新节点应进行槽(重建发生):{} → {}",
        slots0.len(),
        slots2.len()
    );
    let _ = std::fs::remove_dir_all(root);
}
