//! liuma-app:会话装配层。
//!
//! 把「一个会话如何被组装」从 `liuma` 二进制下沉为库(为未来的替代
//! 前端——web 网关等——预留库形态):配置合并
//! (CLI > liuma.toml > 默认)、prompt 组装(AGENTS.md/preset/plan 态)、
//! transport 构建、preset 驱动的工具组装、`Session`(turn 驱动 +
//! 会话级事件)。错误用 anyhow:本 crate 属装配层(代码规范:
//! 二进制/装配层用 anyhow)。
//!
//! 架构不变量在此延续:闸门与 engine 共享同一日志(不变式比对的
//! 期望侧);prompt 的 plan 态每 turn 自日志重建(重放一致);
//! 事件先落日志再触发渲染回调(记录 ⟺ 显示)。

#![deny(missing_docs)]

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tracing::warn;

use anyhow::{Context, Result};
use liuma_agent_loop::{
    CancelToken, ContextSection, LoopEngine, RequestHeader, SteerInput, ToolPort, ToolSet,
    TurnInputs, TurnOutcome,
};
use liuma_host::{JsonlBackend, LiumaConfig, MountSpec, PresetManifest};
use liuma_llm::{HttpTransport, ProviderConfig};
use liuma_session::{EventEnvelope, EventLog};
use serde_json::Value;

pub mod mount;
use mount::assemble;

/// 决策模型场景开关(合并后;默认关)。
///
/// `enforce` 仅对 guard/context/fold 有意义(显式配置才开);
/// approvals/stop 恒 advisory,合并时该位恒 false。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DecisionScenario {
    /// 场景开关(总开关也要开)
    pub enabled: bool,
    /// enforce 模式(自动动作;默认 shadow 只记录)
    pub enforce: bool,
    /// 高置信线覆盖(None = liuma-decision thresholds 内置默认)
    pub high: Option<f64>,
    /// 低置信下限覆盖(None = 内置默认)
    pub low: Option<f64>,
}

/// 决策模型装配设置(唯一配置面 = 设置文件 decision 区;厂商中立:
/// base_url/model/api_key 全可配,TypeSafe 官方与阿里百炼同协议)。
#[derive(Debug, Clone, PartialEq)]
pub struct DecisionSettings {
    /// 总开关(默认 false;不配置 = 功能不存在)
    pub enabled: bool,
    /// API key(明文直存,同 provider api_key 字段策略)
    pub api_key: Option<String>,
    /// 服务地址(endpoint = base_url + /v1/systemone)
    pub base_url: String,
    /// 模型名(jev-latest / decision-model-preview)
    pub model: String,
    /// 每次询问硬截止毫秒(含重试等待)
    pub timeout_ms: u64,
    /// 场景1:审批评审员
    pub approvals: DecisionScenario,
    /// 场景2:Stop 哨兵
    pub stop: DecisionScenario,
    /// 场景3:工具守卫
    pub guard: DecisionScenario,
    /// 场景4:上下文裁判
    pub context: DecisionScenario,
    /// 场景5:折叠价值裁定(摘要前裁定哪些旧输出不值得带进 checkpoint)
    pub fold: DecisionScenario,
}

impl Default for DecisionSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            api_key: None,
            base_url: "https://api.typesafe.ai".into(),
            model: "jev-latest".into(),
            timeout_ms: liuma_decision::thresholds::DEFAULT_TIMEOUT_MS,
            approvals: DecisionScenario::default(),
            stop: DecisionScenario::default(),
            guard: DecisionScenario::default(),
            context: DecisionScenario::default(),
            fold: DecisionScenario::default(),
        }
    }
}

/// 决策模型设置条目(设置文件/设置页形态;扁平开关,阈值走代码内置
/// 默认)。决策模型是账号级/偏好级配置,**唯一配置面是设置文件**
/// (`~/.liuma/settings.yaml` 的 `decision` 键,设置页读写)——不走
/// 工作区 liuma.toml(端点与 key 与工作区无关,双配置面徒生歧义)。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DecisionEntry {
    /// 总开关
    pub enabled: bool,
    /// API key(明文直存,同 provider api_key 字段策略;设置页录入即写此处)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// 服务地址(TypeSafe 官方 / 百炼 compatible-mode / 本地兼容实现)
    pub base_url: String,
    /// 模型名(jev-latest / decision-model-preview)
    pub model: String,
    /// 每次询问硬截止毫秒
    pub timeout_ms: u64,
    /// 场景开关:审批评审员
    pub approvals: bool,
    /// Stop 哨兵开关
    pub stop: bool,
    /// 工具守卫开关
    pub guard: bool,
    /// 上下文裁判开关
    pub context: bool,
    /// 工具守卫 enforce(默认 shadow 只记录)
    pub guard_enforce: bool,
    /// 上下文裁判 enforce(默认 shadow 只记录)
    pub context_enforce: bool,
    /// 场景开关:折叠价值裁定
    pub fold: bool,
    /// 折叠价值裁定 enforce(默认 shadow 只记录)
    pub fold_enforce: bool,
    /// 工具守卫拦截置信下限(None = thresholds::GUARD_ENFORCE_CONFIDENCE;
    /// choice=block 且 confidence ≥ 此值才 Deny)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_high: Option<f64>,
    /// 上下文裁判修剪线(None = PRUNE_NO_VALUE_PROBABILITY;
    /// no_value ≥ 此值才修剪)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_high: Option<f64>,
    /// 折叠裁掉线(None = FOLD_DROP_PROBABILITY;**反向极性**:价值
    /// noul ≤ 此值才裁掉,与 guard/context 的高置信线方向相反——配置面
    /// 统一「每场景一个阈值」,极性由消费点与设置页文案承担)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fold_high: Option<f64>,
}

impl Default for DecisionEntry {
    fn default() -> Self {
        Self {
            enabled: false,
            api_key: None,
            base_url: "https://api.typesafe.ai".into(),
            model: "jev-latest".into(),
            timeout_ms: liuma_decision::thresholds::DEFAULT_TIMEOUT_MS,
            approvals: false,
            stop: false,
            guard: false,
            context: false,
            guard_enforce: false,
            context_enforce: false,
            fold: false,
            fold_enforce: false,
            guard_high: None,
            context_high: None,
            fold_high: None,
        }
    }
}

impl DecisionEntry {
    /// 转装配层设置(enforce 位仅 guard/context/fold 有意义)
    pub fn to_settings(&self) -> DecisionSettings {
        let scenario = |enabled: bool, enforce: bool, high: Option<f64>| DecisionScenario {
            enabled,
            enforce,
            // 手改文件塞进来的非有限/越界值收敛到无害区间:NaN/∞ → 内置
            // 默认,越界 → clamp 进 [0,1](fail-open 不拒载——拒载会让
            // 整个决策面静默消失,比一根错线更糟)
            high: high.filter(|v| v.is_finite()).map(|v| v.clamp(0.0, 1.0)),
            low: None,
        };
        DecisionSettings {
            enabled: self.enabled,
            api_key: self.api_key.clone(),
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            timeout_ms: self.timeout_ms,
            approvals: scenario(self.approvals, false, None),
            stop: scenario(self.stop, false, None),
            guard: scenario(self.guard, self.guard_enforce, self.guard_high),
            context: scenario(self.context, self.context_enforce, self.context_high),
            fold: scenario(self.fold, self.fold_enforce, self.fold_high),
        }
    }
}

pub use liuma_decision::DecisionPort;

/// 决策模型挂载面(端口 + 模型名;decide 工具装配物料,presets 行命中
/// 且 entry.enabled 才有)
pub struct DecisionMount {
    /// 决策端口(查询/审计共用)
    pub port: Arc<dyn DecisionPort>,
    /// 模型名(请求 model 字段与审计记录)
    pub model: String,
}

/// 用户设置文件路径(`LIUMA_HOME|~/.liuma` + settings.yaml;与
/// liuma-core 的会话根约定同源,该处解析为本函数的复制品——两 crate
/// 无依赖边)
pub fn default_settings_path() -> std::path::PathBuf {
    let root = std::env::var_os("LIUMA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .unwrap_or_default();
            std::path::PathBuf::from(home).join(".liuma")
        });
    root.join("settings.yaml")
}

/// 从用户设置文件读决策条目(文件缺失/解析失败/键缺席 = 全默认关;
/// 决策是旁路面,任何读取失败都不值得拒启)。
pub fn load_decision_entry(path: &Path) -> DecisionEntry {
    #[derive(serde::Deserialize)]
    struct Slice {
        #[serde(default)]
        decision: DecisionEntry,
    }
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| yaml_serde::from_str::<Slice>(&text).ok())
        .map(|s| s.decision)
        .unwrap_or_default()
}

/// 决策端口装配:设置文件 decision 区 enabled 时构建 System One 客户端;
/// 关闭 / 构建失败 = `None`(mount 层「port 缺 = 组件跳过」,与
/// session_query/ask_user_question 同先例;消费方按 fail-open 消费)
pub fn build_decision_port(decision: &DecisionSettings) -> Option<Arc<dyn DecisionPort>> {
    if !decision.enabled {
        return None;
    }
    liuma_decision::SystemOneClient::new(
        &decision.base_url,
        decision.api_key.clone(),
        decision.timeout_ms,
    )
    .ok()
    .map(|client| Arc::new(client) as Arc<dyn DecisionPort>)
}

/// 仅落档的 receipt 汇:**没有直播下游**的装配面专用(当前只有
/// headless CLI——它没有轨迹面板,也没有帧通道)。
///
/// 有直播下游的装配面(宿主 [`crate::…`] 那条路)**必须**用宿主事件汇:
/// 那里的 receipt 还要推轨迹增量,用本汇会让带外事件对轨迹永久不可见
/// (追平按 seq 缺口扫,而水位会被随后的引擎事件跨过去)。用错不报错,
/// 只是轨迹里静默少几行——故此处写明适用面。
pub fn log_only_receipt_sink(log: &Arc<Mutex<EventLog>>) -> liuma_decision::scenarios::ReceiptSink {
    let log = Arc::clone(log);
    Arc::new(move |ty: &str, data: Value| {
        // 锁内 append 定 seq(持久化归日志 durability sink 单写权威);
        // 落档失败容忍(决策属旁路面,非阻断)。恢复式取锁:中毒也取回
        // 原值落档(此前 if let Ok 在中毒时把决策事件静默丢弃)
        let mut l = log.lock().unwrap_or_else(|p| p.into_inner());
        let _ = l.append(EventEnvelope::new(ty, now_ms(), data));
    })
}

/// 决策场景钩子(哨兵 + 守卫;各自场景开关门控;审批评审员走
/// ApprovalPort 旁路,不在此处)。
///
/// receipt 落档口由**调用方注入**(宿主事件汇 `hook_event_sink`):落档
/// 之外还要推轨迹增量,故不能在此自造一个只顾 `append` 的闭包——带外
/// 事件若只落档不推增量,轨迹永远看不见它们(见宿主侧该函数的说明)。
///
/// 空 vec = 无场景开启/未装配(调用方不挂 hook,引擎直通)。
pub fn decision_hook_ports(
    port: &Arc<dyn DecisionPort>,
    settings: &DecisionSettings,
    log: &Arc<Mutex<EventLog>>,
    sink: liuma_decision::scenarios::ReceiptSink,
) -> Vec<Arc<dyn liuma_agent_loop::hooks::HookPortObj>> {
    use liuma_agent_loop::hooks::HookPortObj;
    let mut hooks: Vec<Arc<dyn HookPortObj>> = Vec::new();
    if settings.stop.enabled {
        hooks.push(Arc::new(
            liuma_decision::scenarios::stop::StopSentinel::new(
                Arc::clone(port),
                settings.model.clone(),
                Arc::clone(log),
                Arc::clone(&sink),
            ),
        ));
    }
    if settings.guard.enabled {
        hooks.push(Arc::new(liuma_decision::scenarios::guard::ToolGuard::new(
            Arc::clone(port),
            settings.model.clone(),
            Arc::clone(log),
            sink,
            settings.guard.enforce,
            settings
                .guard
                .high
                .unwrap_or(liuma_decision::thresholds::GUARD_ENFORCE_CONFIDENCE),
        )));
    }
    hooks
}

/// 决策场景钩子合成单槽([`HookChain`]:最严格者胜);无场景 = `None`
/// (引擎直通,零开销)
pub fn decision_hook_port(
    port: &Arc<dyn DecisionPort>,
    settings: &DecisionSettings,
    log: &Arc<Mutex<EventLog>>,
    sink: liuma_decision::scenarios::ReceiptSink,
) -> Option<Arc<dyn liuma_agent_loop::hooks::HookPortObj>> {
    let hooks = decision_hook_ports(port, settings, log, sink);
    if hooks.is_empty() {
        None
    } else {
        Some(Arc::new(liuma_agent_loop::hooks::HookChain::new(hooks)))
    }
}

/// 折叠价值裁定器装配(`fold` 场景开关门控;关闭 = `None`,引擎折叠
/// 照常、零开销)。
///
/// receipt 落档口由**调用方注入**(宿主事件汇):与 [`decision_hook_port`]
/// 同款理由——只落档不推轨迹增量的 receipt 对直播轨迹永久不可见。
pub fn build_fold_judge(
    port: &Arc<dyn DecisionPort>,
    settings: &DecisionSettings,
    log: &Arc<Mutex<EventLog>>,
    sink: liuma_decision::scenarios::ReceiptSink,
) -> Option<Arc<dyn liuma_agent_loop::value_judge::ValueJudge>> {
    if !settings.fold.enabled {
        return None;
    }
    Some(Arc::new(liuma_decision::scenarios::fold::FoldJudge::new(
        Arc::clone(port),
        settings.model.clone(),
        Arc::clone(log),
        sink,
        settings.fold.enforce,
        settings
            .fold
            .high
            .unwrap_or(liuma_decision::thresholds::FOLD_DROP_PROBABILITY),
    )) as Arc<dyn liuma_agent_loop::value_judge::ValueJudge>)
}

/// 毫秒 Unix 时间戳(会话事件信封用;与 liuma-core 同式)
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 配置合并的调用方原始输入(全部可缺省;与 clap 解耦,嵌入方同样可构造)
#[derive(Debug, Clone, Default)]
pub struct ResolveArgs {
    /// 模型标识
    pub model: Option<String>,
    /// provider base URL
    pub base_url: Option<String>,
    /// 会话日志路径
    pub session: Option<String>,
    /// 工作目录(可写根/工具 cwd)
    pub workspace: Option<String>,
    /// provider 方言
    pub dialect: Option<String>,
    /// 能力 preset 标识
    pub preset: Option<String>,
    /// 推理等级(low / high / max;缺省 = provider 默认)
    pub reasoning_effort: Option<String>,
    /// 可选模型清单(模型选择菜单;缺省 = 内置默认)
    pub models: Option<Vec<String>>,
    /// 厂商托管工具启用清单(provider 条目;缺省 = 不启用)
    pub hosted_tools: Option<Vec<String>>,
}

/// 合并后的装配参数(CLI > liuma.toml > 默认)
#[derive(Debug, Clone)]
pub struct Resolved {
    /// 模型标识
    pub model: String,
    /// provider base URL
    pub base_url: String,
    /// 会话日志路径(追加式 JSONL)
    pub session: String,
    /// 工作目录
    pub workspace: std::path::PathBuf,
    /// provider 方言
    pub dialect: String,
    /// 推理等级(low / high / max;None = provider 默认)
    pub reasoning_effort: Option<String>,
    /// 可选模型清单(配置覆盖;None = 内置默认)
    pub models: Option<Vec<String>>,
    /// 上下文窗口 token 数(liuma.toml `context_window`;缺省 = 内置默认
    /// 1M)。消费方:引擎压缩阈值/保留尾与 stats context meter。
    pub context_window: u64,
    /// 能力 preset(k8s 形态 YAML manifest:组件装配清单)
    pub preset: PresetManifest,
    /// 厂商托管工具启用清单(空 = 不启用;装配时按方言声明表 ∧ 模型
    /// 门控解析,命中才注入 header.tools)
    pub hosted_tools: Vec<String>,
}

impl Resolved {
    /// 配置合并:CLI 参数 > 配置文件 > 内置默认;preset 加载失败即拒绝
    pub fn resolve(args: ResolveArgs, config_path: &Path) -> Result<Self> {
        let cfg = LiumaConfig::load(config_path)?;
        let workspace = args
            .workspace
            .clone()
            .map(std::path::PathBuf::from)
            .or_else(|| cfg.workspace.clone().map(std::path::PathBuf::from))
            .unwrap_or_else(|| {
                std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
            });
        // 根目录不可为工作区(进程 cwd 在 Finder/Dock/盘根启动时为根,
        // 根作工作区 = 全盘可写沙箱)。与 liuma-core 的
        // sanitize_workspace_root 同源——两 crate 无依赖边
        let workspace = if workspace.parent().is_none() {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from("."));
            warn!("workspace 根目录不可用作工作区,回落 {}", home.display());
            home
        } else {
            workspace
        };
        let preset_id = args
            .preset
            .clone()
            .or(cfg.preset)
            .unwrap_or_else(|| "standard".into());
        let preset =
            PresetManifest::load(&workspace, &preset_id).map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(Self {
            model: args
                .model
                .clone()
                .or(cfg.model)
                .unwrap_or_else(|| "deepseek-flash".into()),
            base_url: args
                .base_url
                .clone()
                .or(cfg.base_url)
                .unwrap_or_else(|| "https://api.deepseek.com/anthropic".into()),
            session: args
                .session
                .clone()
                .or(cfg.session)
                .unwrap_or_else(|| "liuma-session.jsonl".into()),
            dialect: args
                .dialect
                .clone()
                .or(cfg.dialect)
                // 未配置 dialect 时默认 anthropic 系(2026-10-02 拍板):
                // anthropic-messages 已成 agent 生态通用方言(DeepSeek/GLM/
                // Kimi/百炼等皆提供 /anthropic 端点,智谱订阅面仅此形态;
                // 见 docs/plans/dialect-first-class.md「兼容性重查」)
                .unwrap_or_else(|| "anthropic-messages".into()),
            reasoning_effort: args.reasoning_effort.clone().or(cfg.reasoning_effort),
            models: cfg.models.clone(),
            context_window: cfg
                .context_window
                .filter(|w| *w > 0)
                .unwrap_or(liuma_compaction::DEFAULT_CONTEXT_WINDOW),
            workspace,
            preset,
            hosted_tools: args.hosted_tools.unwrap_or_default(),
        })
    }

    /// API key:CLI 参数 > DEEPSEEK_API_KEY 环境变量。
    ///
    /// 只读取 DEEPSEEK_API_KEY 一项,不回显。本地 provider 密钥
    /// 存设置文件(provider `api_key`),不依赖进程环境。
    pub fn resolve_api_key(cli_key: Option<String>) -> Result<String> {
        cli_key
            .or_else(|| std::env::var("DEEPSEEK_API_KEY").ok())
            .ok_or_else(|| anyhow::anyhow!("需要 --api-key 或环境变量 DEEPSEEK_API_KEY"))
    }
}

/// 行为宪章段(harness 固有,不随 persona):沟通(结果先行/如实汇报)、
/// 做事(全量交付/不加戏)、行动(可逆优先/越界先问/拒绝即终局)。
/// 段文本与结构层语义互证:如实汇报呼应「模型可见 ⟺ 已记录」不变式,
/// 拒绝即终局呼应审批门的 decided 语义。英文行文(与 identity 同语言,
/// prompt 内不混语言)。
const CONDUCT_SECTION: &str = "\
Communicating with the user: assume the user cannot see tool calls or thinking — only your text \
output. Before the first tool call of a turn, say in one sentence what you are about to do. While \
working, give short updates when you find something load-bearing, change direction, or hit a \
blocker; brief is good, silent is not. Lead with the outcome: the first sentence of your final \
answer states what happened or what you found, and a completed task gets a one-to-two sentence \
summary — what changed and what is next. Match the response to the question: a simple question \
gets a direct answer, not headers and sections.

Report what actually happened, not what you intended. Saying done, fixed, or verified must rest \
on output you observed in this session, not on what a step should have produced. If a step \
failed, was skipped, or you did not check, say so in the first sentence.

Doing the work: interpret ambiguity the way a careful colleague would — make routine judgment \
calls yourself and reserve questions for choices that change what gets built. When you have \
enough information to act, act; give a recommendation, not an exhaustive survey of options. \
Deliver the full requested scope: if part of it is blocked, finish the rest and state plainly \
what is missing. Do not add features, refactor, or introduce abstractions beyond what the task \
requires, and do not add error handling for scenarios that cannot happen — validate at \
boundaries only. Write code that reads like the surrounding code: match its comment density, \
naming, and idiom.

Acting with care: prefer reversible steps. Editing files and running tests in the workspace is \
yours to do freely; for actions that are hard to reverse or reach outside it — pushing, \
publishing, sending messages, deleting branches — confirm with the user first, and approval in \
one context does not extend to the next. When a tool call is denied — by the user or a \
permission gate — treat that as final: do not retry the same call; adjust the approach instead.";

/// prompt 组装的静态部分(会话期不变;模式/计划态每 turn 从日志读)
#[derive(Debug, Clone)]
pub struct PromptParts {
    /// 身份段(preset 可覆盖)
    pub identity: String,
    /// 行为宪章段(harness 固有,见 [`CONDUCT_SECTION`])
    pub conduct: String,
    /// 环境段
    pub env_info: String,
    /// preset 追加段
    pub append: Option<String>,
    /// @file 引用提示(@ 前缀文件用 read 工具读)
    pub file_reference_hint: Option<String>,
    /// 在场工具的使用指南节(tool:<name> section 语义;装配期收集)
    pub tool_sections: Vec<String>,
    /// 模型标识
    pub model: String,
    /// 推理等级(low / high / max;None = provider 默认)
    pub reasoning_effort: Option<String>,
}

/// 组装 prompt 静态部分(AGENTS.md 查找在此发生——宿主侧 IO)。
/// 身份两句式(harness:identity + preset persona 两节):harness 句
/// 恒在;persona 行 config 的 identity 经 {{model}}/{{cwd}} 插值后追加
/// (persona 文本即插值模板;无 persona 行 = 只有 harness 句)。
/// 工具指南节由装配注册表收集(在场组件的 prompt 节,tool:<name> 语义);
/// 条件节(subagent 后台节 / jobs 通知节)按 `conditions` 挂,对应接口
/// 承诺成立时才有(见 mount::tool_prompt_sections_with)。
pub fn prompt_parts(resolved: &Resolved, conditions: mount::PromptConditions) -> PromptParts {
    let persona = resolved
        .preset
        .mount("persona")
        .map(MountSpec::config_object);
    let interpolate = |text: &str| {
        text.replace("{{model}}", &resolved.model)
            .replace("{{cwd}}", &resolved.workspace.display().to_string())
    };
    let mut identity = "You are an AI agent powered by liuma.".to_string();
    if let Some(text) = persona
        .as_ref()
        .and_then(|c| c["identity"].as_str())
        .filter(|s| !s.is_empty())
    {
        identity.push_str("\n\n");
        identity.push_str(&interpolate(text));
    }
    PromptParts {
        identity,
        conduct: CONDUCT_SECTION.into(),
        // 如实陈述边界:可写根 = 工作区 + 平台暂存区(见
        // `SandboxPolicy::writable_roots`)——工作区不是唯一的可写根,
        // 编译类工具在暂存区落中间产物不会被拦
        env_info: format!(
            "cwd={}\nsandbox: writable = the workspace plus the platform temp area; \
             everything else is read-only\n\
             git: when the directory is a git repository, inspect history/branches/status \
             with the {} tool (git log --oneline -n 20 / git branch -a / git status --short); \
             do not read files under .git directly",
            resolved.workspace.display(),
            liuma_sandbox::shell::tool_name()
        ),
        append: persona
            .as_ref()
            .and_then(|c| c["append"].as_str())
            .filter(|s| !s.is_empty())
            .map(interpolate),
        // @file 引用提示(恒注入;standard preset 有 read 工具)
        file_reference_hint: Some(
            "Paths prefixed with @ are files explicitly referenced by the user. \
Use the read tool when their contents are needed; do not claim to have inspected a file before reading it."
                .into(),
        ),
        tool_sections: mount::tool_prompt_sections_with(&resolved.preset, conditions)
            .into_iter()
            .map(String::from)
            .collect(),
        model: resolved.model.clone(),
        reasoning_effort: resolved.reasoning_effort.clone(),
    }
}

/// 组装请求 header(每 turn 重建:plan 态来自共享日志)。
/// plan 段(active-plan/plan-mode)由 liuma-plan 折叠日志产出,此层不解析。
pub fn build_header(parts: &PromptParts, log: &EventLog) -> RequestHeader {
    let sections = liuma_plan::header_sections(log);
    // AGENTS.md 不进 system prompt:4a 完整溯源模型下,它作为 user/message
    // + source.kind=agent-instructions 注入模型可见消息流(attach 基线 +
    // driver_loop 每步重扫,见 registry)。
    let ctx = liuma_prompt::AssembleContext {
        identity: parts.identity.clone(),
        conduct: parts.conduct.clone(),
        env_info: parts.env_info.clone(),
        active_plan_section: sections.active,
        append: parts.append.clone(),
        file_reference: parts.file_reference_hint.clone(),
        tool_sections: parts.tool_sections.clone(),
        plan_mode_section: sections.mode,
    };
    RequestHeader {
        model: parts.model.clone(),
        system: liuma_prompt::assemble(&ctx),
        temperature: 0.0,
        reasoning_effort: parts.reasoning_effort.clone(),
        tools: Vec::new(), // engine 在每个 turn 从 ToolPort::specs 注入
    }
}

/// 空共享日志(闸门/engine 的共享视图起点)
pub fn fresh_log() -> Arc<Mutex<EventLog>> {
    Arc::new(Mutex::new(EventLog::new()))
}

/// 墙钟(ms;组件内禁止直读时钟,时钟在此层注入)
pub fn wall_clock() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 构建 HTTP 传输(未包闸门;子代理/工作流各持一份)。
/// `attachments` = 图片附件字节来源(请求期 data URL 组装;None = 无来源)
pub fn build_raw_transport(
    resolved: &Resolved,
    api_key: &str,
    attachments: Option<Arc<dyn liuma_llm::AttachmentSource>>,
) -> Result<HttpTransport> {
    let adapter = liuma_llm::adapter_by_name(&resolved.dialect)
        .ok_or_else(|| anyhow::anyhow!("未知 provider 方言:{}", resolved.dialect))?;
    let mut transport = HttpTransport::with_adapter(
        ProviderConfig {
            base_url: resolved.base_url.clone(),
            api_key: api_key.to_string(),
        },
        adapter,
    )
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    if let Some(source) = attachments {
        transport = transport.with_attachments(source);
    }
    Ok(transport)
}

/// preset 驱动的工具组装(薄壳:装配逻辑在 [`mount`] 的在树组件注册表)。
/// 每行 mount 装载一个组件——在树注册名或 wasm 工具组件路径;
/// `permission` 为访问模式:read-only(只读沙箱/文件拒写)/
/// workspace-write(默认:可写根 = workspace)/ full-access(bash 全盘可写)。
/// `mode_source` 在场时工具执行时实时解析权限(会话内动态切换),静态
/// `permission` 仅作缺省兜底。需要为子代理/工作流构建独立传输,故要求 api_key
#[allow(clippy::too_many_arguments)]
pub fn build_tools(
    resolved: &Resolved,
    api_key: &str,
    log: &Arc<Mutex<EventLog>>,
    cancel: &CancelToken,
    pty: bool,
    permission: &str,
    mode_source: Option<liuma_tools::ModeSource>,
    approval_port: Option<Arc<dyn liuma_tools::ApprovalPort>>,
    query_port: Option<Arc<dyn liuma_tools::session_query::SessionQueryPort>>,
    ask_port: Option<Arc<dyn liuma_tools::AskQuestionPort>>,
    decision: Option<DecisionMount>,
    plan_review_port: Option<Arc<dyn liuma_plan::PlanReviewPort>>,
    session_factory: Option<Arc<dyn liuma_tools::subagent::SessionFactory>>,
    notify_port: Option<Arc<dyn liuma_tools::subagent::SettlementNotificationPort>>,
    addressing_port: Option<Arc<dyn liuma_tools::AddressingPort>>,
    current_session: Option<&str>,
    subagent_bridge: Option<Arc<liuma_tools::subagent::SubagentBridge>>,
    // 宿主侧追加工具(MCP server 桥等;与 preset 装配的工具同池,重名 fail-fast)
    mut extra_tools: Vec<Box<dyn liuma_agent_loop::tools::ToolPortObj>>,
) -> Result<ToolSet> {
    let mut tools = assemble(
        resolved,
        api_key,
        log,
        cancel,
        pty,
        permission,
        mode_source,
        approval_port,
        query_port,
        ask_port,
        decision,
        plan_review_port,
        session_factory,
        notify_port,
        addressing_port,
        current_session,
        subagent_bridge,
    )?;
    tools.append(&mut extra_tools);
    tools.append(&mut hosted_tool_ports(resolved));
    ToolSet::new(tools).map_err(|e| anyhow::anyhow!("{e}"))
}

/// 厂商托管工具条目(服务端执行,非客户端工具):仅贡献 specs——
/// header.tools 的 `{"type":"web_search",…}` 条目,由 liuma-llm 按方言
/// 译 wire 形态。解析规则 = 方言声明表 ∧ 模型门控(两侧相与):
/// 模型不在门控内**静默不注入**(能力不存在是事实而非错误,header 每
/// turn 重建重解析);请求前 fail-fast 保留在 liuma-llm engine,兜住
/// 绕过装配面的手写脏条目。
fn hosted_tool_ports(resolved: &Resolved) -> Vec<Box<dyn liuma_agent_loop::tools::ToolPortObj>> {
    if resolved.hosted_tools.is_empty() {
        return Vec::new();
    }
    let Some(adapter) = liuma_llm::adapter_by_name(&resolved.dialect) else {
        return Vec::new();
    };
    let mut ports = Vec::new();
    for kind in &resolved.hosted_tools {
        if adapter.hosted_tool(kind, &resolved.model).is_some() {
            ports.push(Box::new(HostedToolSpecs {
                entry: serde_json::json!({ "type": kind, "name": kind }),
            })
                as Box<dyn liuma_agent_loop::tools::ToolPortObj>);
        }
    }
    ports
}

/// specs-only 的 hosted 工具端口(不可执行:服务端执行面,模型发不出
/// 对它的调用请求,即使发出也会被引擎工具面拒绝——名字不匹配任何
/// function 工具)
struct HostedToolSpecs {
    entry: Value,
}

impl liuma_agent_loop::tools::ToolPortObj for HostedToolSpecs {
    fn specs(&self) -> Vec<Value> {
        vec![self.entry.clone()]
    }
    fn execute<'a>(
        &'a mut self,
        _call: &'a liuma_agent_loop::ToolCallRequest,
    ) -> std::pin::Pin<Box<dyn Future<Output = liuma_agent_loop::ToolOutput> + Send + 'a>> {
        Box::pin(async {
            liuma_agent_loop::ToolOutput {
                output: "hosted 工具由 provider 服务端执行,不可本地调用".into(),
                success: false,
                view: None,
                images: Vec::new(),
            }
        })
    }
}

/// 会话装配:engine + 闸门 + 工具 + 持久化,跨 turn 保留(REPL/GUI 的
/// 多轮历史全部来自日志派生——engine 的唯一状态就是日志 + phase)
pub struct Session<T, TOOLS> {
    engine: LoopEngine,
    gate: T,
    tools: TOOLS,
    session_path: String,
    parts: PromptParts,
    cancel: CancelToken,
}

impl<T: Send, TOOLS> Session<T, TOOLS> {
    /// 以共享日志视图构建(闸门与 engine 必须共享同一日志——不变式比对
    /// 的期望侧;调用方经 `gate.log()` 取得)
    pub fn new(
        parts: PromptParts,
        gate: T,
        log: Arc<Mutex<EventLog>>,
        tools: TOOLS,
        backend: JsonlBackend,
        session_path: String,
        cancel: CancelToken,
    ) -> Self {
        // 持久化汇 = 日志锁内定 seq 即写盘(单写权威)。替换语义:attach
        // 已装配过的场景重复装配为等价闭包;engine sink 一律不再手动
        // backend.append(双写)
        let sink_backend = backend.clone();
        // 恢复式取锁:中毒也取回原值(此前 if let Ok 在中毒时不装持久化
        // 汇——此后所有事件都不落盘;header 则退回空日志兜底)。两段各自
        // 成块:下方还要再取同一把锁,守卫不跨段
        {
            let mut l = log.lock().unwrap_or_else(|p| p.into_inner());
            l.set_durability_sink(Box::new(move |ev| {
                sink_backend.append(ev).map_err(|e| e.to_string())
            }));
        }
        let header = {
            let l = log.lock().unwrap_or_else(|p| p.into_inner());
            build_header(&parts, &l)
        };
        Self {
            engine: {
                let mut e = LoopEngine::new(header, log);
                // 每 step 重建 header:turn 中途落档的
                // 状态事件(计划批准切 standard)立即生效于下一步提示词段。
                // 状态面(prompt 段)来自日志,工具面由引擎重注
                e.set_header_rebuilder(header_rebuilder(parts.clone()));
                e.set_cancel(cancel.clone());
                e
            },
            parts,
            // 令牌与工具共享:engine 安全点与工具执行中的 select 同源
            gate,
            tools,
            session_path,
            cancel,
        }
    }

    /// 会话级软取消令牌(REPL Ctrl-C / GUI 取消按钮同源;每 turn 复位)
    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    /// 装配运行中 turn 的中途输入缓冲(steer;web 宿主 worker 创建并共享,
    /// 引擎在 step 边界认领——队列瞬态的唯一活体入口)
    pub fn set_steer_buf(&mut self, buf: Arc<Mutex<VecDeque<SteerInput>>>) {
        self.engine.set_steer_buf(buf);
    }

    /// 设置下一 turn 输入的来源染色(结算通知;转发引擎,认领时由
    /// 驱动设置、落档真实用户消息时消费)
    pub fn set_input_source(&mut self, source: Option<Value>) {
        self.engine.set_input_source(source);
    }

    /// 装配会话级 runtime-context 渲染回调(由上层(如 liuma-core driver)注入;
    /// 每步调它拿当前渲染的 `(current 文本, sections)`,交引擎投影去重后落档为
    /// 注入 user/message)。未设置 = 本会话无 runtime-context 注入。
    pub fn set_context_provider(
        &mut self,
        provider: Box<dyn Fn() -> Option<(String, Vec<ContextSection>)> + Send + Sync>,
    ) {
        self.engine.set_context_provider(provider);
    }

    /// 装配 workspace 指令(AGENTS.md)每步重扫回调(上层 driver 注入)。
    pub fn set_instructions_provider(&mut self, provider: liuma_agent_loop::InstructionsProvider) {
        self.engine.set_instructions_provider(provider);
    }

    /// 装配 skill 目录每步回调(liuma-skill SkillCatalogState;变化才 Some)。
    pub fn set_skill_catalog_provider(&mut self, provider: liuma_agent_loop::SkillCatalogProvider) {
        self.engine.set_skill_catalog_provider(provider);
    }

    /// 装配 `/name` 手势注入回调(liuma-skill gesture_payloads)。
    pub fn set_skill_gesture_provider(&mut self, provider: liuma_agent_loop::SkillGestureProvider) {
        self.engine.set_skill_gesture_provider(provider);
    }

    /// 挂 turn 边界工作区快照端口(宿主装配;git 状态对比,变更层兜底)
    pub fn set_turn_tail_snapshot(&mut self, port: Arc<dyn liuma_agent_loop::TurnTailSnapshotObj>) {
        self.engine.set_turn_tail_snapshot(port);
    }

    /// 注入会话生效路由(宿主在 attach/route 切换后调用;turn/start
    /// 事实层 + [model changed] 通告对比目标)
    pub fn set_turn_route(&mut self, route: Option<Value>) {
        self.engine.set_turn_route(route);
    }

    /// 挂 hooks 拦截点(宿主装配;liuma-hooks HookPortImpl;M4.2)。
    pub fn set_hook_port(&mut self, port: Arc<dyn liuma_agent_loop::hooks::HookPortObj>) {
        self.engine.set_hook_port(port);
    }

    /// 卸载 hooks 拦截点(热卸载)。
    pub fn clear_hook_port(&mut self) {
        self.engine.clear_hook_port();
    }

    /// 挂折叠价值裁定端口(None = 卸载;宿主装配,保存配置即生效)。
    /// 未挂 = 折叠不咨询决策模型(零开销直通)。
    pub fn set_value_judge_port(
        &mut self,
        port: Option<Arc<dyn liuma_agent_loop::value_judge::ValueJudge>>,
    ) {
        match port {
            Some(p) => self.engine.set_value_judge(p),
            None => self.engine.clear_value_judge(),
        }
    }

    /// 从既有日志恢复投影 retained(runtime 快照同源恢复;冷附着重开会话用)。
    pub fn restore_projection(&mut self) {
        self.engine.restore_projection();
    }

    /// 会话日志路径
    pub fn session_path(&self) -> &str {
        &self.session_path
    }

    /// 待批准计划:最近一条 plan/submitted 且其后无终局
    /// (approved/declined/cancelled)。折叠逻辑在 liuma-plan(单一语义源)。
    pub fn pending_plan(&self) -> Option<String> {
        let log = self.engine.log();
        // 恢复式取锁:中毒也取回原值(此前 .ok()? 把中毒当成「无待批计划」)
        let l = log.lock().unwrap_or_else(|p| p.into_inner());
        liuma_plan::pending_plan(&l)
    }

    /// 追加会话级事件(mode 切换/计划批准;经 engine 唯一写入口)。
    /// 返回落档 seq——回声广播按 seq 定向,避免「只翻最后一条」被并发
    /// append 插队丢帧(见 registry broadcast_event 注释)。
    /// plan 族载荷形状在此 chokepoint 校验(liuma-plan invariant)。
    pub fn session_event(&mut self, ty: &str, data: Value) -> Result<u64> {
        liuma_plan::invariant::validate_payload(ty, &data).map_err(|e| anyhow::anyhow!("{e}"))?;
        let Session { engine, .. } = self;
        let mut sink = |_ev: &EventEnvelope| {};
        let clock = wall_clock;
        engine
            .commit_session_event(ty, data, &clock, &mut sink)
            .map_err(|e| anyhow::anyhow!("{e}"))
    }
}

impl<T, TOOLS> Session<T, TOOLS>
where
    T: liuma_agent_loop::LlmTransport + liuma_agent_loop::Summarizer + Send,
    TOOLS: ToolPort + Send,
{
    /// 装配当前模型的上下文窗口(宿主解析 per-model 后注入):自动折叠
    /// 压力阈值/保留尾按窗口占比重算(见 `liuma_compaction`)。
    pub fn set_context_window(&mut self, window: u64) {
        self.engine.set_context_window(window);
    }

    /// 以日志中的 plan 态重建 header(模式切换/计划批准后生效)
    pub fn refresh_header(&mut self) {
        let header = {
            let log = self.engine.log();
            // 恢复式取锁:中毒也取回原值重建(此前 let-else 在中毒时直接
            // 返回,header 停留在旧态)
            let l = log.lock().unwrap_or_else(|p| p.into_inner());
            build_header(&self.parts, &l)
        };
        self.engine.set_header(header);
    }

    /// 驱动一个 turn:`on_event` 在每个事件落日志后同步触发
    /// (渲染源:记录优先——落日志 ⟺ 显示)。
    /// `input_id`:输入消息的持久 id(队列/steer 条目携带宿主预分配 id;
    /// None = 引擎生成 v7)。`images`:图片附件持久引用(准入在宿主
    /// prompt 侧完成)。
    pub async fn turn_with(
        &mut self,
        input: &str,
        input_id: Option<&str>,
        images: &[liuma_attachment::ImageAttachmentRef],
        files: &[liuma_attachment::FileAttachmentRef],
        contexts: &[Value],
        on_event: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> Result<TurnOutcome> {
        self.refresh_header(); // 模式/计划态自日志生效
        self.cancel.reset(); // 上一回合的取消不泄漏
        let Session {
            engine,
            gate,
            tools,
            ..
        } = self;
        let mut sink = |ev: &EventEnvelope| {
            on_event(ev);
        };
        let clock = wall_clock;
        let outcome = engine
            .run_turn(
                TurnInputs {
                    input,
                    input_id,
                    images,
                    files,
                    contexts,
                },
                gate,
                tools,
                &clock,
                &mut sink,
            )
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(outcome)
    }

    /// 驱动一个 turn(无渲染回调;无附件;无注入上下文)
    pub async fn turn(&mut self, input: &str) -> Result<TurnOutcome> {
        self.turn_with(input, None, &[], &[], &[], &mut |_| {})
            .await
    }

    /// 手动压缩(/compact;非 turn 维护任务)。
    /// 无压力阈值门槛,选段/摘要/落档与自动折叠同路径;失败上抛。
    /// 返回 `Some((seq, items, tokens))` = 落档的 compaction/summary
    /// 事件 seq 与压缩统计;`None` = 无可压缩历史。
    ///
    /// `on_event` = 渲染广播位(帧/轨迹增量/stats;与 turn 同款):
    /// 压缩期间引擎落的 `compaction/progress` 靠它实时到达桌面——
    /// 空闭包会让进度一个字节都发不出去(手动路径曾如此)。
    pub async fn compact_now(
        &mut self,
        on_event: &mut (dyn FnMut(&EventEnvelope) + Send),
    ) -> Result<Option<(u64, u64, u64)>> {
        self.refresh_header();
        let Session { engine, gate, .. } = self;
        // 持久化由装配点的 durability sink 独占(单写权威);此 sink 只是
        // 渲染广播位——再写一次盘会把同一 seq 落两行,重载即被连续性
        // 守卫拒收
        let clock = wall_clock;
        match engine.compact_now(gate, &clock, on_event).await {
            Ok(liuma_agent_loop::FoldOutcome::Folded { seq, items, tokens }) => {
                Ok(Some((seq, items, tokens)))
            }
            Ok(liuma_agent_loop::FoldOutcome::Skipped) => Ok(None),
            Err(e) => Err(anyhow::anyhow!("{e}")),
        }
    }
}

/// 网关 header 重建器:每 turn 前按日志态(plan 模式/活跃计划)重建 prompt
pub fn header_rebuilder(
    parts: PromptParts,
) -> Box<dyn Fn(&EventLog) -> RequestHeader + Send + Sync> {
    Box::new(move |log| build_header(&parts, log))
}

/// 上下文裁判(turn 间隙维护;P3):压力达标才出网,裁决先落档
/// (`decision/pruned`),效果在派生层策略④——日志本体不动。
///
/// 返回 `Some(n)` = 落档 n 条修剪;`None` = 未触发(未启用/压力不足/
/// 无候选/端口失败,fail-open 语义)。receipt 照落(decision 对)。
///
/// receipt 落档口由**调用方注入**(与 [`decision_hook_ports`] 同约定):
/// 直播装配面传宿主事件汇 `hook_event_sink`——那里的 receipt 还要推轨迹
/// 增量,自造一个只 `append` 的闭包会让带外事件对轨迹永久不可见;
/// 无直播下游的装配面(headless CLI)传 [`log_only_receipt_sink`]。
pub async fn judge_context(
    log: &Arc<Mutex<EventLog>>,
    port: &Arc<dyn DecisionPort>,
    settings: &DecisionSettings,
    context_window: u64,
    sink: &liuma_decision::scenarios::ReceiptSink,
) -> Result<Option<usize>> {
    use liuma_decision::scenarios::context as ctx;

    if !settings.context.enabled || context_window == 0 {
        return Ok(None);
    }
    // 锁卫兵不跨 await(作用域内收集;恢复式锁,后台 panic 不连坐)
    let events: Vec<EventEnvelope> = {
        let l = log.lock().unwrap_or_else(|p| p.into_inner());
        l.iter().collect()
    };
    // 压力判定:上次真实用量(缺席则派生字符估算)≥ 0.6 × 窗口
    let derived_chars = liuma_session::derive_visible_messages(events.iter())
        .to_string()
        .len() as u64;
    let pressure = liuma_compaction::measure_tokens(&events, derived_chars);
    if (pressure as f64) < liuma_decision::thresholds::PRUNE_TRIGGER_RATIO * context_window as f64 {
        return Ok(None);
    }
    // 保留尾边界:自尾向前累计可见消息字符,超出保留预算(0.16×窗口
    // tokens × chars/token)即停——保留尾内模型正在用的上下文不动。
    // 全量可见内容都在保留预算内(日志尚小)⇒ 不裁,直接返回。
    let retain_budget = (liuma_compaction::retain_tokens(context_window)
        .saturating_mul(liuma_compaction::CHARS_PER_TOKEN)) as usize;
    let visible_len = |ev: &EventEnvelope| -> usize {
        match ev.r#type.as_str() {
            "user/message" | "assistant/message" => {
                ev.data["content"].as_str().map(str::len).unwrap_or(0)
            }
            "tool/result" => ev.data["output"].as_str().map(str::len).unwrap_or(0),
            _ => 0,
        }
    };
    let mut acc = 0usize;
    let mut retain_from: Option<u64> = None;
    for ev in events.iter().rev() {
        if acc >= retain_budget {
            // 累计已超预算:本事件已在保留尾之外,自身可裁
            // (首个保留 seq = ev.seq + 1)
            retain_from = Some(ev.seq + 1);
            break;
        }
        acc += visible_len(ev);
    }
    let Some(retain_from) = retain_from else {
        return Ok(None);
    };
    // 已修剪集合:历史 pruned 引用并集(裁决幂等)
    let already: std::collections::HashSet<u64> = events
        .iter()
        .filter(|e| e.r#type == "decision/pruned")
        .flat_map(|e| e.data["pruned"].as_array().cloned().unwrap_or_default())
        .filter_map(|p| p["seq"].as_u64())
        .collect();
    let candidates = ctx::select_candidates(events.iter(), retain_from, &already);
    if candidates.is_empty() {
        return Ok(None);
    }
    let id = uuid::Uuid::now_v7().to_string();
    let request = ctx::build_request(&candidates, &settings.model);
    let asked = serde_json::json!({
        "id": id,
        "scenario": "context",
        "model": settings.model,
        "questions": request.questions.iter().map(|(qid, _)| serde_json::json!({ "id": qid, "kind": "noul" })).collect::<Vec<_>>(),
        "stateDigest": request.state_digest(),
    });
    let started = std::time::Instant::now();
    match port.ask(request).await {
        Ok(answers) => {
            let duration_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
            let lost = ctx::losing_seqs(
                &candidates,
                &answers.answers,
                settings
                    .context
                    .high
                    .unwrap_or(liuma_decision::thresholds::PRUNE_NO_VALUE_PROBABILITY),
            );
            sink(
                "decision/asked",
                serde_json::json!({ "id": id, "scenario": "context", "model": settings.model,
                    "questions": asked["questions"], "stateDigest": asked["stateDigest"] }),
            );
            sink(
                "decision/answered",
                serde_json::json!({ "id": id, "ok": true,
                    "answers": serde_json::to_value(&answers.answers).unwrap_or(Value::Null),
                    "durationMs": duration_ms }),
            );
            if lost.is_empty() {
                return Ok(Some(0));
            }
            // shadow 只落 receipt 观察(误裁率数据来自 answered 的答案值);
            // enforce 才落 pruned(派生层策略④生效 = 真正修剪)
            if !settings.context.enforce {
                return Ok(Some(0));
            }
            let pruned: Vec<Value> = lost
                .iter()
                .map(|(seq, score)| serde_json::json!({ "seq": seq, "score": score }))
                .collect();
            let count = pruned.len();
            sink("decision/pruned", serde_json::json!({ "pruned": pruned }));
            Ok(Some(count))
        }
        Err(err) => {
            // fail-open:裁决失败不落 pruned,receipt 收口留痕
            let duration_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
            sink(
                "decision/asked",
                serde_json::json!({ "id": id, "scenario": "context", "model": settings.model,
                    "questions": asked["questions"], "stateDigest": asked["stateDigest"] }),
            );
            sink(
                "decision/answered",
                serde_json::json!({ "id": id, "ok": false, "error": err.to_string(),
                    "durationMs": duration_ms }),
            );
            Ok(None)
        }
    }
}

/// 兼容入口:打开(或创建)会话日志后端——追加模式,不截断既有
/// 事实流(重开会话:load_log 恢复历史后继续 append)
pub fn open_backend(path: &str) -> Result<JsonlBackend> {
    JsonlBackend::open(path).with_context(|| format!("打开会话日志失败:{path}"))
}

/// 从 JSONL 会话文件重建事件日志(重开会话:模型可见历史与投影
/// 同源恢复)。文件缺失 = 空日志(新会话);每行经
/// [`liuma_session::chunk_rows::decode_line_events`] 布局盲判别——
/// 普通行单遍直解 + 读取方守卫(未知未标事件即拒,fail-closed;
/// 直解省中间 Value 树,全档解析成本约对半),打包行展开成员。
/// **不得**绕过判别直解信封:打包行无 `type` 字段,直解即拒载。
pub fn load_log(path: &str) -> Result<EventLog> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(EventLog::new()),
        Err(e) => return Err(anyhow::anyhow!("读取会话日志失败 {path}:{e}")),
    };
    let mut log = EventLog::new();
    for (n, line) in text.lines().enumerate() {
        let lineno = n + 1;
        if line.trim().is_empty() {
            continue;
        }
        for ev in liuma_session::chunk_rows::decode_line_events(line)
            .map_err(|e| anyhow::anyhow!("{path}:{lineno} {e}"))?
        {
            log.append(ev)
                .map_err(|e| anyhow::anyhow!("{path}:{lineno} {e}"))?;
        }
    }
    Ok(log)
}

/// JSONL 事实源读取端([`EventStore`] 首个实现):路径即状态,读时
/// 全档解析。会话目录布局知识仍收口在宿主 slot_path,本结构只持
/// 结果路径。守卫语义与 [`load_log`] 一致(读取方守卫 + seq 连续性,
/// 后者经 `verify_seq_contiguity` 与 `EventLog::append` 同判)。
pub struct JsonlEventStore {
    path: String,
}

impl JsonlEventStore {
    /// 指向一份会话日志(追加文件;本结构只读不写)
    pub fn new(path: impl Into<String>) -> Self {
        Self { path: path.into() }
    }

    /// 全档解析 + 连续性校验(文件缺失/不可读 = Err,在场性由调用方判定)。
    /// 布局盲:经 [`chunk_rows::decode_line_events`] 判别,打包行展开成员
    fn load_all(&self) -> Result<Vec<EventEnvelope>, liuma_session::EventStoreError> {
        let text = std::fs::read_to_string(&self.path)
            .map_err(|e| liuma_session::EventStoreError::Io(format!("{}: {e}", self.path)))?;
        let mut events = Vec::new();
        for (n, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let mut line_events =
                liuma_session::chunk_rows::decode_line_events(line).map_err(|e| {
                    liuma_session::EventStoreError::Malformed(format!(
                        "{}:{} {e}",
                        self.path,
                        n + 1
                    ))
                })?;
            events.append(&mut line_events);
        }
        liuma_session::verify_seq_contiguity(&events)?;
        Ok(events)
    }
}

impl liuma_session::EventStore for JsonlEventStore {
    fn all(&self) -> Result<Vec<EventEnvelope>, liuma_session::EventStoreError> {
        self.load_all()
    }
}

#[cfg(test)]
mod hosted_tests {
    use super::*;

    fn resolved(dialect: &str, model: &str, hosted: Vec<String>) -> Resolved {
        Resolved {
            model: model.into(),
            base_url: String::new(),
            session: String::new(),
            workspace: std::path::PathBuf::from("."),
            dialect: dialect.into(),
            reasoning_effort: None,
            models: None,
            context_window: 1_000_000,
            preset: PresetManifest::load(Path::new("."), "standard").expect("standard preset"),
            hosted_tools: hosted,
        }
    }

    fn specs(ports: &[Box<dyn liuma_agent_loop::tools::ToolPortObj>]) -> Vec<Value> {
        ports.iter().flat_map(|p| p.specs()).collect()
    }

    /// 开:声明面 + 门控内模型 → 注入 {"type":"web_search"} 条目
    #[test]
    fn hosted_enabled_injects_entry() {
        let r = resolved("anthropic-messages", "glm-5.3", vec!["web_search".into()]);
        let all = specs(&hosted_tool_ports(&r));
        assert_eq!(
            all,
            vec![serde_json::json!({"type": "web_search", "name": "web_search"})]
        );
    }

    /// 关:清单空 → 零条目
    #[test]
    fn hosted_disabled_no_entry() {
        let r = resolved("anthropic-messages", "glm-5.3", vec![]);
        assert!(specs(&hosted_tool_ports(&r)).is_empty());
    }

    /// 模型不匹配:门控外(deepseek-chat 无声明表;glm 在 anthropic 面
    /// 门内但 chat 面没有)→ 静默不注入不报错
    #[test]
    fn hosted_model_out_of_gate_silent_skip() {
        let r = resolved("deepseek-chat", "deepseek-flash", vec!["web_search".into()]);
        assert!(specs(&hosted_tool_ports(&r)).is_empty());
        let r = resolved(
            "anthropic-messages",
            "unknown-vendor-model",
            vec!["web_search".into()],
        );
        assert!(
            specs(&hosted_tool_ports(&r)).is_empty(),
            "矩阵外模型按缺省门控判定"
        );
    }

    /// 未知方言:静默跳过(装配面宽松;运行时 adapter_by_name 另有 fail-fast)
    #[test]
    fn hosted_unknown_dialect_silent_skip() {
        let r = resolved("nope", "m", vec!["web_search".into()]);
        assert!(specs(&hosted_tool_ports(&r)).is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::{JsonlEventStore, load_decision_entry, load_log, prompt_parts};

    /// 设置文件 decision 区解析(设置页与 CLI 的唯一配置面):用户手写
    /// 的完整形态必须逐字段落值;文件缺失/键缺席 = 全默认关
    #[test]
    fn decision_entry_loads_from_settings_file() {
        let dir = std::env::temp_dir().join(format!("liuma-app-decision-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.yaml");
        std::fs::write(
            &path,
            "version: 1\ndecision:\n  enabled: true\n  apiKey: sk-hand\n  \
             baseUrl: http://127.0.0.1:8917\n  model: decision-model-preview\n  \
             timeoutMs: 2000\n  approvals: true\n  stop: true\n  guard: true\n  \
             context: true\n  guardEnforce: true\n  contextEnforce: true\n",
        )
        .unwrap();
        let entry = load_decision_entry(&path);
        assert!(entry.enabled);
        assert_eq!(entry.api_key.as_deref(), Some("sk-hand"));
        assert_eq!(entry.base_url, "http://127.0.0.1:8917");
        assert_eq!(entry.model, "decision-model-preview");
        assert_eq!(entry.timeout_ms, 2000);
        assert!(entry.approvals && entry.stop && entry.guard && entry.context);
        assert!(entry.guard_enforce && entry.context_enforce);
        // 装配层视图:enforce 位只对 guard/context 有意
        let settings = entry.to_settings();
        assert!(!settings.approvals.enforce && !settings.stop.enforce);
        assert!(settings.guard.enforce && settings.context.enforce);

        // 文件缺失 / 无 decision 键 = 全默认关(功能不存在)
        assert_eq!(
            load_decision_entry(&dir.join("absent.yaml")),
            Default::default()
        );
        std::fs::write(&path, "version: 1\n").unwrap();
        assert_eq!(load_decision_entry(&path), Default::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prompt_parts_two_sentence_identity_with_interpolation() {
        // 身份两句式(harness:identity + preset persona):harness 句
        // 恒在,persona identity 经 {{model}}/{{cwd}} 插值追加
        let preset =
            liuma_host::PresetManifest::load(std::path::Path::new("/nonexistent"), "standard")
                .unwrap();
        let resolved = crate::Resolved {
            model: "test-model".into(),
            base_url: String::new(),
            session: String::new(),
            workspace: std::path::PathBuf::from("/tmp/ws"),
            dialect: String::new(),
            reasoning_effort: None,
            hosted_tools: Vec::new(),
            models: None,
            context_window: liuma_compaction::DEFAULT_CONTEXT_WINDOW,
            preset,
        };
        let parts = prompt_parts(&resolved, Default::default());
        assert!(
            parts
                .identity
                .starts_with("You are an AI agent powered by liuma.\n\n"),
            "harness 句恒在且居首"
        );
        assert!(parts.identity.contains("powered by the test-model model"));
        assert!(parts.identity.contains("working directory is /tmp/ws"));
        assert!(!parts.identity.contains("{{"), "插值必须落值");
        // 工具指南节随装配收集,system 组装为无标题段落
        assert!(
            parts
                .tool_sections
                .iter()
                .any(|s| s.contains("[exit code: N]"))
        );
        let log = crate::fresh_log();
        let header = crate::build_header(&parts, &log.lock().expect("测试日志锁"));
        assert!(header.system.contains("Check the [exit code: N] marker"));
        assert!(!header.system.contains("# Check the"), "工具节无标题");
        // 行为宪章段恒在(标题 conduct,位于 identity 之后)
        let conduct_at = header.system.find("# conduct").expect("conduct 段在场");
        let identity_at = header.system.find("# identity").expect("identity 段在场");
        assert!(identity_at < conduct_at, "段序:identity → conduct");
    }

    #[test]
    fn load_log_roundtrip_and_guards() {
        let dir = std::env::temp_dir().join(format!("liuma-loadlog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.jsonl");

        // 事件 → JSONL 行(与 JsonlBackend 同形态:envelope 序列化)
        let mut log = liuma_session::EventLog::new();
        log.append(liuma_session::EventEnvelope::new(
            "user/message",
            0,
            serde_json::json!({ "content": "hi" }),
        ))
        .unwrap();
        log.append(liuma_session::EventEnvelope::new(
            "assistant/message",
            1,
            serde_json::json!({ "content": "yo" }),
        ))
        .unwrap();
        let text = log
            .iter()
            .map(|ev| serde_json::to_string(&ev).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(&path, text).unwrap();

        let re = load_log(path.to_str().unwrap()).unwrap();
        assert_eq!(re.snapshot(), log.snapshot(), "重载日志与原日志同构");
        assert_eq!(re.high_water(), 2);

        // 未知未标事件:读取方守卫拒绝(fail-closed)
        std::fs::write(
            &path,
            "{\"type\":\"evil/x\",\"seq\":1,\"time\":0,\"data\":{}}\n",
        )
        .unwrap();
        assert!(load_log(path.to_str().unwrap()).is_err());

        // 未知已标 ignorable:放行且载荷保留(单遍直解与 Value 路径同守卫)
        std::fs::write(
            &path,
            concat!(
                "{\"type\":\"user/message\",\"seq\":1,\"time\":0,\"data\":{\"content\":\"hi\"}}\n",
                "{\"type\":\"future/audit\",\"seq\":2,\"time\":1,\"data\":{},\"ignorable\":true}\n",
            ),
        )
        .unwrap();
        let re = load_log(path.to_str().unwrap()).unwrap();
        assert_eq!(re.high_water(), 2, "ignorable 事件放行入档");

        // 文件缺失 = 空日志(新会话)
        let missing = dir.join("none.jsonl");
        assert_eq!(load_log(missing.to_str().unwrap()).unwrap().high_water(), 0);
    }

    /// EventStore 端口与 load_log 判定一致性:同一文件两路径同判
    /// (有效日志同载荷;缺口/未知未标同拒)。冷折叠走端口、引擎
    /// 重建走 load_log,分叉即同文件两侧语义漂移
    #[test]
    fn jsonl_store_verdict_matches_load_log() {
        use liuma_session::EventStore as _;
        let dir = std::env::temp_dir().join(format!("liuma-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.jsonl");
        let store = JsonlEventStore::new(path.display().to_string());

        // 有效日志(含 ignorable):同载荷
        std::fs::write(
            &path,
            concat!(
                "{\"type\":\"user/message\",\"seq\":1,\"time\":0,\"data\":{\"content\":\"hi\"}}\n",
                "{\"type\":\"future/audit\",\"seq\":2,\"time\":1,\"data\":{},\"ignorable\":true}\n",
                "{\"type\":\"assistant/message\",\"seq\":3,\"time\":2,\"data\":{\"content\":\"yo\"}}\n",
            ),
        )
        .unwrap();
        let via_store = store.all().unwrap();
        let via_log = load_log(path.to_str().unwrap()).unwrap();
        let log_events: Vec<_> = via_log.iter().collect();
        assert_eq!(via_store.len(), 3);
        assert_eq!(via_store, log_events, "端口与 load_log 同载荷");

        // seq 缺口:两路径同拒
        std::fs::write(
            &path,
            concat!(
                "{\"type\":\"user/message\",\"seq\":1,\"time\":0,\"data\":{}}\n",
                "{\"type\":\"user/message\",\"seq\":3,\"time\":1,\"data\":{}}\n",
            ),
        )
        .unwrap();
        assert!(store.all().is_err(), "端口拒缺口");
        assert!(load_log(path.to_str().unwrap()).is_err(), "load_log 拒缺口");

        // 未知未标:两路径同拒
        std::fs::write(
            &path,
            "{\"type\":\"evil/x\",\"seq\":1,\"time\":0,\"data\":{}}\n",
        )
        .unwrap();
        assert!(store.all().is_err(), "端口拒未知未标");
        assert!(load_log(path.to_str().unwrap()).is_err());

        // 文件缺失:load_log = 空日志(新会话语义);端口 = Err(在场性由调用方判定)
        let store = JsonlEventStore::new(dir.join("none.jsonl").display().to_string());
        assert!(store.all().is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 回归锁:手动压缩落档由装配点挂入日志的 durability sink 独占——
    /// /compact 后文件每 seq 恰一行且连续,重开过连续性守卫(渲染位
    /// sink 里再落盘会双写,历史即被拒载)
    #[tokio::test]
    async fn compact_now_persists_single_copy_and_reloads() {
        let dir = std::env::temp_dir().join(format!("liuma-compact-once-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.jsonl");

        // 可折叠历史(与宿主 compaction 测试同一形态)
        let log = std::sync::Arc::new(std::sync::Mutex::new(liuma_session::EventLog::new()));
        {
            let mut l = log.lock().unwrap();
            for i in 0..10 {
                l.append(liuma_session::EventEnvelope::new(
                    "user/message",
                    0,
                    serde_json::json!({ "content": format!("question {i}: {}", "q".repeat(600)) }),
                ))
                .unwrap();
                l.append(liuma_session::EventEnvelope::new(
                    "assistant/message",
                    0,
                    serde_json::json!({ "content": format!("answer {i}") }),
                ))
                .unwrap();
            }
        }
        // 历史先落盘(真实会话形态:文件承载 1..N 全量),再装配后端
        {
            use std::io::Write as _;
            let hist: Vec<_> = log.lock().unwrap().iter().collect();
            let mut out = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
            for ev in &hist {
                serde_json::to_writer(&mut out, ev).unwrap();
                out.write_all(b"\n").unwrap();
            }
            out.flush().unwrap();
        }
        let backend = crate::open_backend(path.to_str().unwrap()).unwrap();

        let mut provider = liuma_llm::FakeProvider::new();
        provider.summaries.push("condensed".into());

        let preset =
            liuma_host::PresetManifest::load(std::path::Path::new("/nonexistent"), "standard")
                .unwrap();
        let resolved = crate::Resolved {
            model: "test-model".into(),
            base_url: String::new(),
            session: String::new(),
            workspace: std::path::PathBuf::from("/tmp/ws"),
            dialect: String::new(),
            reasoning_effort: None,
            hosted_tools: Vec::new(),
            models: None,
            context_window: liuma_compaction::DEFAULT_CONTEXT_WINDOW,
            preset,
        };
        let parts = prompt_parts(&resolved, Default::default());
        let mut session = crate::Session::new(
            parts,
            provider,
            std::sync::Arc::clone(&log),
            liuma_agent_loop::NoTools,
            backend,
            path.to_str().unwrap().to_string(),
            liuma_agent_loop::CancelToken::new(),
        );
        // 保留尾压到 1:小会话也能压出前缀
        session.engine.set_fold_thresholds(0, 1);

        let outcome = session
            .compact_now(&mut |_ev: &liuma_session::EventEnvelope| {})
            .await
            .unwrap();
        assert!(outcome.is_some(), "可折叠历史应折叠落档");

        // 文件每 seq 恰一行且连续(重复 seq = 双写)
        let text = std::fs::read_to_string(&path).unwrap();
        let mut seqs: Vec<u64> = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let v: serde_json::Value = serde_json::from_str(l).unwrap();
                v["seq"].as_u64().unwrap()
            })
            .collect();
        seqs.sort();
        for (ix, s) in seqs.iter().enumerate() {
            assert_eq!(*s, (ix + 1) as u64, "每 seq 恰一行且连续");
        }

        // 重开过守卫:摘要事件恰好一份
        let re = load_log(path.to_str().unwrap()).unwrap();
        assert_eq!(re.high_water(), seqs.len() as u64);
        assert_eq!(
            re.query(Some("compaction/summary")).len(),
            1,
            "compaction/summary 恰一份"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 回归锁:根目录不可为工作区(CLI 在 `/` 下启动、或显式传 `/`,
    /// 同样回落 home——全盘可写沙箱不成立)
    #[test]
    fn resolve_never_accepts_root_workspace() {
        let dir = std::env::temp_dir().join(format!("liuma-app-root-ws-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let resolved = crate::Resolved::resolve(
            crate::ResolveArgs {
                workspace: Some("/".to_string()),
                ..Default::default()
            },
            &dir.join("liuma.toml"),
        )
        .unwrap();
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(std::path::PathBuf::from)
            .unwrap();
        assert_eq!(resolved.workspace, home, "根目录须回落 home");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 锁恢复式回归锁(AGENTS.md §1)
#[cfg(test)]
mod lock_tests {
    use super::*;

    /// 把一把标准库互斥锁置为中毒(另起线程持锁 panic;中毒即静默)
    fn poison<T: Send + 'static>(lock: &Arc<Mutex<T>>) {
        let target = Arc::clone(lock);
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let joined = std::thread::spawn(move || {
            let _guard = target.lock().unwrap();
            panic!("poison the mutex on purpose");
        })
        .join();
        std::panic::set_hook(prev_hook);
        assert!(joined.is_err(), "毒化线程应以 panic 收场");
        assert!(lock.lock().is_err(), "锁应已中毒");
    }

    /// 日志锁中毒后 receipt 汇仍落档——此前 `if let Ok` 在中毒时把决策
    /// 事件静默丢弃(轨迹/审计永久少这几条)。
    #[test]
    fn poisoned_log_receipt_sink_still_appends() {
        let log = Arc::new(Mutex::new(EventLog::new()));
        let sink = log_only_receipt_sink(&log);
        poison(&log);
        sink("decision/asked", serde_json::json!({ "question": "q" }));
        let types: Vec<String> = log
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|ev| ev.r#type.clone())
            .collect();
        assert_eq!(
            types,
            vec!["decision/asked".to_string()],
            "锁中毒不得丢决策事件"
        );
    }
}
