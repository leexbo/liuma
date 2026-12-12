//! 输入区各下拉:权限 / 模型 / hero 模式、根级菜单的外点关闭与悬浮位置

use super::support::*;
use super::*;

/// 权限下拉全链路:开菜单 → 点「完全权限」→ **风险确认弹窗**(取消不动 /
/// 确认才切)→ 宿主落 sandbox/mode 事件 + 缓存回写 +
/// 菜单关(豁免机制保证行点击不被外点关闭吞掉)
#[gpui_kit::test]
fn composer_menu_open_select_permission(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "perm");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    let host = cx.update(|app| store.read(app).bridge.host().clone());

    // 取消路径:弹窗出现 → 取消 → 权限不动、弹窗关、菜单已收
    click_sel(&mut wcx, "chip-perm");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("完全权限").is_some(),
        "权限菜单未弹出(触发/豁免链断裂)"
    );
    click_sel(&mut wcx, "完全权限");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("full-access-card").is_some(),
        "完全权限风险确认弹窗未出现"
    );
    // 弹窗退场不走 debug_bounds(该 map 只增不清,残留不可靠),以
    // store 确认态兜底;点击带效果验证与有界重试(慢 runner 弹层
    // 沉降期单击会落空,run 8 实证)
    click_until(cx, &mut wcx, "full-access-cancel", |cx, _| {
        cx.update(|app| store.read(app).settings.full_access_confirm.is_none())
    });
    assert_ne!(
        host.session_permission(&id),
        "full-access",
        "取消路径不应切换权限"
    );
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-perm-menu").is_none(),
        "ask 应顺带收起菜单"
    );

    // 确认路径:重开菜单 → 完全权限 → 弹窗确认 → 宿主落档 + 缓存回写
    click_sel(&mut wcx, "chip-perm");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("完全权限").is_some(),
        "二次开权限菜单未弹出"
    );
    click_sel(&mut wcx, "完全权限");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("full-access-confirm").is_some(),
        "确认按钮未渲染"
    );
    click_sel(&mut wcx, "full-access-confirm");
    cx.run_until_parked();
    // 回归锁(真机取证):确认单击即生效——乐观更新就地写
    // 缓存。旧实现成功回调 refresh 折叠磁盘日志,driver 落档前读到旧值
    // 把标签刷回去(真机 6 击成对同值=首击已切但界面不动,被迫补点)。
    // 满载下点击事件排空可能慢一拍,轮询等值(点击没命中则照旧红)
    let mut cached: Option<String> = None;
    for _ in 0..100 {
        cached = cx.update(|app| {
            store
                .read(app)
                .session_cfg_by_id
                .get(&id)
                .map(|c| c.permission.clone())
        });
        if cached.as_deref() == Some("full-access") {
            break;
        }
        cx.run_until_parked();
    }
    assert_eq!(
        cached.as_deref(),
        Some("full-access"),
        "确认后缓存应立即为目标值(乐观更新)"
    );
    // 异步 set_permission → worker 落盘 → 轮询磁盘 fold
    wait_permission(&host, &id, "full-access");

    assert_eq!(
        host.session_permission(&id),
        "full-access",
        "宿主权限未落日志事件"
    );
    // 让 bridge.call 完成后的缓存回写回调跑完:跨执行器唤醒时序不稳
    // (重编译后首跑系统性偏慢,单次断言边缘翻挂),轮询清空勿单次
    // (同 search_locate/延迟定位模式);并行套件负载下回调可能饿到
    // 数秒,预算放宽到 10s
    let cached = {
        let mut cached;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            cached = cx.update(|app| {
                store
                    .read(app)
                    .session_cfg_by_id
                    .get(&id)
                    .map(|c| c.permission.clone())
            });
            if cached.as_deref() == Some("full-access") || std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        cached
    };
    assert_eq!(cached.as_deref(), Some("full-access"), "配置缓存未回写");
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-perm-menu").is_none(),
        "菜单应关闭"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 菜单外点关闭:开权限菜单 → 点输入区(冒泡到根级关闭);根级渲染
/// 的模型卡同路径复验
#[gpui_kit::test]
fn menu_closes_on_outside_click(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "outside");
    click_sel(&mut wcx, "chip-perm");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-perm-menu").is_some(),
        "菜单应已打开"
    );

    click_sel(&mut wcx, "composer-hit");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-perm-menu").is_none(),
        "外点应关闭菜单"
    );

    // 模型卡(Popover 迁移后仍走 overlay 外点关闭)
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-model-menu").is_some(),
        "模型菜单应已打开"
    );
    click_sel(&mut wcx, "composer-hit");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-model-menu").is_none(),
        "外点应关闭模型菜单"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 会话路由:选型经 set_route 成对落档
/// (cfg.provider/model 跟随 + 默认跟随工作区默认);目录漂移后入口行
/// 标「路由不可用」(准入不偷换,routable: false 语义)
#[gpui_kit::test]
fn route_selection_sets_route_and_marks_unavailable(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "route");
    let redraw = |cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext| {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
    };
    let sid = cx.update(|app| {
        store.update(app, |st, cx| {
            let mut glm = liuma_core::settings::builtin_provider();
            glm.id = "glm".into();
            glm.models = vec!["glm-5.3-flashx".into()];
            st.bridge.host().upsert_provider(glm).unwrap();
            let sid = st.bridge.host().create_session(None, None, None);
            st.refresh_list(cx);
            st.open_session(&sid, cx);
            sid
        })
    });
    redraw(cx, &mut wcx);
    // 基线:开模型菜单,默认路由不标不可用;看完收起
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("route-unavailable").is_none(),
        "初始默认路由不应标不可用"
    );
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();

    // 选型:set_route 成对落档(异步桥)→ cfg 跟随 + 默认跟随;
    // 桥 runtime 真时序,轮询到态
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_session_provider_model("glm", "glm-5.3-flashx", cx)
        })
    });
    let (pid, model) = {
        let mut got = (String::new(), String::new());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while got.0 != "glm" && std::time::Instant::now() < deadline {
            cx.run_until_parked();
            got = cx.update(|app| {
                let cfg = store.read(app).current_cfg_or_default();
                (cfg.provider, cfg.model)
            });
            if got.0 == "glm" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        got
    };
    let ws = cx.update(|app| store.read(app).effective_workspace());
    let ws_provider = cx.update(|app| {
        store.read(app).settings.settings_snapshot["workspaceProviders"][ws.as_str()]
            .as_str()
            .map(str::to_string)
    });
    assert_eq!(pid, "glm", "选型后 cfg.provider 应为会话路由");
    assert_eq!(model, "glm-5.3-flashx");
    assert_eq!(
        ws_provider.as_deref(),
        Some("glm"),
        "默认跟随:工作区默认随选择移动"
    );

    // 目录漂移:glm 清单清空 → 入口行标不可用(选择保留不偷换)
    cx.update(|app| {
        store.update(app, |st, _cx| {
            let mut glm = liuma_core::settings::builtin_provider();
            glm.id = "glm".into();
            glm.models = Vec::new();
            st.bridge.host().upsert_provider(glm).unwrap();
        });
    });
    cx.update(|app| {
        store.update(app, |st, cx| st.refresh_session_cfg(&sid, cx));
    });
    redraw(cx, &mut wcx);
    let (pid2, model2) = cx.update(|app| {
        let st = store.read(app);
        let cfg = st.current_cfg_or_default();
        (cfg.provider, cfg.model)
    });
    assert_eq!(
        (pid2.as_str(), model2.as_str()),
        ("glm", "glm-5.3-flashx"),
        "漂移不改写选择(准入语义)"
    );
    // 开模型菜单验标记(标记在弹层入口行内)
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("route-unavailable").is_some(),
        "清单外选择应标路由不可用"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 路由成对解析的桌面回归锁(实测事故):默认工作区切到 GLM 后,在另一个
/// 从没写过自己默认的工作区新建会话——模型与 provider 必须同属一家。
/// 此前回落形态各拼各的:model 取宿主默认(默认工作区的模型),provider
/// 取本工作区绑定(内置 deepseek),入口行显示「glm 模型 · DeepSeek ·
/// 路由不可用」,发消息被 DeepSeek 以 400 拒绝
#[gpui_kit::test]
fn new_session_in_untouched_workspace_shows_a_paired_route(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "route-pair");
    let host = cx.update(|app| store.read(app).bridge.host().clone());
    // 第 1 步:默认工作区的会话里切到 GLM(默认跟随:默认工作区默认 = glm)
    let first = cx.update(|app| {
        store.update(app, |st, cx| {
            let mut glm = liuma_core::settings::builtin_provider();
            glm.id = "glm".into();
            glm.models = vec!["glm-5.3-flash".into()];
            st.bridge.host().upsert_provider(glm).unwrap();
            let sid = st.bridge.host().create_session(None, None, None);
            st.refresh_list(cx);
            st.open_session(&sid, cx);
            st.set_session_provider_model("glm", "glm-5.3-flash", cx);
            sid
        })
    });
    let switched = {
        let mut switched = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !(switched || std::time::Instant::now() >= deadline) {
            cx.run_until_parked();
            switched = host.resolve_route(&first).provider.id == "glm";
            if !switched {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        switched
    };
    assert!(switched, "前置:默认工作区的会话已切到 GLM");

    // 第 2 步:第二个工作区(从未在里面选过模型)→ hero 态
    let ws2_dir = root.join("project");
    std::fs::create_dir_all(&ws2_dir).expect("ws2 目录");
    let ws2 = cx.update(|_| {
        host.add_workspace(ws2_dir.to_str().expect("路径 utf-8"))
            .expect("添加工作区")
    });
    cx.run_until_parked();
    cx.update(|app| {
        store.update(app, |st, cx| st.select_workspace(&ws2, cx));
    });
    cx.run_until_parked();
    let hero = cx.update(|app| {
        let cfg = store.read(app).current_cfg_or_default();
        (cfg.provider, cfg.model)
    });
    assert_eq!(
        hero,
        ("glm".to_string(), "glm-5.3-flash".to_string()),
        "hero 态:模型与 provider 须是默认工作区那一对"
    );

    // 第 3 步:在该工作区新建会话(无路由事件、无自己的默认);cfg 回包
    // 经异步桥落地,轮询到态
    let fresh = cx
        .update(|app| {
            store.update(app, |st, cx| st.create_session(cx));
            store.read(app).state.current_id.clone()
        })
        .expect("新会话应已成为当前会话");
    let got = {
        let mut got = (String::new(), String::new());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while got.0.is_empty() && std::time::Instant::now() < deadline {
            cx.run_until_parked();
            got = cx.update(|app| {
                let st = store.read(app);
                match st.session_cfg_by_id.get(&fresh) {
                    Some(c) => (c.provider.clone(), c.model.clone()),
                    None => (String::new(), String::new()),
                }
            });
            if got.0.is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        got
    };
    assert_eq!(
        got,
        ("glm".to_string(), "glm-5.3-flash".to_string()),
        "新会话的路由须整对跟随默认工作区"
    );
    assert_eq!(
        host.resolve_route(&fresh).provider.id,
        "glm",
        "宿主装配用的 provider 与选择器一致"
    );

    // 入口行:模型旁的 provider 即其所属,不标「路由不可用」
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("model-entry").is_some(),
        "模型入口行未渲染"
    );
    assert!(
        wcx.debug_bounds("route-unavailable").is_none(),
        "路由成立,不得标不可用"
    );
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();

    // 第 4 步:这个工作区后来有了自己的默认(hero 态选型,落盘成对),
    // 与默认工作区不同——hero 显示取它自己那一对,不是默认工作区的模型
    // 配本工作区的 provider
    cx.update(|app| {
        host.set_workspace_route(&ws2, "deepseek", "deepseek-v4-pro")
            .expect("工作区默认成对落盘");
        store.update(app, |st, cx| {
            st.select_workspace(&ws2, cx);
            st.settings_refresh(cx);
        });
    });
    cx.run_until_parked();
    let own = cx.update(|app| {
        let cfg = store.read(app).current_cfg_or_default();
        (cfg.provider, cfg.model)
    });
    assert_eq!(
        own,
        ("deepseek".to_string(), "deepseek-v4-pro".to_string()),
        "hero 态:有自己默认的工作区显示它自己那一对"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// hero 模式(preset)选择:点 chip → 卡片 → 选「最小模式」→
/// 宿主 override + 缓存回写 + 菜单关
#[gpui_kit::test]
fn hero_preset_select(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "preset");
    let id = cx
        .update(|app| store.read(app).state.current_id.clone())
        .expect("当前会话");
    let host = cx.update(|app| store.read(app).bridge.host().clone());

    click_sel(&mut wcx, "hero-preset");
    // Popover 首帧只量锚点、内容下一帧才挂(库 Popup captured 门),
    // 满载下动画帧晚一拍——单帧断言会偶发抢跑,轮询等待
    wait_bounds(cx, &mut wcx, "preset-item-minimal");

    // 回归锁:菜单卡锚定偏移随品牌块高度联动(hero.rs 顶部注释的
    // 字面 top = logo+gap+标题+gap+chips+6)——改 logo 尺寸漏同步
    // 偏移时卡片上叠 chip 行,必须在此变红
    let chip = wcx.debug_bounds("hero-preset").expect("preset chip 缺失");
    let card = wcx.debug_bounds("hero-preset-card").expect("preset 卡缺失");
    assert!(
        card.top() >= chip.bottom() - px(0.5),
        "preset 卡叠上 chip 行:card top {:?} < chip bottom {:?}(logo 尺寸与菜单偏移未同步)",
        card.top(),
        chip.bottom()
    );

    click_sel(&mut wcx, "preset-item-minimal");
    // preset override 经 bridge.call 异步落宿主(满载下单次 park 与
    // tokio 回落竞速)——轮询到宿主态翻新再断言
    let preset_landed = eventually(cx, |cx| {
        let v = cx.update(|_| host.session_preset(&id));
        (v == "minimal").then_some(v)
    })
    .expect("preset override 未生效(poll 10s)");
    assert_eq!(preset_landed, "minimal");
    // 缓存回写经 bridge.call 异步落地(refresh_session_cfg 的完成回调),
    // 满载下与 tokio 回落竞速——轮询必须带 park(裸 sleep 循环轮不到
    // 回调任务),统一走 eventually
    let cached = eventually(cx, |cx| {
        let v = cx.update(|app| {
            store
                .read(app)
                .session_cfg_by_id
                .get(&id)
                .map(|c| c.preset.clone())
        });
        (v.as_deref() == Some("minimal")).then_some(v)
    })
    .expect("preset 缓存未回写(poll 10s)");
    assert_eq!(cached.as_deref(), Some("minimal"));
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("hero-preset-card").is_none(),
        "hero 菜单应关闭"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 新会话空白态与注入行共存:attach 不再注入基线(差距1——基线改由
/// 首步 per-step 注入,时序在用户消息之后),空白会话语义 = 用户/模型
/// 还没说话,模式选择 chip 必须在;基线行(首步后才有)属注入行,
/// is_blank 忽略——hero 不得被顶掉
#[gpui_kit::test]
fn agents_baseline_keeps_hero_blank(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness_agents(cx, "agents-hero");
    cx.run_until_parked();
    let id = cx.update(|app| store.read(app).state.current_id.clone());
    let Some(id) = id else {
        panic!("当前会话未建立");
    };
    // attach 期:无注入行(基线延后到首步)、空白态、hero 保留
    let (ctx_node, blank, hero) = cx.update(|app| {
        let st = store.read(app);
        let ctx = st
            .state
            .chats
            .get(&id)
            .map(|c| {
                c.nodes
                    .iter()
                    .any(|n| matches!(n, ChatNode::Context { .. }))
            })
            .unwrap_or(false);
        (ctx, st.is_blank(&id), st.hero())
    });
    assert!(!ctx_node, "attach 不再注入基线(首步才注)");
    assert!(blank, "空白会话 is_blank 应为 true");
    assert!(hero, "hero 空态应保留");
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("hero-preset").is_some(),
        "模式选择 chip 应可见可点"
    );
    // 首步后的基线注入行(手工落一条模拟):注入行不算内容,hero 不顶掉
    cx.update(|app| {
        store.update(app, |st, _cx| {
            let chat = st.state.chats.entry(id.clone()).or_default();
            chat.push_node(ChatNode::Context {
                key: "ctx:baseline".into(),
                content: "AGENTS.md 全文".into(),
                source: serde_json::json!({ "kind": "agent-instructions" }),
            });
        });
    });
    cx.run_until_parked();
    let (blank, hero) = cx.update(|app| {
        let st = store.read(app);
        (st.is_blank(&id), st.hero())
    });
    assert!(blank, "注入行不算内容,is_blank 应保持 true");
    assert!(hero, "hero 空态应保留(注入行不得顶掉模式选择)");
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("hero-preset").is_some(),
        "模式选择 chip 应可见可点"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 上下文占用圆环:stats 带 contextUsed 后——composer 圆环 +
/// StatusBar 占用出现;点击圆环开详情卡
#[gpui_kit::test]
fn context_meter_renders_and_opens(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ctx");
    // 注入占用(正常路径 = 首个 LLM 请求后 session_stats 产出;
    // 不触发真实 refresh_stats 以免后台回读覆盖注入值;attach 期的
    // 在途回读仍可能晚到覆写——轮询内幂等重申注入(与静默写竞速)
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        cx.update(|app| {
            let id = store.read(app).state.current_id.clone().unwrap();
            store.update(app, |st, _| {
                st.stats_by_id.insert(
                    id.clone(),
                    serde_json::json!({
                        "turns": 2,
                        "contextUsed": 250_000,
                        "contextWindow": 1_000_000,
                        "contextBreakdown": {
                            "systemTokens": 50_000,
                            "toolsTokens": 30_000,
                            "messageTokens": 170_000,
                        }
                    }),
                );
            });
        });
        cx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        if wcx.debug_bounds("context-ring").is_some() || std::time::Instant::now() > deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        wcx.debug_bounds("context-ring").is_some(),
        "composer 圆环未出现"
    );

    click_sel(&mut wcx, "context-ring");
    // 详情卡同为单帧断言面:并发负载下偶发晚一拍,轮询兜底
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        wcx.refresh().expect("刷新失败");
        cx.update(|_: &mut App| {});
        cx.run_until_parked();
        if wcx.debug_bounds("context-ring-open").is_some() || std::time::Instant::now() > deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        wcx.debug_bounds("context-ring-open").is_some(),
        "详情卡未打开"
    );
    // 根级对齐(权限卡同模式):卡右缘贴齐锚(圆环)右缘向左展开
    // (left_0 旧形态向右展开,真机反馈卡体右缘被视口切掉)
    let card = wcx
        .debug_bounds("composer-context-menu")
        .expect("锚卡 bounds");
    let ring = wcx.debug_bounds("context-ring").expect("圆环 bounds");
    assert!(
        card.origin.x + card.size.width <= ring.origin.x + ring.size.width + px(1.),
        "卡右缘应贴齐锚(圆环)右缘:卡右 {:.1} vs 锚右 {:.1}",
        card.origin.x + card.size.width,
        ring.origin.x + ring.size.width
    );
    // 垂直锚:卡底缘贴圆环顶上方(缝隙 12px 设计 = TRIGGER_GAP,根级
    // 渲染与原内联锚同位)。双向断言防「飘高」:卡底与圆环顶的缝隙应
    // 在容差带内(带宽 ±2,避 12 整数浮点边界)
    let gap = ring.origin.y - (card.origin.y + card.size.height);
    assert!(
        gap >= px(0.) && gap <= px(14.),
        "卡底应贴圆环顶上方(库定位器接管缝隙,须在行上不遮行):实际缝隙 {:.1}px",
        f32::from(gap)
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 权限下拉锚在触发行上方、盖过输入卡体(模型/上下文已同迁根级,
/// 分别见 model_menu_root_card_anchors_above_trigger /
/// context_meter_renders_and_opens)。
/// 锁:卡底缘贴触发 chip 顶上方 ≤12px、左缘对齐触发 chip、卡体越过
/// 输入卡顶缘
#[gpui_kit::test]
fn composer_menu_floats_above_trigger(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "perm-float");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    click_sel(&mut wcx, "chip-perm");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let card = wcx
        .debug_bounds("composer-menu-card")
        .expect("权限菜单应渲染");
    let trigger = wcx.debug_bounds("chip-perm").expect("权限 chip 应渲染");
    assert!(
        card.bottom() <= trigger.origin.y + px(2.) && card.bottom() >= trigger.origin.y - px(12.),
        "菜单底缘应贴触发行上方(间隙 ≤12px),menu.bottom={:?} trigger.top={:?}",
        card.bottom(),
        trigger.origin.y
    );
    assert!(
        (f32::from(card.left()) - f32::from(trigger.origin.x)).abs() < 2.,
        "菜单左缘应对齐触发钮,menu.left={:?} trigger.left={:?}",
        card.left(),
        trigger.origin.x
    );
    let input = wcx.debug_bounds("composer-card").expect("输入卡应渲染");
    assert!(
        card.bottom() > input.origin.y,
        "菜单体应盖过输入卡顶缘,menu.bottom={:?} input.top={:?}",
        card.bottom(),
        input.origin.y
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 模型下拉根级渲染(权限卡同模式):卡底贴 chip 顶上方(缝隙 12px
/// 设计 = TRIGGER_GAP)、右缘对齐 chip、卡体越过输入卡顶缘。回归锚:
/// 内联挂输入卡子树时,卡体描边后绘会盖住越卡顶的浮层(Style::paint
/// 先子后边);级联子卡随主卡同迁,子卡展开后外点仍可关闭
#[gpui_kit::test]
fn model_menu_root_card_anchors_above_trigger(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "model-float");
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.update(|_: &mut App| {});
    cx.run_until_parked();
    let card = wcx
        .debug_bounds("composer-model-menu")
        .expect("模型菜单应渲染");
    let trigger = wcx.debug_bounds("chip-model").expect("模型 chip 应渲染");
    // 右缘对齐(右段向左展开,防视口裁切)
    assert!(
        card.origin.x + card.size.width <= trigger.origin.x + trigger.size.width + px(1.),
        "卡右缘应贴齐 chip 右缘:卡右 {:.1} vs chip 右 {:.1}",
        card.origin.x + card.size.width,
        trigger.origin.x + trigger.size.width
    );
    // 垂直锚:卡底贴 chip 顶上方(缝隙 12px 设计,带宽 ±2 避浮点边界)
    let gap = trigger.origin.y - (card.origin.y + card.size.height);
    assert!(
        gap >= px(0.) && gap <= px(14.),
        "卡底应贴 chip 顶上方(库定位器接管缝隙,须在行上不遮行):实际缝隙 {:.1}px",
        f32::from(gap)
    );
    // 修复点:卡体越过输入卡顶缘(内联形态下该区域会被卡体描边盖住)
    let input = wcx.debug_bounds("composer-card").expect("输入卡应渲染");
    assert!(
        card.bottom() > input.origin.y,
        "菜单体应盖过输入卡顶缘,menu.bottom={:?} input.top={:?}",
        card.bottom(),
        input.origin.y
    );
    // 级联子卡:一级「模型」行点开右侧子卡
    click_sel(&mut wcx, "model-entry");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("model-submenu").is_some(),
        "级联子卡应展开"
    );
    // 子卡展开态下外点仍可关闭
    click_sel(&mut wcx, "composer-hit");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    assert!(
        wcx.debug_bounds("composer-model-menu").is_none(),
        "外点应关闭模型菜单"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 回归锁:模型下拉的级联子卡行可点选——点一行必须真的换掉会话模型
/// 并收起弹层(用户报告「对话框中的模型选择无法切换」)。
///
/// 既有 `model_menu_root_card_anchors_above_trigger` 只断言子卡**渲染**
/// 出来,点选路径全程无覆盖,故该缺陷此前可以静默存在。
#[gpui_kit::test]
fn model_submenu_row_click_switches_model(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "model-pick");
    // 模型切换作用在会话上(current_cfg 读会话态):先建一个会话,
    // hero 态(无 current_id)不是本用例要覆盖的路径
    cx.update(|app| store.update(app, |s, cx| s.create_session(cx)));
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();

    let (before, models) = cx.update(|app| {
        let st = store.read(app);
        (
            st.current_cfg_or_default().model.clone(),
            st.bridge.host().models_for("deepseek"),
        )
    });
    let target = models
        .iter()
        .find(|m| **m != before)
        .cloned()
        .unwrap_or_else(|| panic!("需要第二个模型才能验切换;当前清单 {models:?}"));
    // 行 selector = 行文案(menu_row 按 label 注册 debug selector)
    let sel: &'static str = Box::leak(target.clone().into_boxed_str());

    // 真实用户路径:开模型弹层 → 展开「模型」级联子卡 → 点子卡某行
    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    click_sel(&mut wcx, "model-entry");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    assert!(
        wcx.debug_bounds("model-submenu").is_some(),
        "级联子卡应展开"
    );
    assert!(wcx.debug_bounds(sel).is_some(), "级联子卡行应渲染:{sel}");
    click_sel(&mut wcx, sel);
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();

    // 缺陷形态:按下先被库 popover 判成外点 → 弹层当场收起,而行的
    // on_click(上抬才触发)永不响 = 模型纹丝不动。故这里同时钉住
    // 「换掉了」与「正常收起」两条,先收起后换的旧序会两断言皆挂。
    // 选型经 set_route 异步桥落档,轮询到态(桥 runtime 真时序)
    let after = {
        let mut got = String::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while got != target && std::time::Instant::now() < deadline {
            cx.run_until_parked();
            got = cx.update(|app| store.read(app).current_cfg_or_default().model.clone());
            if got == target {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        got
    };
    assert_eq!(after, target, "点子卡行应换掉会话模型(原 {before})");
    assert!(
        wcx.debug_bounds("composer-model-menu").is_none(),
        "选完应收起弹层"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 回归锁:hero 态(选中工作区、未开会话)的模型选择必须落工作区默认,
/// 不得静默吞掉。
///
/// hero 态渲染的是同一个 composer,模型下拉照样能点;旧实现经
/// `mutate_session_cfg` 在 `current_id` 缺席时直接 return,且连失败通告
/// (`push_local_notice`)也因同一前提缺席——点了毫无反应也毫无提示。
#[gpui_kit::test]
fn hero_mode_model_pick_persists_workspace_default(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "model-hero");
    // 进 hero 态:选中工作区即清会话选中
    let ws = cx.update(|app| store.read(app).effective_workspace());
    cx.update(|app| store.update(app, |s, cx| s.select_workspace(&ws, cx)));
    wcx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).state.current_id.is_none()),
        "选中工作区后应无当前会话(hero 态)"
    );

    let (before, models) = cx.update(|app| {
        let st = store.read(app);
        (
            st.current_cfg_or_default().model.clone(),
            st.bridge.host().models_for("deepseek"),
        )
    });
    let target = models
        .iter()
        .find(|m| **m != before)
        .cloned()
        .unwrap_or_else(|| panic!("需要第二个模型才能验切换;当前清单 {models:?}"));
    let sel: &'static str = Box::leak(target.clone().into_boxed_str());

    click_sel(&mut wcx, "chip-model");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    click_sel(&mut wcx, "model-entry");
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();
    click_sel(&mut wcx, sel);
    cx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    cx.run_until_parked();

    // 选型落盘 → settings 快照回读是宿主真实线程上的往返:轮询到
    // 快照翻新再断言(固定次数 park 后立即读 = 偶发读旧值)
    let stored = eventually(cx, |cx| {
        let v = cx.update(|app| {
            store.read(app).settings.settings_snapshot["workspaces"]
                .as_object()
                .and_then(|m| m.values().next())
                .and_then(|w| w["model"].as_str().map(str::to_string))
        });
        (v.as_deref() == Some(target.as_str())).then_some(v)
    })
    .expect("hero 态选型应落工作区默认模型(poll 10s)");
    assert_eq!(stored.as_deref(), Some(target.as_str()));
    let _ = std::fs::remove_dir_all(root);
}
