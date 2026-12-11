//! `layout_tests` 各主题文件共用的测试装配:菜单 harness 族(AppHost(fake)
//! + AppStore + Root)、键鼠点击 / 等待 / 轮询、长文本与会话夹具。只放被
//! 两个以上主题用到的东西;只服务一个主题的辅助留在那个主题的文件里。

use super::*;

pub(super) fn long_para(seed: usize) -> String {
    let unit = "深度迭代消息流布局验证文本,包含中英混排 English words 与标点!";
    unit.repeat(8 + seed % 5)
}

pub(super) fn big_md(prefix: &str) -> String {
    format!(
        "{prefix} 段落,**加粗** 与 `code`。{long}\n\n- 甲:{long}\n- 乙:{long}\n\n```rust\nfn main() {{ println!(\"hi\"); }}\n```\n\n| A | B |\n|:--|--:|\n| 1 | 2 |\n\n尾段 {long}\n",
        prefix = prefix,
        long = long_para(3),
    )
}

pub(super) fn send_roundtrip(
    cx: &mut TestAppContext,
    fake: bool,
    message: &str,
    seed: Option<&std::path::Path>,
) {
    use futures::StreamExt as _;

    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let key = if fake {
        String::new()
    } else {
        // 真实模式用例(仅 feature `real-llm` 下编译)依赖环境变量
        // DEEPSEEK_API_KEY;缺席即失败,不静默跳过
        std::env::var("DEEPSEEK_API_KEY")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| panic!("真实模式用例需要 DEEPSEEK_API_KEY"))
    };
    let root = std::env::temp_dir().join(format!(
        "liuma-desktop-send-{}-{}-{}",
        if fake { "fake" } else { "real" },
        std::process::id(),
        SEND_ROUNDTRIP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    ));
    // 并行用例各自持有唯一根,不开场互删目录
    static SEND_ROUNDTRIP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let (bridge, frames_rx) =
        HostBridge::new_at(root.join("ws"), fake, &key, Some(root.join("sessions")))
            .expect("桥构建失败");

    // 种子历史:新建会话落位后覆写日志(此时尚未 attach,重载安全)
    let seeded = if let Some(src) = seed {
        let id = bridge.host().create_session(None, None, None);
        let proj_dir = std::fs::read_dir(root.join("sessions"))
            .expect("会话根可读")
            .flatten()
            .find(|e| e.path().is_dir())
            .map(|e| e.path())
            .expect("project 目录存在");
        let target = proj_dir.join(&id).join("session.jsonl");
        std::fs::copy(src, &target).expect("种子日志覆写失败");
        eprintln!("[seed] {src:?} → {target:?}");
        true
    } else {
        false
    };

    let store_cell = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<AppStore>>));
    let store_capture = store_cell.clone();
    let (view, wcx) = cx.add_window_view(|window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        store.update(cx, |s, cx| {
            s.attach_window_state(window, cx);
        });
        // 帧泵(与 main.rs 同款)
        let pump = store.clone();
        store.update(cx, |_, cx| {
            cx.spawn(async move |_this, cx| {
                let mut rx = frames_rx;
                while let Some(frame) = rx.next().await {
                    pump.update(cx, |s, cx| s.apply_frame(frame, cx));
                }
                Ok::<(), anyhow::Error>(())
            })
            .detach();
        });
        // 新建会话(同步建 + 异步打开;种子场景下首个即种子会话,
        // AppStore::new 已自动打开)
        if !seeded {
            store.update(cx, |s, cx| s.create_session(cx));
        }
        *store_capture.borrow_mut() = Some(store.clone());
        let view = cx.new(|cx| WorkspaceView::new(store.clone(), cx));
        gpui_kit::component::Root::new(view, window, cx)
    });

    wcx.run_until_parked();
    // 真实用户路径:先布局 → 点击输入区聚焦 → 键入 + 回车
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();
    let bounds = wcx
        .debug_bounds("composer-hit")
        .expect("composer 输入区 bounds 缺失");
    let center = gpui_kit::Point {
        x: bounds.origin.x + bounds.size.width / 2.,
        y: bounds.origin.y + bounds.size.height / 2.,
    };
    wcx.simulate_click(center, gpui_kit::Modifiers::default());
    wcx.run_until_parked();
    wcx.simulate_input(message);
    wcx.simulate_keystrokes("enter");
    wcx.run_until_parked();

    let store = store_cell.borrow().clone().expect("store 未捕获");
    let current = cx.update(|app| store.read(app).state.current_id.clone());
    assert!(current.is_some(), "新建会话应已成为当前会话");

    // 用户气泡应到达(user/message 事件经帧泵);回复流式较慢,
    // 轮询等待(真时序:fake ~16s / 真实 LLM ~90s)。
    // 种子场景的全量投影取证(60 轮 ≥100 surface nodes)并入同一轮询窗
    // ——历史分页载入是异步帧,负载下落定时刻不定,一次性前置断言会抢跑
    let rounds = if fake { 80 } else { 450 };
    let mut user_ok = false;
    let mut assistant_text = String::new();
    let mut projected_ok = !seeded;
    for _ in 0..rounds {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        let snapshot = cx.update(|app| store.read(app).current_nodes().to_vec());
        for node in &snapshot {
            match node {
                ChatNode::User { text, .. } if text == message => {
                    user_ok = true;
                }
                ChatNode::Assistant { text, .. } => {
                    assistant_text = text.clone();
                }
                _ => {}
            }
        }
        if seeded && snapshot.len() >= 100 {
            // 全量投影取证:60 轮种子应整段投影(≥120 surface),
            // 回归锁不退化为空会话链路
            projected_ok = true;
        }
        if user_ok && !assistant_text.is_empty() && projected_ok {
            break;
        }
    }
    assert!(projected_ok, "全量投影未就位(种子历史载入断裂)");
    assert!(user_ok, "用户气泡未出现(发送链断裂:before user/message)");
    assert!(
        !assistant_text.is_empty(),
        "助手回复未出现(turn 事件未回流)"
    );
    // 诊断回显:测试自己这一轮的完整事件尾部
    if let Some(id) = &current
        && let Ok(entries) = std::fs::read_dir(root.join("sessions"))
    {
        for entry in entries.flatten() {
            let log = entry.path().join(id).join("session.jsonl");
            if let Ok(content) = std::fs::read_to_string(&log) {
                for line in content
                    .lines()
                    .rev()
                    .take(10)
                    .collect::<Vec<_>>()
                    .iter()
                    .rev()
                {
                    eprintln!("[diag] {line}");
                }
            }
        }
    }
    let _ = view;
    let _ = std::fs::remove_dir_all(root);
}

/// 菜单交互测试公共装配:fake 桥 + store + 视图 + 帧泵 + 首帧刷新
pub(super) fn menu_harness(
    cx: &mut TestAppContext,
    tag: &str,
) -> (
    Entity<AppStore>,
    gpui_kit::VisualTestContext,
    std::path::PathBuf,
) {
    menu_harness_opts(cx, tag, false)
}

/// 工作区预置 AGENTS.md 的变体(attach 基线注入路径的行为锁环境)
pub(super) fn menu_harness_agents(
    cx: &mut TestAppContext,
    tag: &str,
) -> (
    Entity<AppStore>,
    gpui_kit::VisualTestContext,
    std::path::PathBuf,
) {
    menu_harness_opts(cx, tag, true)
}

pub(super) fn menu_harness_opts(
    cx: &mut TestAppContext,
    tag: &str,
    agents_md: bool,
) -> (
    Entity<AppStore>,
    gpui_kit::VisualTestContext,
    std::path::PathBuf,
) {
    menu_harness_opts_inner(cx, tag, agents_md, false)
}

/// 不预置引导完成的变体(onboarding 模态专项用例)
pub(super) fn menu_harness_onboarding(
    cx: &mut TestAppContext,
    tag: &str,
) -> (
    Entity<AppStore>,
    gpui_kit::VisualTestContext,
    std::path::PathBuf,
) {
    menu_harness_opts_inner(cx, tag, false, true)
}

pub(super) fn menu_harness_opts_inner(
    cx: &mut TestAppContext,
    tag: &str,
    agents_md: bool,
    keep_onboarding: bool,
) -> (
    Entity<AppStore>,
    gpui_kit::VisualTestContext,
    std::path::PathBuf,
) {
    use futures::StreamExt as _;
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
        bind_global_keys(app);
    });
    allow_host_parking(cx);
    let root =
        std::env::temp_dir().join(format!("liuma-desktop-menu-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let ws = root.join("ws");
    if agents_md {
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        std::fs::write(ws.join("AGENTS.md"), "# 项目规范\n\n用 Rust。").expect("write AGENTS.md");
    }
    let (bridge, frames_rx) =
        HostBridge::new_at(ws, true, "", Some(root.join("sessions"))).expect("桥构建失败");
    // 技能家目录隔离:真实 ~/.agents/skills 的技能会泄进 `/` 菜单技能节
    // (session_skills 扫真实 home),撑高菜单把命令行测的 goal 行顶出
    // 窗口顶、点击落空。测试统一注入空目录;需要技能夹具的测试再写入
    bridge
        .host()
        .set_skill_user_home(Some(root.join("skills-home")));
    let store_cell = std::rc::Rc::new(std::cell::RefCell::new(None::<Entity<AppStore>>));
    let store_capture = store_cell.clone();
    let (_view, wcx) = cx.add_window_view(|window, cx| {
        let store = cx.new(|cx| AppStore::new(bridge, cx));
        store.update(cx, |s, cx| {
            s.attach_window_state(window, cx);
        });
        // 取证守卫:store drop 时清理临时根;panic 时保留并打印路径
        store.update(cx, |s, _| s.temp_root = Some(root.clone()));
        // 共享夹具不测首运行 onboarding 模态(模态遮罩会拦截点击与
        // 断言);统一标记引导完成,专项用例走 menu_harness_onboarding
        if !keep_onboarding {
            store.update(cx, |s, cx| {
                let _ = s.bridge.host().set_onboarded();
                s.settings_refresh(cx);
                s.recalc_onboarding();
            });
        }
        // 帧泵(与 main.rs 同款;plan/事件回流依赖)
        let pump = store.clone();
        store.update(cx, |_, cx| {
            cx.spawn(async move |_this, cx| {
                let mut rx = frames_rx;
                while let Some(frame) = rx.next().await {
                    pump.update(cx, |s, cx| s.apply_frame(frame, cx));
                }
                Ok::<(), anyhow::Error>(())
            })
            .detach();
        });
        *store_capture.borrow_mut() = Some(store.clone());
        let view = cx.new(|cx| WorkspaceView::new(store, cx));
        // Root 包裹(与 main/send_roundtrip 同款):Input 点击路径
        // 经 Root::read 取 window root,裸 WorkspaceView 会 unwrap panic
        gpui_kit::component::Root::new(view, window, cx)
    });
    wcx.run_until_parked();
    wcx.refresh().expect("窗口刷新失败");
    wcx.run_until_parked();
    let store = store_cell.borrow().clone().expect("store 未捕获");
    // 克隆解除对 cx 的借用(VisualTestContext Clone + Deref 到
    // TestAppContext,内部 Arc 共享,测试可交替用 cx / wcx)
    (store, wcx.clone(), root)
}

/// 键盘「按下 + 抬起」回车。
///
/// `simulate_keystrokes` 只发 KeyDown(window.rs:5365),而 div 的键盘激活
/// 要求在 **KeyUp** 上落 `ClickEvent::Keyboard`(elements/div.rs:3036
/// 「Press enter, space to trigger click」)—— 故按钮的键盘激活须补齐
/// KeyUp。真实平台两者都发,这不是测试专属路径。
pub(super) fn press_enter(wcx: &mut gpui_kit::VisualTestContext) {
    let keystroke = gpui_kit::Keystroke::parse("enter").expect("enter 可解析");
    wcx.simulate_event(gpui_kit::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    wcx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
}

/// 展开当前行槽里的**全部过程组**(测试便利)。
///
/// 组默认收拢成一行组头,组体(工具行/思考行/卡内件)在展开前不建
/// 节点。凡是断言组内件几何/交互的用例,先调它
/// 把组体放出来,别去改产品默认。
pub(super) fn open_all_groups(cx: &mut TestAppContext, store: &Entity<AppStore>) {
    cx.update(|app| {
        store.update(app, |st, cx| {
            let keys: Vec<String> = st
                .chat
                .row_slots
                .iter()
                .filter_map(|s| match s {
                    chat::RowSlot::Group { key, .. } => Some(key.clone()),
                    _ => None,
                })
                .collect();
            for key in keys {
                st.chat.open_groups.insert(key);
            }
            st.chat.open_turns_ver += 1;
            st.ensure_row_slots();
            cx.notify();
        });
    });
}

/// 按 debug selector 点击元素中心
pub(super) fn click_sel(wcx: &mut gpui_kit::VisualTestContext, sel: &'static str) {
    let b = wcx
        .debug_bounds(sel)
        .unwrap_or_else(|| panic!("selector {sel} bounds 缺失"));
    let pt = gpui_kit::Point {
        x: b.origin.x + b.size.width / 2.,
        y: b.origin.y + b.size.height / 2.,
    };
    // 悬停前置 + 重绘 + 取新坐标再点击:①真实用户的光标在点击前总在
    // 场,命中盒随 hover 门控/懒注册的控件(mermaid 段控等)对裸
    // simulate_click 会静默落空;②重绘会推进滑入动画,弹层按钮的落位
    // 可能移动——点击必须取重绘后的新坐标。
    // pressed_button 必须为 None(裸悬停):带 Left 会让框架认为按键
    // 已按下,随后的 down-up 点击对序列不一致,慢机上 on_click 路由
    // 退化。**不要**在此推进时钟:300ms 推进会触发 hover 延迟的
    // tooltip/浮层展开,反而挡住目标命中(mermaid 拖选回归实证),且
    // 对弹窗取消落空无救治(runner 两轮实证)——慢机根因另查
    wcx.simulate_mouse_move(pt, None::<MouseButton>, gpui_kit::Modifiers::default());
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let pt = wcx
        .debug_bounds(sel)
        .map(|b| gpui_kit::Point {
            x: b.origin.x + b.size.width / 2.,
            y: b.origin.y + b.size.height / 2.,
        })
        .unwrap_or(pt);
    wcx.simulate_click(pt, gpui_kit::Modifiers::default());
}

/// 读 harness 临时根下全部 session.jsonl 的 session/mode 序列(plan 回归
/// 锁与失败诊断共用;任何读失败静默跳过 —— 诊断路径自身不得 panic)
pub(super) fn log_mode_sequence(root: &std::path::Path) -> Vec<String> {
    let mut modes = Vec::new();
    let Ok(projects) = std::fs::read_dir(root.join("sessions")) else {
        return modes;
    };
    for proj in projects.flatten() {
        let Ok(files) = std::fs::read_dir(proj.path()) else {
            continue;
        };
        for f in files.flatten() {
            let log = f.path().join("session.jsonl");
            if !log.is_file() {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&log) else {
                continue;
            };
            for line in text.lines() {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(line)
                    && v["type"] == "session/mode"
                    && let Some(m) = v["data"]["mode"].as_str()
                {
                    modes.push(m.to_string());
                }
            }
        }
    }
    modes
}

/// HostBridge 是专任 tokio runtime:帧通道与 oneshot 的唤醒天然从
/// tokio 线程跨到测试线程。新 zed test-scheduler(≥badf23c)把「测试
/// 线程外唤醒本地任务」记成非确定性失误,end_test 即炸;开 parking
/// = zed 对含真实 I/O 测试的官方逃生门,恢复 gpui 0.2.2 语义
/// (测试自有轮询护栏 wait_permission / sleep+run_until_parked 承接)。
pub(super) fn allow_host_parking(cx: &mut TestAppContext) {
    cx.background_executor.allow_parking();
}

/// 轮询直到谓词命中或超时(返回命中值;超时返回 None 由调用方断言)。
/// 宿主往返跑在真实线程上,`run_until_parked` 探不到它的进度——固定
/// 次数的 park 后立即断言等于和线程调度打赌(全量并行时几十个进程内
/// 运行时互相争抢,往返常落在最后一次 park 之后)。轮询三件套:真实
/// sleep 放行宿主线程、advance_clock 驱动去抖/延迟效果、park 抽干测试
/// 执行器。这是本文件 first_message_titles_session / wait_permission
/// 既有手法的统一化。
pub(super) fn eventually<T>(
    cx: &mut TestAppContext,
    mut pred: impl FnMut(&mut TestAppContext) -> Option<T>,
) -> Option<T> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(v) = pred(cx) {
            return Some(v);
        }
        if std::time::Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(50));
        cx.run_until_parked();
    }
}

/// 轮询宿主会话权限直到期望值或超时(异步 set_permission 落盘日志事件,
/// 与 liuma-core 侧 wait_log_sandbox 同义;desktop 测试环境用真实线程阻塞)。
pub(super) fn wait_permission(host: &liuma_core::registry::AppHost, id: &str, want: &str) {
    // 满载下宿主往返可远超 3s:窗口对齐全族 10s(命中即返)
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while host.session_permission(id) != want && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// billing 系 mock 服务器在回环:清环境代理再起(reqwest 吃 http_proxy
/// 系变量且不豁免回环,带代理的 CI/开发机会把 mock 流量送进代理;
/// 宿主侧客户端在此后构建,时序安全)
pub(super) fn clear_env_proxies() {
    for k in [
        "http_proxy",
        "https_proxy",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "all_proxy",
    ] {
        // SAFETY: 测试基线——仅 billing 回环 mock 用例调用,清代理是
        // 它们的共同期望状态
        unsafe { std::env::remove_var(k) }
    }
}

/// 轮询等待选择器出现(树/预览装载走真实异步:refresh + park + 小睡,
/// 见异步断言纪律);超时 panic 带选择器名
pub(super) fn wait_bounds(
    cx: &mut TestAppContext,
    wcx: &mut gpui_kit::VisualTestContext,
    sel: &'static str,
) -> Bounds<Pixels> {
    for _ in 0..300 {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        if let Some(b) = wcx.debug_bounds(sel) {
            return b;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    panic!("selector {sel} 等待超时");
}

/// [`wait_bounds`] 的出现/消失双档:want = 期望在场态。归档动作的
/// 回填 oneshot 唤醒自 tokio 线程跨入,run_until_parked 不等外部线程,
/// 异步断言须真实线程轮询承接(同 wait_permission 纪律)
pub(super) fn wait_bounds_state(
    cx: &mut TestAppContext,
    wcx: &mut gpui_kit::VisualTestContext,
    sel: &'static str,
    want: bool,
) {
    // 满载过载(多测试并行 × 各自宿主 runtime)下宿主往返可远超 4.5s:
    // 窗口放宽到 10s,命中即返不拖慢常径
    for _ in 0..400 {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        if wcx.debug_bounds(sel).is_some() == want {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    panic!("selector {sel} 等待超时(期望在场={want})");
}

/// 点击并验证效果,未达则重取坐标再点(至多 3 击,每击后 5s 轮询)。
/// 慢 runner 上弹层布局在字体解析/入场沉降完成前会跨帧漂移,单发点击
/// 打在按钮「上一帧」的位置上会静默落空——真实用户对没反应的按钮
/// 就是再点一次。谓词轮询兼承 [`wait_bounds_state`] 纪律(真实 sleep
/// 放行宿主线程 + park 抽干)。产品行为由谓词断言兜底,重试不掩盖
/// 任何「点了没效果」的真实缺陷(谓词不过即 panic)
pub(super) fn click_until(
    cx: &mut TestAppContext,
    wcx: &mut gpui_kit::VisualTestContext,
    sel: &'static str,
    mut effect: impl FnMut(&mut TestAppContext, &mut gpui_kit::VisualTestContext) -> bool,
) {
    for attempt in 1..=3 {
        click_sel(wcx, sel);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            wcx.refresh().expect("刷新失败");
            cx.update(|_: &mut App| {});
            cx.run_until_parked();
            if effect(cx, wcx) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        eprintln!("[click_until] 第 {attempt} 击后效果未达,重取坐标重试");
    }
    panic!("点击 {sel} 三击后效果仍未达成");
}

/// 渲染推进三连(run_until_parked + refresh + run_until_parked)。
/// 末尾补一次窗口访问:gpui-fast 的帧完成在 update 边界才落地
/// (park/refresh 只置脏不触发),不补这一拍,紧随的断言会读到
/// 换帧前的旧画面(实测:settle 后首读陈旧、次读起全部正确)
pub(super) fn settle(wcx: &mut gpui_kit::VisualTestContext) {
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    wcx.update(|_, _| ());
}

/// Bounds 右/下缘(Bounds 无 max_x/max_y 方法)
pub(super) fn bounds_right(b: Bounds<Pixels>) -> Pixels {
    b.origin.x + b.size.width
}

/// 推进动画时钟 n 帧。库 Accordion 的进场与退场都走弹簧,**静置等不到**
/// (只 `refresh` 不推时钟,`progress` 停在原地),必须显式 `advance_clock`。
pub(super) fn advance_spring(wcx: &mut gpui_kit::VisualTestContext, frames: usize) {
    for _ in 0..frames {
        wcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        wcx.refresh().expect("刷新失败");
    }
}
