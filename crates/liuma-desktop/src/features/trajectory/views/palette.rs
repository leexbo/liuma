//! ['色板与格式化:kind 色(派生自 dark token)、标签文案、时长 / token / 时钟格式']
#![allow(non_snake_case)] // kind 色板取值 fn 保持原常量调用形态(随 theme 双盘)

use super::*;
// ── kind 色板(dark 盘取定义色值;浅盘取白底可读变体)────────────
/// hex → Rgba(本地色板便捷构造)
pub(super) fn rgb(hex: u32) -> Rgba {
    Rgba {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

// ASSISTANT 紫:深盘取合成紫 0x9474BC,浅盘取 0x6E4FA3
pub(super) fn ASSISTANT_VIOLET(dark: bool) -> Rgba {
    if dark { rgb(0x9474BC) } else { rgb(0x6E4FA3) }
}

// TTFT 弱紫 = 解码紫 54% 混卡片底(运行时混合,随盘反演)
pub(super) fn TTFT_VIOLET(cx: &App) -> Rgba {
    mix(ASSISTANT_VIOLET(theme::is_dark(cx)), theme::card(cx), 0.54)
}

// TOOL 琥珀:深盘 #DD8629,浅盘 #B45309
pub(super) fn TOOL_AMBER(dark: bool) -> Rgba {
    if dark { rgb(0xDD8629) } else { rgb(0xB45309) }
}

// JSON 高亮(VSCode Dark+ / Light+):字符串值
pub(super) fn JSON_STRING(dark: bool) -> Rgba {
    if dark { rgb(0xCE9178) } else { rgb(0xA31515) }
}

// JSON 高亮:数字
pub(super) fn JSON_NUMBER(dark: bool) -> Rgba {
    if dark { rgb(0xB5CEA8) } else { rgb(0x098658) }
}

// JSON 树配色:键蓝 / 标点白 / 箭头灰
pub(super) fn JSON_PROPERTY(dark: bool) -> Rgba {
    if dark { rgb(0x5DB0D7) } else { rgb(0x0451A5) }
}

pub(super) fn JSON_PUNCT(dark: bool) -> Rgba {
    if dark { rgb(0xE8EAED) } else { rgb(0x3B3B3B) }
}

pub(super) fn JSON_EXPANDER(dark: bool) -> Rgba {
    if dark { rgb(0x9AA0A6) } else { rgb(0x8E8E93) }
}

/// 颜色混合(t = a 的权重)
pub(super) fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    Rgba {
        r: a.r * t + b.r * (1. - t),
        g: a.g * t + b.g * (1. - t),
        b: a.b * t + b.b * (1. - t),
        a: 1.0,
    }
}

/// kind → 台账标签文本
pub(super) fn kind_label(kind: &str) -> std::borrow::Cow<'static, str> {
    match kind {
        "system" => t!("trajectory.kind_system"),
        "user" => t!("trajectory.kind_user"),
        "context" => t!("trajectory.kind_context"),
        "compacted" => t!("trajectory.kind_compacted"),
        "message" => t!("trajectory.kind_assistant"),
        "decision" => t!("trajectory.kind_decision"),
        _ => t!("trajectory.kind_tool"),
    }
}

/// core 自产 SYSTEM 行哨兵 → 文案键。
/// 线上/日志原文保持英文(重放 bit-exact);仅展示层词典化,
/// 调用方须先限定 `kind == "system"`(防用户消息撞哨兵文案)。
/// 仅用于判定(如 Diff 可用性);文案取值走 record_title 的字面量键。
pub(super) fn system_sentinel_key(text: &str) -> Option<&'static str> {
    match text {
        "Initial System Prompt" => Some("trajectory.initial_system_prompt"),
        "System Prompt Updated" => Some("trajectory.system_prompt_updated"),
        "System Prompt and Tools Updated" => Some("trajectory.system_prompt_and_tools_updated"),
        "Tools Updated" => Some("trajectory.tools_updated"),
        _ => None,
    }
}

/// 记录标题:SYSTEM 哨兵 → 本地化;其余逐字。
/// 台账行文本与检查器头标题共用,保证两处一致。
pub(super) fn record_title(rec: &TrajectoryRecord) -> std::borrow::Cow<'static, str> {
    if rec.kind != "system" {
        return rec.text.clone().into();
    }
    match rec.text.as_str() {
        "Initial System Prompt" => t!("trajectory.initial_system_prompt"),
        "System Prompt Updated" => t!("trajectory.system_prompt_updated"),
        "System Prompt and Tools Updated" => t!("trajectory.system_prompt_and_tools_updated"),
        "Tools Updated" => t!("trajectory.tools_updated"),
        _ => rec.text.clone().into(),
    }
}

/// 检查器头位置槽:SYSTEM 行显示记录标题(初始提示词在第一轮之前,
/// 无轮次位置可言,显示「[SYSTEM] 标题」);其余 = 轮次/步位置。
pub(super) fn inspector_header_location(r: &TrajectoryRecord) -> std::borrow::Cow<'static, str> {
    if r.kind == "system" {
        return record_title(r);
    }
    match (&r.turn, r.group.as_str()) {
        (Some(t), g) if g.starts_with("Step") => t!("trajectory.turn_at", t = t, at = g),
        (Some(t), _) => t!("trajectory.turn_message", t = t),
        _ => t!("trajectory.between_turns"),
    }
}

/// kind → 标签配色(前景 + 15% 同色底)
pub(super) fn kind_colors(kind: &str, cx: &App) -> (Rgba, Rgba) {
    let d = theme::is_dark(cx);
    match kind {
        // USER:business 蓝前景 + 蓝 15% 底
        "user" => (
            theme::brand(cx),
            mix(theme::brand(cx), theme::base(cx), 0.15),
        ),
        // ASSISTANT:解码紫前景 + 紫 15% 底
        "message" => (
            ASSISTANT_VIOLET(d),
            mix(ASSISTANT_VIOLET(d), theme::base(cx), 0.15),
        ),
        // TOOL:琥珀前景 + 琥珀 15% 底
        "tool" => (TOOL_AMBER(d), mix(TOOL_AMBER(d), theme::base(cx), 0.15)),
        // CONTEXT:success 主色混灰前景 + 绿 15% 底
        "context" => (
            mix(theme::success(cx), theme::caption(cx), 0.32),
            mix(theme::success(cx), theme::base(cx), 0.15),
        ),
        // DECISION:warn 前景 + warn 15% 底(建议面:读得到,不抢眼)
        "decision" => (
            theme::warning(cx),
            mix(theme::warning(cx), theme::base(cx), 0.15),
        ),
        // SYSTEM / COMPACTED:中性
        _ => (theme::label_2(cx), theme::dock(cx)),
    }
}

/// kind → 时间线轨道(Input/Model/Tools)
pub(super) fn lane_of(kind: &str) -> u8 {
    match kind {
        "system" | "user" | "context" => 0,
        "message" | "compacted" => 1,
        // 决策与工具同轨:守卫裁决就发生在调用执行那一刻
        _ => 2,
    }
}

/// 工具行文本拆分:text = "{name} {args_json}" → (name, args)
pub(super) fn split_tool_text(text: &str) -> (&str, &str) {
    match text.split_once(' ') {
        Some((name, args)) => (name, args),
        None => (text, ""),
    }
}

// ── 格式化 ────────────────────────────────────────────────────

/// 千分位整数
pub(super) fn thousands(n: i64) -> String {
    let neg = n < 0;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if neg { format!("-{out}") } else { out }
}

/// 毫秒时长(千分位 ms)
pub(super) fn fmt_ms(ms: i64) -> String {
    if ms <= 0 {
        "—".into()
    } else {
        format!("{} ms", thousands(ms))
    }
}

/// token 数千分位
pub(super) fn fmt_tok(v: u64) -> String {
    thousands(v as i64)
}

/// epoch ms → 本地日期时间(Started 值格式:2026-08-18 22:59:59.493)
pub(super) fn fmt_clock(ms: i64) -> String {
    if ms <= 0 {
        return "—".into();
    }
    use chrono::TimeZone;
    chrono::Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S%.3f").to_string())
        .unwrap_or_else(|| "—".into())
}

/// Timing source 行值(有会话时间戳数据 = Session timestamps,
/// 否则 Not available)
pub(super) fn timing_source(available: bool) -> String {
    if available {
        t!("trajectory.timing_session").into()
    } else {
        t!("trajectory.timing_na").into()
    }
}
