//! 设置页:路由、provider 编辑卡、决策表单、MCP 编辑器、通用区、归档区

use super::support::*;
use super::*;

/// 设置页路由:侧栏设置行 → 独立设置页接管右列(provider 卡
/// 在场 = 页面实际绘制);「完成」关闭复原。注:debug_bounds 只增
/// 不清,「内容卡让位」无法用缺席断言,以 store 路由态为准
#[gpui_kit::test]
fn settings_page_route_end_to_end(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "setpage");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).settings.settings_open),
        "设置模式开"
    );
    assert!(
        wcx.debug_bounds("settings-page").is_some(),
        "内容区设置页在场"
    );
    // 侧栏已切换为设置菜单;内容区首运行 setup 姿态(fake 桥无凭据:
    // 默认 provider 直接渲染为打开的设置卡)
    assert!(
        wcx.debug_bounds("settings-menu").is_some(),
        "侧栏设置菜单在场"
    );
    assert!(wcx.debug_bounds("provider-setup-deepseek").is_some());
    click_sel(&mut wcx, "settings-back");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        !cx.update(|app| store.read(app).settings.settings_open),
        "设置模式关"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 决策表单七输入的当前文本
#[derive(Debug, Default)]
struct DecisionFormValues {
    url: String,
    model: String,
    key: String,
    timeout: String,
    guard_high: String,
    context_high: String,
    fold_high: String,
}

/// 写入决策表单的载荷(None = 该字段不动)
#[derive(Default)]
struct DecisionFormText<'a> {
    url: Option<&'a str>,
    model: Option<&'a str>,
    key: Option<&'a str>,
    timeout: Option<&'a str>,
    guard_high: Option<&'a str>,
    context_high: Option<&'a str>,
    fold_high: Option<&'a str>,
}

fn read_decision_inputs(store: &Entity<AppStore>, cx: &mut TestAppContext) -> DecisionFormValues {
    cx.update(|app| {
        let st = store.read(app);
        let val = |e: &Option<Entity<gpui_kit::component::input::InputState>>| {
            e.as_ref()
                .map(|e| e.read(app).value().to_string())
                .unwrap_or_default()
        };
        DecisionFormValues {
            url: val(&st.settings.decision_form_url),
            model: val(&st.settings.decision_form_model),
            key: val(&st.settings.decision_form_key),
            timeout: val(&st.settings.decision_form_timeout),
            guard_high: val(&st.settings.decision_form_guard_high),
            context_high: val(&st.settings.decision_form_context_high),
            fold_high: val(&st.settings.decision_form_fold_high),
        }
    })
}

fn set_decision_inputs(
    store: &Entity<AppStore>,
    wcx: &mut gpui_kit::VisualTestContext,
    text: DecisionFormText<'_>,
) {
    wcx.update(|window, cx| {
        store.update(cx, |st, cx| {
            let fields = [
                (&st.settings.decision_form_url, text.url),
                (&st.settings.decision_form_model, text.model),
                (&st.settings.decision_form_key, text.key),
                (&st.settings.decision_form_timeout, text.timeout),
                (&st.settings.decision_form_guard_high, text.guard_high),
                (&st.settings.decision_form_context_high, text.context_high),
                (&st.settings.decision_form_fold_high, text.fold_high),
            ];
            for (input, value) in fields {
                if let (Some(i), Some(v)) = (input, value) {
                    i.update(cx, |s, cx| s.set_value(v, window, cx));
                }
            }
        });
    });
}

/// 决策区配置块:端点/模型/密钥可编辑 → 保存落盘;key write-only
/// (明文不回填、保存即清空、留空不改已存);空端点拒绝保存且不落盘。
#[gpui_kit::test]
fn decision_config_form_round_trip(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "decform");
    click_sel(&mut wcx, "settings-row");
    settle(&mut wcx);
    click_sel(&mut wcx, "settings-nav-Decision");
    settle(&mut wcx);

    for sel in [
        "decision-endpoint-block",
        "decision-url-input",
        "decision-model-input",
        "decision-key-input",
        "decision-key-state",
        "decision-attach-hint",
        "decision-timeout-input",
        "decision-threshold-intro",
        "decision-guard-high-input",
        "decision-context-high-input",
        "decision-fold-high-input",
        "decision-save",
    ] {
        assert!(wcx.debug_bounds(sel).is_some(), "{sel} 未渲染");
    }
    // 弹性并排层漏 flex_1 时输入框会塌成小方块(同 mcp_detail_inputs_have_width)
    let url_w = wcx
        .debug_bounds("decision-url-input")
        .expect("端点输入")
        .size
        .width;
    assert!(url_w >= px(120.), "端点输入宽度不足:{url_w:?}");

    // 进入该区即回填快照值
    let (want_url, want_model, want_timeout) = cx.update(|app| {
        let snap = store.read(app).settings.settings_snapshot["decision"].clone();
        (
            snap["baseUrl"].as_str().unwrap_or_default().to_string(),
            snap["model"].as_str().unwrap_or_default().to_string(),
            snap["timeoutMs"].as_u64().unwrap_or_default().to_string(),
        )
    });
    let got = read_decision_inputs(&store, cx);
    assert_eq!(got.url, want_url, "端点未回填");
    assert_eq!(got.model, want_model, "模型未回填");
    assert_eq!(got.timeout, want_timeout, "超时未回填快照值");
    // 未配置的阈值回填内置默认字面量(NumberInput 步进从当前文本起算,
    // 空框按 + 只会从区间下限起步);「空 = 默认」由手动清空承担
    assert_eq!(got.guard_high, "0.9", "未配置阈值应回填默认值");
    assert_eq!(got.context_high, "0.85");
    assert_eq!(got.fold_high, "0.15");
    assert!(got.key.is_empty(), "key 输入不得回填明文");

    // 三项一起改并保存
    set_decision_inputs(
        &store,
        &mut wcx,
        DecisionFormText {
            url: Some("https://endpoint.test/v1"),
            model: Some("jev-test"),
            key: Some("sk-decision-test"),
            ..Default::default()
        },
    );
    click_sel(&mut wcx, "decision-save");
    settle(&mut wcx);
    cx.update(|app| {
        let snap = store.read(app).settings.settings_snapshot["decision"].clone();
        assert_eq!(snap["baseUrl"], "https://endpoint.test/v1");
        assert_eq!(snap["model"], "jev-test");
        assert_eq!(snap["apiKeySet"], true, "key 未落盘");
        assert!(snap.get("apiKey").is_none(), "明文 key 不得进快照");
    });
    let got = read_decision_inputs(&store, cx);
    assert!(
        got.key.is_empty(),
        "保存后 key 输入应清空,实为 {:?}",
        got.key
    );

    // key 留空再保存 = 不改已存(host 侧 api_key == None 保留原值)
    set_decision_inputs(
        &store,
        &mut wcx,
        DecisionFormText {
            url: Some("https://endpoint.test/v2"),
            model: Some("jev-test2"),
            ..Default::default()
        },
    );
    click_sel(&mut wcx, "decision-save");
    settle(&mut wcx);
    cx.update(|app| {
        let snap = store.read(app).settings.settings_snapshot["decision"].clone();
        assert_eq!(snap["baseUrl"], "https://endpoint.test/v2");
        assert_eq!(snap["apiKeySet"], true, "留空不得抹掉已存 key");
    });

    // 空端点与非法端点各自拒绝并给出对应通告;落盘值都不得变
    for (bad, want_notice) in [
        ("", crate::kits::i18n::t!("settings.decision_url_empty")),
        (
            "endpoint.test/v1",
            crate::kits::i18n::t!("settings.decision_url_invalid"),
        ),
    ] {
        set_decision_inputs(
            &store,
            &mut wcx,
            DecisionFormText {
                url: Some(bad),
                ..Default::default()
            },
        );
        click_sel(&mut wcx, "decision-save");
        settle(&mut wcx);
        cx.update(|app| {
            let snap = store.read(app).settings.settings_snapshot["decision"].clone();
            assert_eq!(
                snap["baseUrl"], "https://endpoint.test/v2",
                "端点 {bad:?} 不得落盘"
            );
            let notice = store.read(app).settings.settings_notice.clone();
            assert_eq!(
                notice.map(|(_, msg)| msg),
                Some(want_notice.to_string()),
                "端点 {bad:?} 的通告不对"
            );
        });
    }
    // 模型为空同样拒绝
    set_decision_inputs(
        &store,
        &mut wcx,
        DecisionFormText {
            url: Some("https://endpoint.test/v3"),
            model: Some(""),
            ..Default::default()
        },
    );
    click_sel(&mut wcx, "decision-save");
    settle(&mut wcx);
    cx.update(|app| {
        let snap = store.read(app).settings.settings_snapshot["decision"].clone();
        assert_eq!(
            snap["baseUrl"], "https://endpoint.test/v2",
            "模型为空不得落盘"
        );
        let notice = store.read(app).settings.settings_notice.clone();
        assert_eq!(
            notice.map(|(_, msg)| msg),
            Some(crate::kits::i18n::t!("settings.decision_model_empty").to_string()),
            "模型为空的通告不对"
        );
    });

    // 超时 + 三条阈值一起改并保存:毫秒直落盘;小数与 % 两种写法都收,
    // 快照 camelCase(数值以 f64 差值比较)
    set_decision_inputs(
        &store,
        &mut wcx,
        DecisionFormText {
            url: Some("https://endpoint.test/v2"),
            model: Some("jev-test2"),
            timeout: Some("1500"),
            guard_high: Some("0.95"),
            context_high: Some("0.88"),
            fold_high: Some("0.2"),
            ..Default::default()
        },
    );
    click_sel(&mut wcx, "decision-save");
    settle(&mut wcx);
    cx.update(|app| {
        let snap = store.read(app).settings.settings_snapshot["decision"].clone();
        assert_eq!(snap["timeoutMs"], 1500, "超时(毫秒)未落盘");
        assert_eq!(snap["guardHigh"], 0.95);
        let ctx_high = snap["contextHigh"].as_f64().expect("contextHigh 数值");
        assert!(
            (ctx_high - 0.88).abs() < 1e-9,
            "contextHigh 应为 0.88:{ctx_high}"
        );
        let fold_high = snap["foldHigh"].as_f64().expect("foldHigh 数值");
        assert!(
            (fold_high - 0.2).abs() < 1e-9,
            "foldHigh 应为 0.2:{fold_high}"
        );
    });

    // 四项全清 = 内置默认:timeoutMs 回 2000;阈值键从快照缺席
    // (skip_serializing_if,未配置不落键,文件形状不漂移)
    set_decision_inputs(
        &store,
        &mut wcx,
        DecisionFormText {
            timeout: Some(""),
            guard_high: Some(""),
            context_high: Some(""),
            fold_high: Some(""),
            ..Default::default()
        },
    );
    click_sel(&mut wcx, "decision-save");
    settle(&mut wcx);
    cx.update(|app| {
        let snap = store.read(app).settings.settings_snapshot["decision"].clone();
        assert_eq!(snap["timeoutMs"], 2000, "清空超时应回内置默认");
        assert!(
            snap.get("guardHigh").is_none() && snap.get("contextHigh").is_none(),
            "清空阈值不得落键:{snap}"
        );
    });

    // 非法超时矩阵:各自拒绝 + 对应通告,落盘值不变
    for bad in ["0", "abc", "90000"] {
        set_decision_inputs(
            &store,
            &mut wcx,
            DecisionFormText {
                timeout: Some(bad),
                ..Default::default()
            },
        );
        click_sel(&mut wcx, "decision-save");
        settle(&mut wcx);
        cx.update(|app| {
            let snap = store.read(app).settings.settings_snapshot["decision"].clone();
            assert_eq!(snap["timeoutMs"], 2000, "非法超时 {bad:?} 不得落盘");
            let notice = store.read(app).settings.settings_notice.clone();
            assert_eq!(
                notice.map(|(_, msg)| msg),
                Some(crate::kits::i18n::t!("settings.decision_timeout_invalid").to_string()),
                "非法超时 {bad:?} 的通告不对"
            );
        });
    }
    // 非法阈值矩阵:小数越界 / 负数 / 裸百分数歧义串,各自拒绝。
    // 超时一并重置为合法默认:上轮矩阵留在输入里的非法值会先于阈值
    // 校验触发超时通告,淹没本矩阵要钉的通告
    for bad in ["1.5", "-0.1", "90"] {
        set_decision_inputs(
            &store,
            &mut wcx,
            DecisionFormText {
                timeout: Some(""),
                guard_high: Some(bad),
                ..Default::default()
            },
        );
        click_sel(&mut wcx, "decision-save");
        settle(&mut wcx);
        cx.update(|app| {
            let snap = store.read(app).settings.settings_snapshot["decision"].clone();
            assert!(
                snap.get("guardHigh").is_none(),
                "非法阈值 {bad:?} 不得落盘:{snap}"
            );
            let notice = store.read(app).settings.settings_notice.clone();
            assert_eq!(
                notice.map(|(_, msg)| msg),
                Some(crate::kits::i18n::t!("settings.decision_high_invalid").to_string()),
                "非法阈值 {bad:?} 的通告不对"
            );
        });
    }
    let _ = std::fs::remove_dir_all(root);
}

/// 场景选择控件(库 `RadioGroup` 受控单选):三态一一对应底层两位
/// (关闭 / 仅记录 = 启用但 shadow / 拦截 = enforce);approvals / stop
/// 无 enforce 位,只有两态。关闭不清 enforce 位——重新开启应回到用户
/// 上次选的模式。
#[gpui_kit::test]
fn decision_scenario_mode_selection(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "decseg");
    click_sel(&mut wcx, "settings-row");
    settle(&mut wcx);
    click_sel(&mut wcx, "settings-nav-Decision");
    settle(&mut wcx);

    for sel in ["decision-mode-guard", "decision-mode-approvals"] {
        assert!(wcx.debug_bounds(sel).is_some(), "{sel} 未渲染");
    }
    assert!(
        wcx.debug_bounds("decision-mode-approvals-block").is_none(),
        "两态行不该有「拦截」项"
    );
    // 布局不得塌:每项都要有可点面积(库的 horizontal 组内用 w_full,
    // 外层若不给宽度会塌成零宽)。Small 档下最短的「关闭」项约 39px,
    // 下界从 Medium 时代的 40px 放宽到 32px——仍足以逮住塌成零宽
    for sel in [
        "decision-mode-guard-off",
        "decision-mode-guard-shadow",
        "decision-mode-guard-block",
    ] {
        let w = wcx
            .debug_bounds(sel)
            .unwrap_or_else(|| panic!("{sel} 缺失"))
            .size
            .width;
        assert!(w >= px(32.), "{sel} 宽度不足:{w:?}");
    }
    // 主开关用 Small 档(轨道 28×16;Medium 是 36×20)——行主文 13px,
    // 开关与单选圆点一起缩才与字号纪律协调。库的 Switch 内部 track 不
    // 注册 debug bounds,故 views 侧包了一层持 selector 的 div,层高即
    // 开关高;上界按「不得回到 Medium」的意图取 18。单选圆点无独立
    // bounds 通路,Small 档靠项宽 ≥32px 下限兜住「不塌」
    let switch_h = wcx
        .debug_bounds("decision-master-switch")
        .expect("主开关包装层 bounds")
        .size
        .height;
    assert!(switch_h <= px(18.), "主开关应保持 Small 档:{switch_h:?}");

    // 读底层两位(快照 camelCase)
    let bits = |cx: &mut TestAppContext, store: &Entity<AppStore>| -> (bool, bool) {
        cx.update(|app| {
            let snap = store.read(app).settings.settings_snapshot["decision"].clone();
            (
                snap["guard"].as_bool().unwrap_or(false),
                snap["guardEnforce"].as_bool().unwrap_or(false),
            )
        })
    };

    click_sel(&mut wcx, "decision-mode-guard-block");
    settle(&mut wcx);
    assert_eq!(
        bits(cx, &store),
        (true, true),
        "「拦截」应落 enabled + enforce"
    );

    click_sel(&mut wcx, "decision-mode-guard-shadow");
    settle(&mut wcx);
    assert_eq!(
        bits(cx, &store),
        (true, false),
        "「仅记录」应落 enabled 且清 enforce"
    );

    click_sel(&mut wcx, "decision-mode-guard-block");
    settle(&mut wcx);
    assert_eq!(bits(cx, &store), (true, true), "再选「拦截」应回 enforce");

    click_sel(&mut wcx, "decision-mode-guard-off");
    settle(&mut wcx);
    assert_eq!(
        bits(cx, &store),
        (false, true),
        "「关闭」只清 enabled,不得抹掉 enforce 位"
    );

    click_sel(&mut wcx, "decision-mode-guard-block");
    settle(&mut wcx);
    assert_eq!(bits(cx, &store), (true, true), "关闭后重开应回到上次的模式");

    // 两态行:开启 / 关闭
    click_sel(&mut wcx, "decision-mode-approvals-on");
    settle(&mut wcx);
    let approvals_on = cx.update(|app| {
        store.read(app).settings.settings_snapshot["decision"]["approvals"]
            .as_bool()
            .unwrap_or(false)
    });
    assert!(approvals_on, "「开启」应落 enabled");
    click_sel(&mut wcx, "decision-mode-approvals-off");
    settle(&mut wcx);
    let approvals_on = cx.update(|app| {
        store.read(app).settings.settings_snapshot["decision"]["approvals"]
            .as_bool()
            .unwrap_or(false)
    });
    assert!(!approvals_on, "「关闭」应清 enabled");

    // 折叠价值裁定行:三态,「拦截」落 enabled + enforce
    assert!(
        wcx.debug_bounds("decision-mode-fold").is_some(),
        "fold 行未渲染"
    );
    let fold_bits = |cx: &mut TestAppContext, store: &Entity<AppStore>| -> (bool, bool) {
        cx.update(|app| {
            let snap = store.read(app).settings.settings_snapshot["decision"].clone();
            (
                snap["fold"].as_bool().unwrap_or(false),
                snap["foldEnforce"].as_bool().unwrap_or(false),
            )
        })
    };
    click_sel(&mut wcx, "decision-mode-fold-block");
    settle(&mut wcx);
    assert_eq!(fold_bits(cx, &store), (true, true), "「拦截」应落 enforce");
    click_sel(&mut wcx, "decision-mode-fold-shadow");
    settle(&mut wcx);
    assert_eq!(
        fold_bits(cx, &store),
        (true, false),
        "「仅记录」应清 enforce"
    );
    click_sel(&mut wcx, "decision-mode-fold-off");
    settle(&mut wcx);
    assert_eq!(
        fold_bits(cx, &store),
        (false, false),
        "「关闭」应清 enabled"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 决策表单回填只由「进入该区」驱动:刷快照(`settings_refresh` 正是
/// settings/changed 帧的入口)与重复点当前导航项都不得覆盖用户输入。
/// 回归锚:渲染期/刷新期按值比对回写会把光标拍回句首——同类事故的既有
/// 锁见 ask_custom_input_not_rewritten_each_frame。
#[gpui_kit::test]
fn decision_form_sync_never_clobbers_typing(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "decsync");
    click_sel(&mut wcx, "settings-row");
    settle(&mut wcx);
    click_sel(&mut wcx, "settings-nav-Decision");
    settle(&mut wcx);

    set_decision_inputs(
        &store,
        &mut wcx,
        DecisionFormText {
            url: Some("draft-typing"),
            ..Default::default()
        },
    );
    // 刷快照(settings/changed 帧走同一个函数)不得回填覆盖
    cx.update(|app| store.update(app, |st, cx| st.settings_refresh(cx)));
    settle(&mut wcx);
    let url = read_decision_inputs(&store, cx).url;
    assert_eq!(url, "draft-typing", "刷快照覆盖了用户输入");

    // 重复点当前导航项 = 无变化,不得重填
    click_sel(&mut wcx, "settings-nav-Decision");
    settle(&mut wcx);
    let url = read_decision_inputs(&store, cx).url;
    assert_eq!(url, "draft-typing", "重复点当前项覆盖了用户输入");

    // 切走再切回 = 显式重入,重新预填快照值
    click_sel(&mut wcx, "settings-nav-General");
    settle(&mut wcx);
    click_sel(&mut wcx, "settings-nav-Decision");
    settle(&mut wcx);
    let want = cx.update(|app| {
        store.read(app).settings.settings_snapshot["decision"]["baseUrl"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    });
    let url = read_decision_inputs(&store, cx).url;
    assert_eq!(url, want, "重入该区应重新预填");
    let _ = std::fs::remove_dir_all(root);
}

/// MCP 添加详情页:表单输入框必须有宽度(弹性行内 wrap 层须持 flex_1;
/// 输入框塌成小方块的回归锁)+ JSON 粘贴区高度足额
#[gpui_kit::test]
fn mcp_detail_inputs_have_width(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "mcpdet");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-Mcp");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    for sel in ["mcp-id-input", "mcp-command-input", "mcp-cwd-input"] {
        let b = wcx
            .debug_bounds(sel)
            .unwrap_or_else(|| panic!("{sel} 不在场"));
        assert!(
            b.size.width >= px(200.),
            "{sel} 输入框塌陷:宽 {:?}",
            b.size.width
        );
    }
    // JSON 页签:粘贴区高度足额(内容不被截断)
    click_sel(&mut wcx, "mcp-tab-json");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let jb = wcx
        .debug_bounds("mcp-json-input")
        .expect("JSON 粘贴区不在场");
    assert!(
        jb.size.height >= px(240.),
        "JSON 粘贴区过矮:{:?}",
        jb.size.height
    );
    let _ = std::fs::remove_dir_all(root);
}

/// JSON 编辑器可交互:点击聚焦 + 键入落值(编辑器输入失效回归锁)
#[gpui_kit::test]
fn mcp_json_editor_accepts_typing(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "mcptype");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-Mcp");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-tab-json");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    // 点击编辑器聚焦,键入,值必须变化
    let b = wcx
        .debug_bounds("mcp-json-input")
        .expect("JSON 粘贴区不在场");
    wcx.simulate_click(
        gpui_kit::Point {
            x: b.origin.x + b.size.width / 2.,
            y: b.origin.y + b.size.height / 2.,
        },
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    wcx.simulate_keystrokes("abc");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let typed = cx.update(|app| {
        _store
            .read(app)
            .settings
            .mcp_detail
            .as_ref()
            .and_then(|d| d.json_input.as_ref())
            .map(|input| input.read(app).value().to_string())
            .unwrap_or_default()
    });
    assert!(
        typed.contains('a'),
        "键入未落值:编辑器不可交互,value={typed:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 覆盖锁:MCP JSON 编辑器接受中文键入。
///
/// 既有 `mcp_json_editor_accepts_typing` 只喂 ASCII,而该编辑器装的正是
/// 用户粘贴的中文配置(`EditorState::new(window, cx).language("json")`
/// 走增量 `update_input` + 真 old_tree),中文路径/value 是它的常态输入。
/// 本用例逐段键入中文 JSON,补齐这条真实路径的覆盖。
///
/// 与库侧 #3238 的关系(实测记录,勿误读):tree-sitter 的读回调曾按
/// `&str` 切片,当 stale included range 让它从多字节字符中间请求 offset
/// 时 panic 落在 `extern "C"` 回调里 → abort 整个进程。0.7.0 修了它,
/// 但**本用例在 0.6.6 与 0.7.0 上均通过**——项目这条路径复现不出该
/// 触发条件,故它是覆盖锁,**不是** #3238 的反向锚。
#[gpui_kit::test]
fn mcp_json_editor_accepts_cjk_typing(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "mcpcjk");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-Mcp");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-tab-json");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let b = wcx
        .debug_bounds("mcp-json-input")
        .expect("JSON 粘贴区不在场");
    wcx.simulate_click(
        gpui_kit::Point {
            x: b.origin.x + b.size.width / 2.,
            y: b.origin.y + b.size.height / 2.,
        },
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();
    // 逐段键入:每段之间都让高亮器重解析一次,制造 stale tree
    for seg in [
        "{\"mcpServers\":",
        "{\"文件系统\":",
        "{\"命令\":\"npx\",",
        "\"参数\":[\"中文路径\"]",
        "}}}",
    ] {
        wcx.simulate_input(seg);
        wcx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        wcx.run_until_parked();
    }
    let typed = cx.update(|app| {
        _store
            .read(app)
            .settings
            .mcp_detail
            .as_ref()
            .and_then(|d| d.json_input.as_ref())
            .map(|input| input.read(app).value().to_string())
            .unwrap_or_default()
    });
    assert!(
        typed.contains("文件系统") && typed.contains("中文路径"),
        "中文键入未完整落值(value={typed:?})"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// MCP JSON 校验回归锁(行号条/轨道装饰 + InputEdits 驱动):键入非法
/// JSON → 结构化诊断带行号,行号条与轨道各挂一条错误标记,错误文案
/// 实际画出;补全为合法配置 → 预览转 Ok、标记清空。占位态不预解析
#[gpui_kit::test]
fn mcp_json_validation_marks_error_line_and_clears(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "mcpjson");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-Mcp");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-tab-json");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let b = wcx
        .debug_bounds("mcp-json-input")
        .expect("JSON 粘贴区不在场");
    wcx.simulate_click(
        gpui_kit::Point {
            x: b.origin.x + b.size.width / 2.,
            y: b.origin.y + b.size.height / 2.,
        },
        gpui_kit::Modifiers::default(),
    );
    wcx.run_until_parked();

    // 新增占位态:无预填 → 未解析、零标记
    let (preview_none, ranges) = cx.update(|app| {
        let d = store
            .read(app)
            .settings
            .mcp_detail
            .as_ref()
            .expect("详情态");
        (
            d.json_preview.is_none(),
            d.json_gutter
                .as_ref()
                .map(|g| g.get_ranges(app))
                .unwrap_or_default(),
        )
    });
    assert!(preview_none, "占位态不应预解析");
    assert!(ranges.is_empty(), "占位态行号条应无标记");

    // 非法前缀 → 诊断带行号 + 行号条/轨道同源标记 + 错误文案画出
    wcx.simulate_input("{\"mcp");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let (line, ranges, ruler_ranges) = cx.update(|app| {
        let d = store
            .read(app)
            .settings
            .mcp_detail
            .as_ref()
            .expect("详情态");
        (
            d.json_preview
                .as_ref()
                .and_then(|r| r.as_ref().err())
                .and_then(|e| e.line),
            d.json_gutter
                .as_ref()
                .map(|g| g.get_ranges(app))
                .unwrap_or_default(),
            d.json_ruler
                .as_ref()
                .map(|r| r.get_ranges(app))
                .unwrap_or_default(),
        )
    });
    assert_eq!(line, Some(1), "语法错误应定位到第 1 行");
    // 标记 = 第 1 行整行(终点随编辑器 JSON 自动配对的实际文本长度,
    // 不硬编码字节;起点恒 0、恰一条)
    assert!(
        ranges.len() == 1 && ranges[0].start == 0 && ranges[0].end > 0,
        "行号条应恰标记第 1 行: {ranges:?}"
    );
    assert_eq!(ruler_ranges, ranges, "轨道应与行号条同源同范围");
    assert!(
        wcx.debug_bounds("mcp-detail-error").is_some(),
        "错误行未绘制"
    );
    let painted = wcx.update(|window, _| {
        gpui_kit::base::test_support::texts(window)
            .iter()
            .any(|s| s.text().contains("JSON 解析失败") && s.visible())
    });
    assert!(painted, "错误文案应出现在画出的文本里");

    // 补全为合法配置 → 预览转 Ok、行号条/轨道标记清空
    wcx.simulate_input("Servers\":{\"fs\":{\"command\":\"npx\"}}}");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    let (ok, ranges) = cx.update(|app| {
        let d = store
            .read(app)
            .settings
            .mcp_detail
            .as_ref()
            .expect("详情态");
        (
            d.json_preview.as_ref().is_some_and(|r| r.is_ok()),
            d.json_gutter
                .as_ref()
                .map(|g| g.get_ranges(app))
                .unwrap_or_default(),
        )
    });
    assert!(ok, "补全后应解析成功");
    assert!(ranges.is_empty(), "成功后行号条标记应清空");
    let _ = std::fs::remove_dir_all(root);
}

/// Form 页签错误通告共享(回归锁):表单字段校验失败的红字行在表单
/// 页签同样可见(历史缺陷:push_mcp_form_notice 只写 json_preview,
/// 表单分支不渲染它,校验失败无任何可见反馈)
#[gpui_kit::test]
fn mcp_form_validation_error_is_visible(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "mcpform");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-Mcp");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "mcp-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    // 表单页签直接保存(id 为空 → 校验失败)
    click_sel(&mut wcx, "mcp-submit");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("mcp-detail-error").is_some(),
        "表单校验失败的红字行应在表单页签可见"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// MCP 表单三组可增删多行区(请求头 / 参数 / 环境变量)经同一个 `kv_rows`
/// 渲染,增删钮的元素 id、行来源与落盘动作在调用点逐处传入——接错任一处
/// (「添加参数」的钮落 add_mcp_env、移除钮配错表、本区去画旁表的行)编译
/// 照过(回归锁)。三张表轮换各留一行:逐钮驱动「添加」「移除」各一击,
/// 断言动的是自己那张表;点移除钮前另断言它在场——此刻旁表皆空,行只能
/// 来自本区自己的表
#[gpui_kit::test]
fn mcp_row_editors_add_and_remove_their_own_list(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "mcprows");
    click_sel(&mut wcx, "settings-row");
    settle(&mut wcx);
    click_sel(&mut wcx, "settings-nav-Mcp");
    settle(&mut wcx);
    click_sel(&mut wcx, "mcp-add");
    settle(&mut wcx);
    // (请求头, 参数, 环境变量)三张表各自行数
    let lens = |app: &App| {
        let d = store
            .read(app)
            .settings
            .mcp_detail
            .as_ref()
            .expect("详情页已打开");
        (d.form_headers.len(), d.form_args.len(), d.form_env.len())
    };
    let lens_now = |cx: &mut TestAppContext| cx.update(|app| lens(app));
    assert_eq!(lens_now(cx), (0, 0, 0), "新表单三张表皆空");
    // stdio 形态:参数
    click_sel(&mut wcx, "mcp-arg-add");
    settle(&mut wcx);
    assert_eq!(lens_now(cx), (0, 1, 0), "添加参数只动参数表");
    assert!(
        wcx.debug_bounds("mcp-arg-rm-0").is_some(),
        "参数行移除钮未绘制(行来源不是参数表)"
    );
    click_sel(&mut wcx, "mcp-arg-rm-0");
    settle(&mut wcx);
    assert_eq!(lens_now(cx), (0, 0, 0), "移除参数只动参数表");
    // stdio 形态:环境变量
    click_sel(&mut wcx, "mcp-env-add");
    settle(&mut wcx);
    assert_eq!(lens_now(cx), (0, 0, 1), "添加环境变量只动环境变量表");
    assert!(
        wcx.debug_bounds("mcp-env-rm-0").is_some(),
        "环境变量行移除钮未绘制(行来源不是环境变量表)"
    );
    click_sel(&mut wcx, "mcp-env-rm-0");
    settle(&mut wcx);
    assert_eq!(lens_now(cx), (0, 0, 0), "移除环境变量只动环境变量表");
    // HTTP 形态:请求头(字段集随形态显隐)
    cx.update(|app| store.update(app, |st, cx| st.toggle_mcp_transport(cx)));
    settle(&mut wcx);
    click_sel(&mut wcx, "mcp-header-add");
    settle(&mut wcx);
    assert_eq!(lens_now(cx), (1, 0, 0), "添加请求头只动请求头表");
    assert!(
        wcx.debug_bounds("mcp-header-rm-0").is_some(),
        "请求头行移除钮未绘制(行来源不是请求头表)"
    );
    click_sel(&mut wcx, "mcp-header-rm-0");
    settle(&mut wcx);
    assert_eq!(lens_now(cx), (0, 0, 0), "移除请求头只动请求头表");
    let _ = std::fs::remove_dir_all(root);
}

/// 编辑卡姿态流:首运行 setup 卡 / 取消后回退普通行 /
/// 行内编辑再展开 / 添加卡 / 删除确认模态
#[gpui_kit::test]
fn provider_editor_postures(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "pform");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    // 首运行:默认 provider 是打开的 setup 卡(内嵌编辑卡)
    assert!(wcx.debug_bounds("provider-setup-deepseek").is_some());
    assert!(wcx.debug_bounds("provider-editor-deepseek").is_some());
    // 取消 → setup dismiss,本会话回退普通行卡
    click_sel(&mut wcx, "provider-editor-cancel");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(wcx.debug_bounds("provider-row-deepseek").is_some());
    assert!(cx.update(|app| {
        let st = store.read(app);
        st.settings.dismissed_setup.contains("deepseek") && st.settings.editing_provider.is_none()
    }));
    // 行内「编辑」→ 编辑卡在行卡内展开
    click_sel(&mut wcx, "provider-edit-deepseek");
    wcx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).settings.editing_provider.clone())
            .as_deref(),
        Some("deepseek")
    );
    // 「添加提供方」→ 内置卡(提供方下拉 + key;适配器与目录绑定)
    click_sel(&mut wcx, "provider-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(cx.update(|app| {
        let st = store.read(app);
        st.settings.adding_provider && st.settings.builtin_mode
    }));
    assert!(wcx.debug_bounds("provider-add-card").is_some());
    assert_eq!(
        cx.update(|app| store.read(app).settings.builtin_picked.clone()),
        "deepseek"
    );
    // 目录模型预填 + 折叠区可交互模型块(端点获取在场)
    assert!(
        !cx.update(|app| store.read(app).settings.set_form_models.clone())
            .is_empty(),
        "内置卡应以目录模型清单预填"
    );
    click_sel(&mut wcx, "builtin-advanced-toggle");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("models-fetch").is_some(),
        "内置折叠区应含可交互模型块"
    );
    // 切 GLM 填 key 应用 → 保存成功:目录基底落盘(URL/方言/计费预设/
    // 模型清单),仅 key 取输入——base_url 空报错与计费预设丢失的回归锁
    cx.update(|app| store.update(app, |st, cx| st.pick_builtin_provider("glm", cx)));
    wcx.run_until_parked();
    click_sel(&mut wcx, "field-key");
    wcx.run_until_parked();
    wcx.simulate_input("sk-glm-test");
    wcx.run_until_parked();
    click_sel(&mut wcx, "provider-editor-apply");
    wcx.run_until_parked();
    let glm = cx
        .update(|app| {
            store.read(app).settings.settings_snapshot["providers"]
                .as_array()
                .and_then(|ps| ps.iter().find(|p| p["id"].as_str() == Some("glm")).cloned())
        })
        .expect("GLM 条目应保存成功");
    assert_eq!(glm["base_url"], "https://open.bigmodel.cn/api/anthropic");
    assert_eq!(glm["dialect"], "anthropic-messages");
    assert!(glm["billing"].is_object(), "计费预设应随内置保存生效");
    assert!(!glm["models"].as_array().unwrap_or(&vec![]).is_empty());
    wcx.run_until_parked();
    // 行内「编辑」deepseek(目录内厂商)→ 内置模式锁定
    click_sel(&mut wcx, "provider-edit-deepseek");
    wcx.run_until_parked();
    assert!(
        cx.update(|app| {
            let st = store.read(app);
            st.settings.builtin_mode && st.settings.builtin_picked == "deepseek"
        }),
        "目录内厂商编辑应走内置卡"
    );
    click_sel(&mut wcx, "provider-editor-cancel");
    wcx.run_until_parked();
    // 「添加」单入口(默认第三方 Tab)→ 卡顶 Tab 切自定义
    click_sel(&mut wcx, "provider-add");
    wcx.run_until_parked();
    click_sel(&mut wcx, "provider-mode-custom");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(cx.update(|app| {
        let st = store.read(app);
        st.settings.adding_provider && !st.settings.builtin_mode
    }));
    assert!(wcx.debug_bounds("provider-add-card").is_some());
    click_sel(&mut wcx, "provider-editor-cancel");
    wcx.run_until_parked();
    // 「移除」→ 确认模态;取消不删
    click_sel(&mut wcx, "provider-remove-deepseek");
    // 弹层开关都过帧队列,满载下固定两拍会抢跑——轮询
    wait_bounds_state(cx, &mut wcx, "provider-delete-card", true);
    click_until(cx, &mut wcx, "provider-delete-cancel", |_, wcx| {
        wcx.debug_bounds("dialog-layer").is_none()
    });
    let _ = std::fs::remove_dir_all(root);
}

/// 快照里该 provider 的凭据是否就绪
fn provider_ready(store: &Entity<AppStore>, cx: &mut TestAppContext, id: &str) -> bool {
    cx.update(|app| {
        store.read(app).settings.settings_snapshot["providers"]
            .as_array()
            .and_then(|ps| ps.iter().find(|p| p["id"].as_str() == Some(id)))
            .and_then(|p| p["credentialReady"].as_bool())
            .unwrap_or(false)
    })
}

/// 改写默认 provider(deepseek)的 key 并刷新快照。空串 = 清空(宿主语义:
/// `None` 才是「保留已存值」)
fn set_default_provider_key(store: &Entity<AppStore>, cx: &mut TestAppContext, key: &str) {
    cx.update(|app| {
        store.update(app, |st, cx| {
            let mut ds = st
                .bridge
                .host()
                .providers()
                .into_iter()
                .find(|p| p.id == "deepseek")
                .expect("默认 provider 条目在场");
            ds.api_key = Some(key.to_string());
            st.bridge.host().upsert_provider(ds).expect("写入 provider");
            st.settings_refresh(cx);
        })
    });
}

/// setup 卡是能用的编辑卡:首运行进设置页,卡上有 API key 输入框;输入后
/// 「应用」把 key 落到该 provider,setup 姿态随即结束、回到普通行卡。
///
/// 回归:setup 姿态不经 `open_provider_editor` 入场,卡上只有「API 密钥」
/// 标签(没有输入框),「应用」也查不到归属 provider 而空操作——引导里
/// 点了「稍后配置」的人被横幅领到设置页,却无处填 key
#[gpui_kit::test]
fn setup_card_takes_the_key_and_applies_it(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "setupkey");
    // 装配阶段那次刷新已替本进程认领过编辑卡状态;还原成「刚启动、尚无
    // 刷新」的初态——上次选了「稍后配置」的第二次启动走的就是它:开
    // 设置页之前没有任何刷新
    cx.update(|app| {
        store.update(app, |st, _| {
            st.settings.editing_provider = None;
            st.settings.key_input = None;
            st.settings.key_input_placeholder.clear();
        })
    });
    assert!(
        !provider_ready(&store, cx, "deepseek"),
        "fake 桥无凭据:默认 provider 应处于 setup 姿态"
    );
    assert!(
        wcx.debug_bounds("provider-row-deepseek").is_none(),
        "姿态期默认 provider 不画普通行卡(其后在场才算新画面)"
    );
    click_sel(&mut wcx, "settings-row");
    settle(&mut wcx);
    assert_eq!(
        cx.update(|app| store.read(app).settings.editing_provider.clone())
            .as_deref(),
        Some("deepseek"),
        "开设置页应把编辑卡状态交给 setup 的 provider"
    );
    let card = wcx
        .debug_bounds("provider-setup-deepseek")
        .expect("setup 卡在场");
    let key = wcx
        .debug_bounds("field-key")
        .expect("setup 卡应有 API key 输入框");
    assert!(
        card.contains(&key.center()),
        "key 输入框应画在 setup 卡内:卡 {card:?} 输入框 {key:?}"
    );
    // 输入 →「应用」:key 落到该 provider,姿态结束
    click_sel(&mut wcx, "field-key");
    settle(&mut wcx);
    wcx.simulate_input("sk-setup-test");
    settle(&mut wcx);
    click_sel(&mut wcx, "provider-editor-apply");
    settle(&mut wcx);
    assert!(
        provider_ready(&store, cx, "deepseek"),
        "「应用」应把 key 写入 setup 的 provider"
    );
    assert!(
        cx.update(|app| {
            let st = store.read(app);
            st.settings.editing_provider.is_none() && !st.provider_setup_posture("deepseek")
        }),
        "凭据就绪后 setup 姿态应结束"
    );
    wcx.debug_bounds("provider-row-deepseek")
        .expect("setup 姿态结束后默认 provider 应回到普通行卡");
    let _ = std::fs::remove_dir_all(root);
}

/// 姿态期另开「添加提供方」卡 = setup 卡让位(同其「取消」:本会话回退
/// 普通行)。编辑卡状态只有一份,不让位则两张卡共用同一个 key 输入框
#[gpui_kit::test]
fn add_card_takes_over_from_the_setup_card(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "setupyieldadd");
    click_sel(&mut wcx, "settings-row");
    settle(&mut wcx);
    assert!(
        wcx.debug_bounds("provider-row-deepseek").is_none(),
        "姿态期默认 provider 不画普通行卡(其后在场才算新画面)"
    );
    click_sel(&mut wcx, "provider-add");
    settle(&mut wcx);
    assert!(
        cx.update(|app| {
            let st = store.read(app);
            st.settings.adding_provider
                && st.settings.dismissed_setup.contains("deepseek")
                && !st.provider_setup_posture("deepseek")
        }),
        "另开添加卡应让 setup 卡让位"
    );
    wcx.debug_bounds("provider-row-deepseek")
        .expect("让位后默认 provider 应回到普通行卡");
    let _ = std::fs::remove_dir_all(root);
}

/// 姿态期编辑另一行 = setup 卡让位:不让位则两张卡共用 key 输入,setup 卡
/// 的「应用」会落到另一张卡的 provider 上
#[gpui_kit::test]
fn editing_another_row_takes_over_from_the_setup_card(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "setupyieldedit");
    cx.update(|app| {
        store.update(app, |st, cx| {
            let mut glm = liuma_core::settings::builtin_provider();
            glm.id = "glm".into();
            glm.models = vec!["glm-5.3-flashx".into()];
            st.bridge
                .host()
                .upsert_provider(glm)
                .expect("写入 glm 条目");
            st.settings_refresh(cx);
        })
    });
    click_sel(&mut wcx, "settings-row");
    settle(&mut wcx);
    wcx.debug_bounds("provider-setup-deepseek")
        .expect("无一家就绪:默认 provider 仍是 setup 卡");
    assert!(
        wcx.debug_bounds("provider-row-deepseek").is_none(),
        "姿态期默认 provider 不画普通行卡(其后在场才算新画面)"
    );
    click_sel(&mut wcx, "provider-edit-glm");
    settle(&mut wcx);
    assert!(
        cx.update(|app| {
            let st = store.read(app);
            st.settings.editing_provider.as_deref() == Some("glm")
                && st.settings.dismissed_setup.contains("deepseek")
        }),
        "编辑另一行应让 setup 卡让位,编辑卡状态归 glm"
    );
    wcx.debug_bounds("provider-row-deepseek")
        .expect("让位后默认 provider 应回到普通行卡");
    let _ = std::fs::remove_dir_all(root);
}

/// setup 姿态跟着快照走:凭据经别的途径就绪(引导向导、外部改
/// settings.yaml)时姿态结束,它占着的编辑卡状态随之交还;凭据又缺席
/// (外部清掉唯一的 key)时姿态回来,卡重新是活的——输入 key、应用即落盘
#[gpui_kit::test]
fn setup_posture_follows_the_snapshot(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "setupsnap");
    // 就绪 → 姿态结束:交还编辑卡状态,不留一张没人打开的编辑卡
    set_default_provider_key(&store, cx, "sk-ready");
    assert!(provider_ready(&store, cx, "deepseek"));
    assert!(
        cx.update(|app| {
            let st = store.read(app);
            st.settings.editing_provider.is_none() && !st.provider_setup_posture("deepseek")
        }),
        "姿态结束应交还编辑卡状态"
    );
    // 缺席 → 姿态回来:卡是活的
    set_default_provider_key(&store, cx, "");
    assert!(!provider_ready(&store, cx, "deepseek"));
    click_sel(&mut wcx, "settings-row");
    settle(&mut wcx);
    assert_eq!(
        cx.update(|app| store.read(app).settings.editing_provider.clone())
            .as_deref(),
        Some("deepseek"),
        "姿态回来应重新认领编辑卡状态"
    );
    let card = wcx
        .debug_bounds("provider-setup-deepseek")
        .expect("setup 卡在场");
    let key = wcx
        .debug_bounds("field-key")
        .expect("setup 卡应有 API key 输入框");
    assert!(
        card.contains(&key.center()),
        "key 输入框应画在 setup 卡内:卡 {card:?} 输入框 {key:?}"
    );
    click_sel(&mut wcx, "field-key");
    settle(&mut wcx);
    wcx.simulate_input("sk-back");
    settle(&mut wcx);
    click_sel(&mut wcx, "provider-editor-apply");
    settle(&mut wcx);
    assert!(
        provider_ready(&store, cx, "deepseek"),
        "「应用」应把 key 写入 setup 的 provider"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 编辑卡的字段序(回归锁:`provider_editor` 按段拆分后,段序 = 原链上的
/// 子元素顺序,而子元素顺序 = 视觉顺序)。内置添加卡自上而下:模式 Tab →
/// API Key →「自定义设置」折叠头 →(展开)API 地址 → 模型块 → 页脚;
/// 自定义添加卡:模式 Tab → 名称 → Base URL → API Key → 模型块 → 页脚;
/// 页脚内「取消」在「应用」左侧同行
#[gpui_kit::test]
fn provider_editor_keeps_field_order(cx: &mut TestAppContext) {
    fn box_of(wcx: &mut gpui_kit::VisualTestContext, sel: &'static str) -> Bounds<Pixels> {
        // debug_bounds 只增不清:这里只比当下在场的元素,盒随每次绘制刷新
        wcx.debug_bounds(sel)
            .unwrap_or_else(|| panic!("{sel} 不在场"))
    }
    fn above(wcx: &mut gpui_kit::VisualTestContext, upper: &'static str, lower: &'static str) {
        assert!(
            box_of(wcx, upper).origin.y < box_of(wcx, lower).origin.y,
            "{upper} 应在 {lower} 之上"
        );
    }
    fn left_of(wcx: &mut gpui_kit::VisualTestContext, left: &'static str, right: &'static str) {
        let (l, r) = (box_of(wcx, left), box_of(wcx, right));
        assert!(l.origin.x < r.origin.x, "{left} 应在 {right} 之左");
        let dy = f32::from(l.center().y) - f32::from(r.center().y);
        assert!(dy.abs() < 1., "{left} 与 {right} 应同行(纵差 {dy})");
    }
    let (_store, mut wcx, root) = menu_harness(cx, "porder");
    click_sel(&mut wcx, "settings-row");
    settle(&mut wcx);
    // 首运行的 setup 卡收起,走「添加提供方」(默认内置 Tab)
    click_sel(&mut wcx, "provider-editor-cancel");
    settle(&mut wcx);
    click_sel(&mut wcx, "provider-add");
    settle(&mut wcx);
    above(&mut wcx, "provider-mode-custom", "field-key");
    above(&mut wcx, "field-key", "builtin-advanced-toggle");
    above(&mut wcx, "builtin-advanced-toggle", "provider-editor-apply");
    left_of(&mut wcx, "provider-editor-cancel", "provider-editor-apply");
    // 展开「自定义设置」:目录字段插在折叠头与页脚之间
    click_sel(&mut wcx, "builtin-advanced-toggle");
    settle(&mut wcx);
    above(&mut wcx, "field-key", "builtin-advanced-toggle");
    above(&mut wcx, "builtin-advanced-toggle", "field-builtin-url");
    above(&mut wcx, "field-builtin-url", "models-fetch");
    above(&mut wcx, "models-fetch", "provider-editor-apply");
    // 切自定义 Tab:字段重建,名称 / Base URL / API Key 依次
    click_sel(&mut wcx, "provider-mode-custom");
    settle(&mut wcx);
    above(&mut wcx, "provider-mode-custom", "field-name");
    above(&mut wcx, "field-name", "field-url");
    above(&mut wcx, "field-url", "field-key");
    above(&mut wcx, "field-key", "models-fetch");
    above(&mut wcx, "models-fetch", "provider-editor-apply");
    left_of(&mut wcx, "provider-editor-cancel", "provider-editor-apply");
    let _ = std::fs::remove_dir_all(root);
}
/// 每模型上下文窗口:模型行「窗口」chip 展开行内编辑,非法值行内报错且不落草稿,
/// 合法值提交后随 provider 保存进 settings(`model_context_windows`)。
/// 回归锁:窗口此前无设置页入口,只能手改设置文件。
#[gpui_kit::test]
fn model_context_window_inline_edit(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "ctxwin");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    // setup 卡收起,走「添加提供方」内置卡(目录模型清单预填)
    click_sel(&mut wcx, "provider-editor-cancel");
    wcx.run_until_parked();
    click_sel(&mut wcx, "provider-add");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "builtin-advanced-toggle");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();

    let first_model = cx
        .update(|app| store.read(app).settings.set_form_models.first().cloned())
        .expect("目录预填模型清单");
    assert!(
        wcx.debug_bounds("model-window-0").is_some(),
        "模型行应带窗口 chip"
    );

    // 展开 → 输入合法值 → 应用:草稿落值,编辑收起
    click_sel(&mut wcx, "model-window-0");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert_eq!(
        cx.update(|app| store.read(app).settings.context_window_edit.clone())
            .as_deref(),
        Some(first_model.as_str())
    );
    assert!(wcx.debug_bounds("model-window-input").is_some());
    click_sel(&mut wcx, "model-window-input");
    wcx.run_until_parked();
    // 单位简写:256K → 256,000(解析层展开)
    wcx.simulate_input("256K");
    wcx.run_until_parked();
    click_sel(&mut wcx, "model-window-apply");
    wcx.run_until_parked();
    assert_eq!(
        cx.update(|app| {
            store
                .read(app)
                .settings
                .set_form_context_windows
                .get(&first_model)
                .copied()
        }),
        Some(256_000)
    );
    assert!(cx.update(|app| store.read(app).settings.context_window_edit.is_none()));

    // 再展开 → 追加非法字符 → 应用:行内报错、草稿保持原值、编辑不收起
    click_sel(&mut wcx, "model-window-0");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "model-window-input");
    wcx.run_until_parked();
    wcx.simulate_input("abc");
    wcx.run_until_parked();
    click_sel(&mut wcx, "model-window-apply");
    wcx.run_until_parked();
    assert!(
        cx.update(|app| store.read(app).settings.context_window_error),
        "非法输入应进入行内错误态"
    );
    assert!(
        cx.update(|app| store.read(app).settings.context_window_edit.is_some()),
        "非法输入不得静默收起"
    );
    assert_eq!(
        cx.update(|app| {
            store
                .read(app)
                .settings
                .set_form_context_windows
                .get(&first_model)
                .copied()
        }),
        Some(256_000),
        "草稿值不被非法输入覆盖"
    );

    // 取消:收起编辑、清错误,草稿不变
    click_sel(&mut wcx, "model-window-cancel");
    wcx.run_until_parked();
    assert!(cx.update(|app| {
        let st = store.read(app);
        st.settings.context_window_edit.is_none() && !st.settings.context_window_error
    }));

    // 保存 provider(key 必填)→ 覆盖值随条目落 settings 快照
    click_sel(&mut wcx, "field-key");
    wcx.run_until_parked();
    wcx.simulate_input("sk-ctx-window");
    wcx.run_until_parked();
    click_sel(&mut wcx, "provider-editor-apply");
    wcx.run_until_parked();
    let saved = cx
        .update(|app| {
            store.read(app).settings.settings_snapshot["providers"]
                .as_array()
                .and_then(|ps| ps.iter().find(|p| p["id"] == "deepseek").cloned())
        })
        .expect("deepseek 条目应保存成功");
    assert_eq!(
        saved["model_context_windows"][first_model.as_str()],
        256_000,
        "窗口覆盖应随 provider 落盘:{saved}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 通用区行几何回归:Select 自带 size_full,必须装定尺寸容器,
/// 否则撑爆行高并把文字列挤成竖排(实测回归锁)
#[gpui_kit::test]
fn general_rows_geometry(cx: &mut TestAppContext) {
    let (_store, mut wcx, root) = menu_harness(cx, "geodiag");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-General");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    for sel in [
        "pref-row-agent-preset",
        "pref-row-permission",
        "pref-row-language",
        "pref-row-busy-enter",
    ] {
        let b = wcx
            .debug_bounds(sel)
            .unwrap_or_else(|| panic!("{sel} bounds 缺失"));
        assert!(
            b.size.width > px(600.),
            "{sel} 行宽 {} 应占满 720 列",
            b.size.width
        );
        assert!(
            b.size.height < px(120.),
            "{sel} 行高 {} 异常(Select 未装定尺寸容器?)",
            b.size.height
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

/// 通用区五行在场(Select 组件承载下拉,交互由组件库保证)
#[gpui_kit::test]
fn general_rows_present(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "genrows");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-General");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    for row in [
        "pref-row-agent-preset",
        "pref-row-permission",
        "pref-row-language",
        "appearance-group",
        "pref-row-busy-enter",
    ] {
        assert!(wcx.debug_bounds(row).is_some(), "{row} 在场");
    }
    // 四个 Select 状态已构建(挂窗态)
    assert!(cx.update(|app| {
        let st = store.read(app);
        st.settings.preset_select.is_some()
            && st.settings.permission_select.is_some()
            && st.settings.language_select.is_some()
            && st.settings.busy_enter_select.is_some()
    }));
    let _ = std::fs::remove_dir_all(root);
}

/// 光标闪烁开关(回归锁):点击 → store 偏好与 Theme 全局同时转常亮;
/// 主题重钉后偏好仍常亮;再点恢复默认节奏
#[gpui_kit::test]
fn cursor_blink_switch_pins_theme_global(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "curblink");
    click_sel(&mut wcx, "settings-row");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    click_sel(&mut wcx, "settings-nav-General");
    wcx.run_until_parked();
    wcx.refresh().expect("刷新失败");
    wcx.run_until_parked();
    assert!(
        wcx.debug_bounds("pref-row-cursor-blink").is_some(),
        "光标闪烁行在场"
    );

    let steady = |cx: &mut TestAppContext, store: &Entity<AppStore>| {
        cx.update(|app| {
            store.read(app).settings.cursor_steady
                && gpui_kit::component::Theme::global(app)
                    .cursor_blink
                    .is_steady()
        })
    };
    assert!(!steady(cx, &store), "默认应为闪烁节奏");

    let click_switch = |wcx: &mut gpui_kit::VisualTestContext| {
        let at = wcx
            .debug_bounds("cursor-blink-switch")
            .expect("开关 bounds")
            .center();
        wcx.simulate_click(at, gpui_kit::Modifiers::default());
        wcx.run_until_parked();
        wcx.refresh().expect("刷新失败");
        wcx.run_until_parked();
    };
    click_switch(&mut wcx);
    assert!(
        steady(cx, &store),
        "开启后 store 偏好与 Theme 全局应同时常亮"
    );

    click_switch(&mut wcx);
    assert!(!steady(cx, &store), "关闭后应恢复默认节奏");
    let _ = std::fs::remove_dir_all(root);
}

// ── 归档会话管理(设置页数据与统计组) ─────────────────────────────

/// host 侧造会话(默认工作区)并归档,返回 archive_id(`<pkey>/<stem>`)
fn seed_archived(store: &Entity<AppStore>, cx: &mut TestAppContext, stem: &str) -> String {
    cx.update(|app| {
        let host = store.read(app).bridge.host().clone();
        host.create_session(Some(stem.into()), None, None);
        host.archive_session(stem).expect("归档成功");
        host.list_archived_sessions()
            .into_iter()
            .find(|s| s.session_id == stem)
            .expect("归档项在场")
            .archive_id
    })
}

/// 进入设置页归档区(设置行 + 归档导航项)。首拉回填的 oneshot 唤醒
/// 自 tokio 线程跨入,run_until_parked 不等外部线程——以 loading 态
/// 摘除为「清单就绪」信号轮询承接(同 wait_permission 纪律)
fn open_archived_section_ui(cx: &mut TestAppContext, wcx: &mut gpui_kit::VisualTestContext) {
    click_sel(wcx, "settings-row");
    settle(wcx);
    click_sel(wcx, "settings-nav-ArchivedChats");
    settle(wcx);
    wait_bounds_state(cx, wcx, "archived-loading", false);
}

/// 归档区入口:数据与统计组导航项进入,区块与空态在场、路由落位
#[gpui_kit::test]
fn settings_archived_nav_entry(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "archnav");
    open_archived_section_ui(cx, &mut wcx);
    assert!(wcx.debug_bounds("archived-section").is_some(), "归档区在场");
    assert!(
        cx.update(|app| store.read(app).settings.settings_nav)
            == settings::SettingsNav::ArchivedChats,
        "路由落在归档区"
    );
    assert!(
        wcx.debug_bounds("archived-empty").is_some(),
        "无归档时空态在场"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 取消归档闭环:归档行在场 → 取消归档 → 行消失、空态回位,且广播帧
/// 经既有 Effect 链路把会话回填侧栏清单
#[gpui_kit::test]
fn archived_roundtrip_ui(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "archrt");
    let aid = seed_archived(&store, cx, "rt-one");
    open_archived_section_ui(cx, &mut wcx);
    let row_sel: &'static str = Box::leak(format!("archived-row-{aid}").into_boxed_str());
    let restore_sel: &'static str = Box::leak(format!("archived-restore-{aid}").into_boxed_str());
    assert!(wcx.debug_bounds(row_sel).is_some(), "归档行在场");
    click_sel(&mut wcx, restore_sel);
    // 两拍起步:归档区重拉一拍 + session-added 广播 → Effect::Sessions
    // 回填一拍;回填自 tokio 线程跨入,run_until_parked 不等外部线程,
    // 行消失以轮询兜底
    settle(&mut wcx);
    settle(&mut wcx);
    wait_bounds_state(cx, &mut wcx, row_sel, false);
    // 空态行是清单重拉后的又一帧:也轮询
    wait_bounds_state(cx, &mut wcx, "archived-empty", true);
    let back = cx.update(|app| {
        store
            .read(app)
            .state
            .sessions
            .iter()
            .any(|s| s.session_id == "rt-one")
    });
    assert!(back, "侧栏清单含恢复的会话");
    let _ = std::fs::remove_dir_all(root);
}

/// 删单条确认流:垃圾桶 → 弹层在场 → 取消不删 → 再走确认 → 行消失、
/// 宿主归档清单清空
#[gpui_kit::test]
fn archived_delete_confirm_flow(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "archdel");
    let aid = seed_archived(&store, cx, "del-one");
    open_archived_section_ui(cx, &mut wcx);
    let del_sel: &'static str = Box::leak(format!("archived-del-{aid}").into_boxed_str());
    let row_sel: &'static str = Box::leak(format!("archived-row-{aid}").into_boxed_str());
    // 行到位再点(开区清单是宿主往返,满载下列表可能晚到)
    wait_bounds_state(cx, &mut wcx, row_sel, true);
    click_sel(&mut wcx, del_sel);
    wait_bounds_state(cx, &mut wcx, "archived-confirm-card", true);
    click_until(cx, &mut wcx, "archived-confirm-cancel", |_, wcx| {
        wcx.debug_bounds("archived-confirm-card").is_none()
    });
    assert!(wcx.debug_bounds(row_sel).is_some(), "取消后行仍在");
    click_sel(&mut wcx, del_sel);
    wait_bounds_state(cx, &mut wcx, "archived-confirm-card", true);
    click_until(cx, &mut wcx, "archived-del-confirm", |_, wcx| {
        wcx.debug_bounds("archived-confirm-card").is_none()
    });
    settle(&mut wcx);
    settle(&mut wcx);
    wait_bounds_state(cx, &mut wcx, row_sel, false);
    let gone = cx.update(|app| {
        store
            .read(app)
            .bridge
            .host()
            .list_archived_sessions()
            .is_empty()
    });
    assert!(gone, "宿主归档清单清空");
    let _ = std::fs::remove_dir_all(root);
}

/// 全部删除:右上危险钮 → 确认 → 空态回位、宿主清单清空
#[gpui_kit::test]
fn archived_clear_all(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "archclr");
    seed_archived(&store, cx, "cl-one");
    seed_archived(&store, cx, "cl-two");
    open_archived_section_ui(cx, &mut wcx);
    click_sel(&mut wcx, "archived-clear");
    settle(&mut wcx);
    click_sel(&mut wcx, "archived-clear-confirm");
    settle(&mut wcx);
    settle(&mut wcx);
    wait_bounds_state(cx, &mut wcx, "archived-empty", true);
    let gone = cx.update(|app| {
        store
            .read(app)
            .bridge
            .host()
            .list_archived_sessions()
            .is_empty()
    });
    assert!(gone);
    let _ = std::fs::remove_dir_all(root);
}

/// 搜索与项目筛选:搜索词命中收缩行集;项目下拉态直驱后只余目标组。
/// Select 弹层在测试窗内难点开,筛选走 store 动作直驱(选项映射由
/// archived_view 纯函数语义保证)
#[gpui_kit::test]
fn archived_search_and_project_filter(cx: &mut TestAppContext) {
    use crate::features::settings::state::ArchivedOrder;

    let (store, mut wcx, root) = menu_harness(cx, "archfilter");
    let (aid_a, pkey_b, aid_b) = cx.update(|app| {
        let host = store.read(app).bridge.host().clone();
        host.create_session(Some("alpha-one".into()), None, None);
        host.archive_session("alpha-one").unwrap();
        let ws2 = host
            .workspace()
            .parent()
            .unwrap_or(&host.workspace().clone())
            .join("archfilter-ws2");
        std::fs::create_dir_all(&ws2).expect("mkdir ws2");
        let name = host.add_workspace(&ws2.display().to_string()).unwrap();
        host.create_session(Some("beta-two".into()), None, Some(name));
        host.archive_session("archfilter-ws2/beta-two").unwrap();
        let items = host.list_archived_sessions();
        let a = items
            .iter()
            .find(|s| s.session_id == "alpha-one")
            .expect("默认项目归档项")
            .archive_id
            .clone();
        let b_item = items
            .iter()
            .find(|s| s.session_id == "archfilter-ws2/beta-two")
            .expect("二项目归档项");
        (a, b_item.project_key.clone(), b_item.archive_id.clone())
    });
    open_archived_section_ui(cx, &mut wcx);
    let row_a: &'static str = Box::leak(format!("archived-row-{aid_a}").into_boxed_str());
    let row_b: &'static str = Box::leak(format!("archived-row-{aid_b}").into_boxed_str());
    assert!(wcx.debug_bounds(row_a).is_some() && wcx.debug_bounds(row_b).is_some());

    // 搜索「beta」:只剩二项目那条
    wcx.update(|window, cx| {
        store.update(cx, |st, cx| {
            if let Some(input) = &st.settings.archived_search {
                input.update(cx, |s, cx| s.set_value("beta", window, cx));
            }
        });
    });
    settle(&mut wcx);
    assert!(wcx.debug_bounds(row_a).is_none(), "搜索未命中行不渲染");
    assert!(wcx.debug_bounds(row_b).is_some(), "搜索命中行在场");

    // 清搜索 + 项目筛选到二项目:同样只剩 beta 行
    wcx.update(|window, cx| {
        store.update(cx, |st, cx| {
            if let Some(input) = &st.settings.archived_search {
                input.update(cx, |s, cx| s.set_value("", window, cx));
            }
            st.set_archived_project(Some(pkey_b.clone()), cx);
        });
    });
    settle(&mut wcx);
    assert!(wcx.debug_bounds(row_a).is_none(), "筛选外项目行不渲染");
    assert!(wcx.debug_bounds(row_b).is_some(), "筛选内项目行在场");

    // 排序态直驱走同一 store 动作面(Alpha 档不改变此单行可见性)
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_archived_order(ArchivedOrder::Alpha, cx);
            st.set_archived_project(None, cx);
        });
    });
    settle(&mut wcx);
    assert!(wcx.debug_bounds(row_a).is_some() && wcx.debug_bounds(row_b).is_some());
    let _ = std::fs::remove_dir_all(root);
}

/// 排序切换:Updated 档更新时间倒序(m-new 在前),Alpha 档按标题
/// 字母序(a-old 在前)——行序随档翻转
#[gpui_kit::test]
fn archived_order_alpha_flip(cx: &mut TestAppContext) {
    use crate::features::settings::state::ArchivedOrder;

    let (store, mut wcx, root) = menu_harness(cx, "archorder");
    let (aid_old, aid_new) = cx.update(|app| {
        let host = store.read(app).bridge.host().clone();
        host.create_session(Some("a-old".into()), None, None);
        host.archive_session("a-old").unwrap();
        // mtime 分辨率内区分新旧:旧项在前档应排后
        std::thread::sleep(std::time::Duration::from_millis(20));
        host.create_session(Some("m-new".into()), None, None);
        host.archive_session("m-new").unwrap();
        let items = host.list_archived_sessions();
        let get = |stem: &str| {
            items
                .iter()
                .find(|s| s.session_id == stem)
                .expect("归档项在场")
                .archive_id
                .clone()
        };
        (get("a-old"), get("m-new"))
    });
    open_archived_section_ui(cx, &mut wcx);
    let row_old: &'static str = Box::leak(format!("archived-row-{aid_old}").into_boxed_str());
    let row_new: &'static str = Box::leak(format!("archived-row-{aid_new}").into_boxed_str());
    let y_of = |wcx: &mut gpui_kit::VisualTestContext, sel: &'static str| {
        wcx.debug_bounds(sel)
            .unwrap_or_else(|| panic!("{sel} bounds 缺失"))
            .origin
            .y
    };
    assert!(
        y_of(&mut wcx, row_new) < y_of(&mut wcx, row_old),
        "Updated 档新归档在前"
    );
    cx.update(|app| {
        store.update(app, |st, cx| {
            st.set_archived_order(ArchivedOrder::Alpha, cx)
        });
    });
    settle(&mut wcx);
    assert!(
        y_of(&mut wcx, row_old) < y_of(&mut wcx, row_new),
        "Alpha 档字母序 a-old 在前"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 长清单内滚:归档区 h_full 占满右列,区块不超出视口且列表在内部
/// 滚动区(settings-options 行向 flex 把 720 包装层 stretch 成视口高,
/// 外层滚动范围恒等于视口——长清单靠外层滚不动,回归锁防回退)
#[gpui_kit::test]
fn archived_long_list_scrolls_internally(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "archscroll");
    cx.update(|app| {
        let host = store.read(app).bridge.host().clone();
        for i in 0..30 {
            let stem = format!("bulk-{i:02}");
            host.create_session(Some(stem.clone()), None, None);
            host.archive_session(&stem).expect("归档成功");
        }
    });
    open_archived_section_ui(cx, &mut wcx);
    wait_bounds_state(cx, &mut wcx, "archived-list", true);
    let sec = wcx
        .debug_bounds("archived-section")
        .expect("归档区在场")
        .size
        .height;
    // 右列视口 = settings-page 高 − 顶部拖拽条 40(settings-options 无
    // debug_selector,以页面根为基准折算)
    let page = wcx
        .debug_bounds("settings-page")
        .expect("设置页在场")
        .size
        .height;
    assert!(
        sec <= page - px(40.),
        "归档区不得超出右列视口(此前整页外溢且外层滚不动)"
    );
    let list = wcx
        .debug_bounds("archived-list")
        .expect("内部滚动区在场")
        .size
        .height;
    assert!(list < sec, "滚动区应只占区块余部(标题/控制行固定)");
    let _ = std::fs::remove_dir_all(root);
}

/// 用户主题热装载 → 设置页主题下拉即时重建(sync_theme_selects 的
/// 签名判据)。回归锁:此前两个下拉实体挂窗时只建一次,用户主题装进
/// registry 后下拉永不出现新选项(真机验证发现)
#[gpui_kit::test]
fn user_theme_hot_load_rebuilds_settings_selects(cx: &mut TestAppContext) {
    // 账本是进程级静态:与 theme.rs 的目录扫描用例互斥
    let _ledger = theme::USER_LEDGER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    cx.update(|app| {
        gpui_kit::component::init(app);
        theme::init(app);
    });
    allow_host_parking(cx);
    let root = std::env::temp_dir().join(format!("liuma-theme-hot-{}", std::process::id()));
    let (bridge, _rx) = HostBridge::new_at(root.join("ws"), true, "", Some(root.join("sessions")))
        .expect("桥构建失败");
    let store = cx.update(|app| app.new(|cx| AppStore::new(bridge, cx)));
    struct Blank;
    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    let (_window, cx) = cx.add_window_view(|_, _| Blank);
    // 挂窗期构建:下拉实体 + registry 签名落位
    cx.update(|window, cx| {
        store.update(cx, |s, cx| s.ensure_pref_selects(window, cx));
    });
    let before = cx.update(|_, cx| {
        let st = store.read(cx);
        (
            st.settings
                .theme_dark_select
                .as_ref()
                .map(|e| e.entity_id()),
            st.settings.theme_selects_sig,
        )
    });
    // 用户主题装入(与 watch 事件路径同款)
    let themes_dir = root.join("themes");
    std::fs::create_dir_all(&themes_dir).expect("测试主题目录");
    std::fs::write(
        themes_dir.join("hot.json"),
        r##"{"name":"hot","themes":[{"name":"Liuma Hot Reload","mode":"dark","colors":{"background":"#201018"}}]}"##,
    )
    .expect("写入热装载主题");
    cx.update(|_, app| {
        let added = theme::load_user_themes_from(&themes_dir, app);
        assert_eq!(added, 1, "测试主题应装入");
    });
    // 渲染期同步:签名变化 → 下拉重建(实体换新)
    cx.update(|window, cx| {
        store.update(cx, |s, cx| s.sync_theme_selects(window, cx));
    });
    let after = cx.update(|_, cx| {
        let st = store.read(cx);
        (
            st.settings
                .theme_dark_select
                .as_ref()
                .map(|e| e.entity_id()),
            st.settings.theme_selects_sig,
        )
    });
    assert_ne!(after.1, before.1, "registry 签名应随装载变化");
    assert_ne!(
        before.0, after.0,
        "下拉实体应重建(旧实体永不显示新选项的回归锚)"
    );
    // 稳态:签名未变,再次同步零重建
    cx.update(|window, cx| {
        store.update(cx, |s, cx| s.sync_theme_selects(window, cx));
    });
    let again = cx.update(|_, cx| {
        store
            .read(cx)
            .settings
            .theme_dark_select
            .as_ref()
            .map(|e| e.entity_id())
    });
    assert_eq!(after.0, again, "签名未变不重建");
    // 删除生效:文件移走 → 重扫 → 签名变化(选项过滤掉已删名)→ 重建
    std::fs::remove_file(themes_dir.join("hot.json")).expect("移除热装载主题");
    let sig_loaded = after.1;
    cx.update(|_, app| {
        theme::load_user_themes_from(&themes_dir, app);
    });
    let after_removal = cx.update(|window, cx| {
        store.update(cx, |s, cx| s.sync_theme_selects(window, cx));
        store.read(cx).settings.theme_selects_sig
    });
    assert_ne!(
        after_removal, sig_loaded,
        "删除用户主题应改变签名(下拉重建,选项面消失)"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 回归锁:归档区首开后,侧栏归档动作要让已加载的缓存静默重拉——
/// 旧实现清单只在首开拉取,归档后进设置区看不到新条目(不实时且
/// 无刷新钮)。同锁刷新钮在场可点(显式加载态收敛)
#[gpui_kit::test]
fn archived_list_refreshes_after_sidebar_archive(cx: &mut TestAppContext) {
    let (store, mut wcx, root) = menu_harness(cx, "archfresh");
    // 归档动作的对象:宿主里放一个活跃会话
    cx.update(|app| {
        let host = store.read(app).bridge.host().clone();
        host.create_session(Some("fresh-one".into()), None, None);
    });
    open_archived_section_ui(cx, &mut wcx);
    wait_bounds_state(cx, &mut wcx, "archived-empty", true);
    // 归档区已开(缓存 = 空清单),侧栏归档同一会话
    cx.update(|app| {
        store.update(app, |s, cx| s.archive("fresh-one", cx));
    });
    let aid = cx.update(|app| {
        store
            .read(app)
            .bridge
            .host()
            .list_archived_sessions()
            .into_iter()
            .find(|s| s.session_id == "fresh-one")
            .expect("宿主归档在场")
            .archive_id
    });
    let row_sel: &'static str = Box::leak(format!("archived-row-{aid}").into_boxed_str());
    // 缓存后台重拉是宿主往返:轮询到行在场
    wait_bounds_state(cx, &mut wcx, row_sel, true);
    // 刷新钮:显式加载态闪过(旧清单不闪是静默档的事),行仍在
    click_sel(&mut wcx, "archived-refresh");
    wait_bounds_state(cx, &mut wcx, row_sel, true);
    let _ = std::fs::remove_dir_all(root);
}
