//! ['裁决与折叠两页:裁决卡、评分图例、折叠事实 chip 与页正文']

use super::*;
// ── 决策记录(decision/* 折叠面)────────────────────

/// 场景名:守卫/哨兵/裁判/咨询四个既定义场景词典化;协议外场景逐字
/// 跟随(不猜也不翻)。
pub(super) fn decision_scenario_label(scenario: Option<&str>) -> String {
    match scenario {
        Some("guard") => t!("trajectory.scenario_guard").to_string(),
        Some("stop") => t!("trajectory.scenario_stop").to_string(),
        Some("context") => t!("trajectory.scenario_context").to_string(),
        Some("tool") => t!("trajectory.scenario_tool").to_string(),
        Some("fold") => t!("trajectory.scenario_fold").to_string(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// 裁决词 + 配色(守卫行尾标记与决策页共用);**无裁决维度时 None**。
///
/// 取 `verdict` 问的选项;无该问则退回 choice 型应答里 id 最小的那条
/// (显式排序,不依赖 JSON map 的迭代序——该序随 serde_json 的
/// preserve_order 特性而变,拿它当选择依据会静默漂移)。`proceed`/`block`
/// 是守卫问题的既定义项(见 liuma-decision 的 guard 场景),其余选项名逐字
/// 跟随——选项名是**问题定义的一部分**,不是界面文案,翻译它等于篡改量纲。
///
/// None = 这份 receipt 本就没有「裁决」这一维:`decide` 工具(scenario=tool)
/// 的答案是模型自拟的问题,常是 noul,拿它当裁决会显示成「未决」——把一次
/// 正常应答说成没结论。调用方见 None 改显答案摘要。
pub(super) fn decision_verdict(
    d: &liuma_core::trajectory::DecisionRecord,
    cx: &App,
) -> Option<(String, Rgba)> {
    if d.error.is_some() {
        return Some((
            t!("trajectory.verdict_failed").to_string(),
            theme::danger(cx),
        ));
    }
    let choice = d.answers.as_ref().and_then(|a| {
        let by_id = &a["verdict"]["choice"];
        if by_id.is_string() {
            return by_id.as_str().map(String::from);
        }
        let choices = a.as_object()?;
        let mut ids: Vec<&String> = choices
            .iter()
            .filter(|(_, ans)| ans["type"].as_str() == Some("choice"))
            .map(|(id, _)| id)
            .collect();
        ids.sort();
        let first = choices.get(*ids.first()?)?;
        first["choice"].as_str().map(String::from)
    })?;
    Some(match choice.as_str() {
        "proceed" => (
            t!("trajectory.verdict_proceed").to_string(),
            theme::success(cx),
        ),
        "block" => (
            t!("trajectory.verdict_block").to_string(),
            theme::danger(cx),
        ),
        other => (other.to_string(), theme::label_2(cx)),
    })
}

/// score 答案的档位名:取**最接近的等级索引**的档名(见
/// `liuma_core::trajectory::DecisionRecord` 的 answers——score 是等级
/// 索引的概率加权期望,可落两级之间,如 1.43)。
///
/// 为什么翻档名而不是照数显示:0–3 的**档位分**混进 0–1 的**概率**里
/// 当数字看是错的量纲(noul/confidence 是概率,score 是档位)。
///
/// 就近取最接近的**键**而非「四舍五入后查表」:后者遇档位索引不连续
/// (如 0/10/20)或分值越界就查空。等距时取**更高**档——风险/情绪量表
/// 上这是偏保守的一侧,宁可把中间态说得重一点。
///
/// legend 键非整数(协议外形状)、全不可解析、或 score 非有限值 → None:
/// 调用方退回显示原数字,不猜也不伪造档名。
pub(super) fn score_legend_label(answer: &serde_json::Value, score: f64) -> Option<String> {
    // 非有限值先挡掉:NaN 与任何数比较恒假,不挡则「更优」判据对首个候选
    // 恒真(空 best 直接收),结果凭空认领字典序第一档——那是编的档名
    if !score.is_finite() {
        return None;
    }
    let legend = answer["legend"].as_object()?;
    let mut best: Option<(i64, f64, &str)> = None;
    for (key, level) in legend {
        let (Ok(index), Some(level)) = (key.parse::<i64>(), level.as_str()) else {
            continue;
        };
        let distance = (score - index as f64).abs();
        // 显式比较而非依赖迭代序(BTreeMap 按**字典序**出键,"10" 在 "2"
        // 前,同距时靠「后见者胜」会挑中较低的档)
        let better = match best {
            None => true,
            Some((best_index, best_distance, _)) => {
                distance < best_distance || (distance == best_distance && index > best_index)
            }
        };
        if better {
            best = Some((index, distance, level));
        }
    }
    best.map(|(_, _, level)| level.to_string())
}

/// 答案摘要:id=值(按应答书写序)。三类量纲各说各话,不混:
///   noul   = 0..1 概率 → 照数显示
///   choice = 选项 + confidence(0..1)
///   score  = **等级索引**(同 types.rs 口径),不是概率 → 翻成档位名
///            (legend 由应答携带;缺 legend 才退回数字,免得伪造档名)
pub(super) fn decision_summary(d: &liuma_core::trajectory::DecisionRecord) -> String {
    let Some(answers) = d.answers.as_ref().and_then(|a| a.as_object()) else {
        return d.error.clone().unwrap_or_default();
    };
    answers
        .iter()
        .filter_map(|(id, a)| match a["type"].as_str() {
            Some("noul") => Some(format!("{id}={:.2}", a["noul"].as_f64().unwrap_or(0.))),
            Some("choice") => Some(format!(
                "{id}={}·{:.2}",
                a["choice"].as_str().unwrap_or("?"),
                a["confidence"].as_f64().unwrap_or(0.)
            )),
            Some("score") => {
                let score = a["score"].as_f64().unwrap_or(0.);
                Some(match score_legend_label(a, score) {
                    Some(level) => format!("{id}={level}"),
                    None => format!("{id}={score:.2}"),
                })
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// 工具行尾的裁决标记(方案甲:守卫裁决是**本次调用的一个阶段**,不
/// 另立行——见 `liuma_core::trajectory::TrajectoryRecord::decision`)。
/// `ix` = 记录行号(调试选择器用,与台账行同号)。
pub(super) fn decision_chip(ix: u64, d: &liuma_core::trajectory::DecisionRecord, cx: &App) -> Div {
    // 无裁决维度(decide 工具一类)→ 显答案摘要,颜色与字重退到次级:
    // 那份 receipt 没有「放行/拦下」这回事,不该借守卫的词说话
    let (text, color, weight) = match decision_verdict(d, cx) {
        Some((verdict, color)) => (verdict, color, gpui_kit::FontWeight::SEMIBOLD),
        None => (
            decision_summary(d),
            theme::caption(cx),
            gpui_kit::FontWeight::NORMAL,
        ),
    };
    div()
        .debug_selector(move || format!("traj-decision-chip-{ix}"))
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(4.))
        .pl(px(2.))
        .child(
            div()
                .text_size(px(11.))
                .text_color(theme::caption(cx))
                .child(decision_scenario_label(Some(&d.scenario))),
        )
        .child(
            div()
                .text_size(px(11.))
                .font_weight(weight)
                .text_color(color)
                .child(text),
        )
}

/// 折叠行 chip(触发来源 + 条数 + prefix token + 已裁条数)
pub(super) fn fold_chip(ix: u64, f: &liuma_core::trajectory::FoldRecord, cx: &App) -> Div {
    let mut text = t!(
        "trajectory.fold_chip",
        items = f.items,
        tokens = f.prefix_tokens
    )
    .into_owned();
    if f.pruned_items > 0 {
        text.push_str(&t!("trajectory.fold_chip_pruned", n = f.pruned_items));
    }
    div()
        .debug_selector(move || format!("traj-fold-chip-{ix}"))
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(4.))
        .pl(px(2.))
        .child(
            div()
                .text_size(px(11.))
                .text_color(theme::caption(cx))
                .child(fold_trigger_label(&f.trigger)),
        )
        .child(
            div()
                .text_size(px(11.))
                .text_color(theme::label_3(cx))
                .child(text),
        )
}

/// 触发来源标签(空串 = 旧日志无此字段)
pub(super) fn fold_trigger_label(trigger: &str) -> String {
    match trigger {
        "auto" => t!("trajectory.trigger_auto").to_string(),
        "manual" => t!("trajectory.trigger_manual").to_string(),
        "overflow" => t!("trajectory.trigger_overflow").to_string(),
        _ => t!("trajectory.trigger_unknown").to_string(),
    }
}

/// 折叠页正文:触发 / 压力 / 门槛 / 保留尾 / 遮蔽范围 / 条数 / 前缀
/// token / 价值裁定计数 / 本次耗时。全部来自落档事件,没有第二权威。
pub(super) fn fold_tab_body(r: &TrajectoryRecord, cx: &App) -> Div {
    let mut col = div()
        .v_flex()
        .gap(px(2.))
        .debug_selector(|| "inspector-fold-body".to_string());
    let Some(f) = &r.fold else {
        return col.child(empty_text(t!("trajectory.no_fold"), cx));
    };
    col = col.child(dl_row(
        t!("trajectory.row_trigger"),
        fold_trigger_label(&f.trigger),
        cx,
    ));
    if f.pressure_tokens > 0 {
        col = col.child(dl_row(
            t!("trajectory.row_pressure"),
            format!("{} tok", fmt_tok(f.pressure_tokens)),
            cx,
        ));
    }
    if let Some(t) = f.threshold_tokens {
        col = col.child(dl_row(
            t!("trajectory.row_threshold"),
            format!("{} tok", fmt_tok(t)),
            cx,
        ));
    }
    if f.retain_tokens > 0 {
        col = col.child(dl_row(
            t!("trajectory.row_retain"),
            format!("{} tok", fmt_tok(f.retain_tokens)),
            cx,
        ));
    }
    if f.shadowed_end > 0 {
        col = col.child(dl_row(
            t!("trajectory.row_shadowed"),
            div().font_family("Menlo").text_size(px(11.)).child(t!(
                "trajectory.seq_range",
                a = f.shadowed_start.min(f.shadowed_end),
                b = f.shadowed_end
            )),
            cx,
        ));
    }
    col = col.child(dl_row(
        t!("trajectory.row_fold_items"),
        t!("trajectory.fold_items_count", n = f.items),
        cx,
    ));
    col = col.child(dl_row(
        t!("trajectory.row_prefix_tokens"),
        format!("{} tok", fmt_tok(f.prefix_tokens)),
        cx,
    ));
    // 价值裁定:候选分母诚实(评估 M / 共 N),裁掉分「已生效」与
    // 「判为无价值」(仅记录档两者不同)
    if f.total_candidates > 0 || f.judged_candidates > 0 {
        let mut line = t!(
            "trajectory.judge_line",
            judged = f.judged_candidates,
            total = f.total_candidates,
            no_value = f.no_value_candidates,
            pruned = f.pruned_items
        )
        .into_owned();
        let unjudged = f.total_candidates.saturating_sub(f.judged_candidates);
        if unjudged > 0 {
            line.push_str(&t!("trajectory.judge_unjudged", n = unjudged));
        }
        col = col.child(dl_row(t!("trajectory.row_judge"), line, cx));
    } else {
        col = col.child(dl_row(
            t!("trajectory.row_judge"),
            t!("trajectory.judge_none"),
            cx,
        ));
    }
    col = col.child(dl_row(
        t!("trajectory.row_duration"),
        rec_total_ms(r).map(fmt_ms).unwrap_or_else(|| "—".into()),
        cx,
    ));
    col
}

/// 决策页正文:场景 / 模型 / 裁决 / 应答 / 问题 / 耗时 / 状态摘要;
/// 失败给原因(裁决词已由 decision_verdict 置为「已失败」)。
pub(super) fn decision_tab_body(r: &TrajectoryRecord, cx: &App) -> Div {
    let mut col = div().v_flex().gap(px(2.));
    let Some(d) = &r.decision else {
        return col.child(empty_text(t!("trajectory.no_decision"), cx));
    };
    col = col.child(dl_row(
        t!("trajectory.row_scenario"),
        decision_scenario_label(Some(&d.scenario)),
        cx,
    ));
    col = col.child(dl_row(t!("trajectory.row_model"), d.model.clone(), cx));
    if let Some((verdict, color)) = decision_verdict(d, cx) {
        col = col.child(dl_row(
            t!("trajectory.row_verdict"),
            div().text_color(color).child(verdict),
            cx,
        ));
    }
    let summary = decision_summary(d);
    if !summary.is_empty() {
        col = col.child(dl_row(t!("trajectory.row_answers"), summary, cx));
    }
    if !d.questions.is_empty() {
        col = col.child(dl_row(
            t!("trajectory.row_questions"),
            d.questions.join(", "),
            cx,
        ));
    }
    col = col.child(dl_row(
        t!("trajectory.row_duration"),
        if d.duration_ms > 0 {
            fmt_ms(d.duration_ms)
        } else {
            "—".into()
        },
        cx,
    ));
    if let Some(n) = d.pruned {
        col = col.child(dl_row(
            t!("trajectory.row_pruned"),
            t!("trajectory.pruned_count", n = n),
            cx,
        ));
    }
    if let Some(digest) = &d.state_digest {
        col = col.child(dl_row(
            t!("trajectory.row_state_digest"),
            div()
                .font_family("Menlo")
                .text_size(px(11.))
                .truncate()
                .child(digest.clone()),
            cx,
        ));
    }
    match &d.error {
        Some(reason) => col.child(
            div().pt(px(6.)).child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::danger(cx))
                    .child(reason.clone()),
            ),
        ),
        None => col,
    }
}
