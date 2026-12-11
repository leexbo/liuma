//! 轨迹视图折叠(台账 UI 的服务侧数据源)。
//!
//! 增量内核 [`TrajectoryFolder`]:逐事件 feed 驻留台账终态,宿主直播
//! 经其变更缓冲推 trajectory/delta;批量折叠 [`fold_trajectory`] 是
//! 「新建 folder + 逐条 feed」的包装——直播与冷会话重放同源同代码。
//! 语义:
//! - 记录分类 SYSTEM / USER / COMPACTED / ASSISTANT(message)/ TOOL,
//!   左列 Request #N 边界、Turn 标签、文本摘要(`(tool call only)` /
//!   `No output` / `Initial System Prompt` 等);
//! - 每个 LLM 请求一条 `TrajectoryRequest`(usage/ttft/时长/累计),
//!   工具记录与 tool/result 按 call seq 配对,时长取审计完成记录。

use serde::Serialize;
use serde_json::Value;

use liuma_session::EventEnvelope;

/// 请求用量(prompt 侧三桶 + 输出两桶;Usage 面板 Input/Cached/Other/Output/Reasoning)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct TrajectoryUsage {
    /// 输入 tok(input_tokens)
    pub input: u64,
    /// 缓存命中读(cached_tokens)
    pub cached: u64,
    /// 其余输入(input - cached;写缓存 + 未命中)
    pub other: u64,
    /// 输出 tok(output_tokens)
    pub output: u64,
    /// 推理 tok(reasoning_tokens)
    pub reasoning: u64,
}

impl TrajectoryUsage {
    /// 内容 tok(输出 - 推理)
    pub fn content(&self) -> u64 {
        self.output.saturating_sub(self.reasoning)
    }

    fn add(&mut self, other: &TrajectoryUsage) {
        self.input += other.input;
        self.cached += other.cached;
        self.other += other.other;
        self.output += other.output;
        self.reasoning += other.reasoning;
    }

    fn from_usage_json(usage: &Value) -> TrajectoryUsage {
        // usage 为映射器归一后的规范形(见 liuma-llm::usage)
        let input = usage["input_tokens"].as_u64().unwrap_or(0);
        let cached = usage["cached_tokens"].as_u64().unwrap_or(0);
        let output = usage["output_tokens"].as_u64().unwrap_or(0);
        TrajectoryUsage {
            input,
            cached,
            other: input.saturating_sub(cached),
            output,
            reasoning: usage["reasoning_tokens"].as_u64().unwrap_or(0),
        }
    }
}

/// 一次 LLM 请求(台账 Request #N 边界 + 详情面板数据)
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrajectoryRequest {
    /// 全局请求序号(#N)
    pub number: u64,
    /// 轮次(1 起)
    pub turn: u64,
    /// 步(轮内 1 起;详情定位 Turn N · Step N)
    pub step: u64,
    /// 模型标识
    pub model: String,
    /// provider 方言(详情面板 Provider 行;registry 后填)
    pub provider: String,
    /// 推理等级(详情 Options 块;老日志无此字段 = None)
    pub reasoning_effort: Option<String>,
    /// complete / error(无完成记录 = error)
    pub status: String,
    /// 请求开始(epoch ms;audit llm request 落档时刻)
    pub started_at: i64,
    /// 请求完成(epoch ms;0 = 未知)
    pub completed_at: i64,
    /// 总时长 ms
    pub duration_ms: i64,
    /// 首 token 延迟 ms(provider 附带)
    pub ttft_ms: Option<i64>,
    /// 本请求用量(无 usage = None)
    pub usage: Option<TrajectoryUsage>,
    /// 会话累计用量(含本请求)
    pub cumulative: TrajectoryUsage,
    /// 本步工具调用数
    pub tool_calls: u64,
}

/// 一条台账记录(表格一行)
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrajectoryRecord {
    /// 全局记录序号(#N)
    pub index: u64,
    /// 源事件 seq
    pub seq: u64,
    /// system / user / compacted / message / tool
    pub kind: String,
    /// 所属轮(1 起;None = 轮外)
    pub turn: Option<u64>,
    /// 分组:"Step N"(助手请求步)或 "Message"
    pub group: String,
    /// 本轮首条记录(Turn 标签)
    pub turn_start: bool,
    /// 单行摘要(表格主文本)
    pub text: String,
    /// 工具结果摘要(→ 后缀;"No output" = 空输出)
    pub result: Option<String>,
    /// 失败态(工具失败/请求失败)
    pub is_error: bool,
    /// 时长秒(None = 未知)
    pub time_seconds: Option<f64>,
    /// 开始时刻(epoch ms)
    pub started_at: Option<i64>,
    /// 本记录开启的请求序号(Request #N 边界)
    pub request_number: Option<u64>,
    /// 输入 tok(message 专用)
    pub input: Option<u64>,
    /// 输出 tok(message 专用)
    pub output: Option<u64>,
    /// 推理 tok(message 专用)
    pub think: Option<u64>,
    /// 首 token 延迟 ms(message 专用)
    pub ttft_ms: Option<i64>,
    /// 详情 Payload:用户文本 / 工具参数 JSON / 系统信封说明
    pub payload: Option<String>,
    /// 详情 Result:助手内容 / 工具输出 / 折叠摘要
    pub output_detail: Option<String>,
    /// 详情 Thinking:推理文本
    pub thinking_detail: Option<String>,
    /// SYSTEM 详情:System Prompt 全文(信封变更时审计附带)
    pub system_prompt: Option<String>,
    /// SYSTEM 详情:工具目录全量(信封变更时审计附带)
    pub tools_catalog: Option<Vec<Value>>,
    /// TOOL 详情:Schema(name/description/parameters;取自当前信封目录)
    pub schema_detail: Option<String>,
    /// CONTEXT 详情:注入染色对象(ev.data.source;Summary 的
    /// Source 行与 Source tab 的数据面)
    pub source: Option<Value>,
    /// 决策 receipt(decision/asked·answered 折叠)。
    ///
    /// **落位规则**:守卫裁决是**某一次工具调用**的附属记录——引擎的
    /// 契约是「pre_tool 在 tool/call 落档后、执行前」,且工具调用顺序
    /// 执行(engine.rs 的 `for call in &tool_calls`),故 receipt 到达时
    /// `pending_calls` 里正开着的那条**就是**它裁决的调用:直接挂在
    /// 那条记录上,不另立行(顺序即绑定,无需任何身份字段)。
    /// stop/context 是回合级/会话级事件,没有调用可挂 → `kind =
    /// "decision"` 独立成行,此字段即该行本体。
    pub decision: Option<DecisionRecord>,
    /// 折叠事实(仅 `kind = "compacted"` 行)。
    ///
    /// 由 `audit/call(operation=compaction)`(触发来源/压力/门槛/保留尾)
    /// 与紧随其后的 `compaction/summary`(条数/前缀 token/裁定计数)合成
    /// ——审计先落、摘要后落,故折叠期用暂存对,摘要到达时一并挂上
    /// (见 `FoldStash`)。`decision` 位同时携带本场景的价值裁定 receipt
    /// (scenario = "fold"),检查器因此白拿「决策」页。
    pub fold: Option<FoldRecord>,
}

/// 一次折叠的审计事实(台账「折叠」页的数据面)。
///
/// 全部字段来自落档事件本身(重放可重建,不引入第二权威):
/// 触发来源/压力/门槛/保留尾来自折叠开始的审计载荷,条数/前缀 token/
/// 裁定计数来自 `compaction/summary`。
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FoldRecord {
    /// 触发来源:`auto`(压力越阈值)/ `manual`(/compact)/ `overflow`
    /// (provider 报上下文超长);空串 = 旧日志无此字段(未知)
    #[serde(default)]
    pub trigger: String,
    /// 折叠前的上下文量测(token;压力值)
    #[serde(default)]
    pub pressure_tokens: u64,
    /// 触发所需的压力门槛(token;手动/溢出 = None)
    #[serde(default)]
    pub threshold_tokens: Option<u64>,
    /// 保留尾预算(token;逐字保留的下限)
    #[serde(default)]
    pub retain_tokens: u64,
    /// 折叠遮蔽区间的首条消息 seq(退化 = end)
    #[serde(default)]
    pub shadowed_start: u64,
    /// 折叠终点 seq(含)
    #[serde(default)]
    pub shadowed_end: u64,
    /// 本次折叠条数(live 消息数)
    #[serde(default)]
    pub items: u64,
    /// 折叠前缀估算 token(摘要吃进去的量)
    #[serde(default)]
    pub prefix_tokens: u64,
    /// 裁定**已生效**裁掉的条数(enforce 才有;shadow 恒 0)
    #[serde(default)]
    pub pruned_items: u64,
    /// 裁掉条数对应的估算 token
    #[serde(default)]
    pub pruned_tokens: u64,
    /// 裁定判为「不值得带入」的条数(含未生效:shadow 观察面)
    #[serde(default)]
    pub no_value_candidates: u64,
    /// 送去评估的候选数
    #[serde(default)]
    pub judged_candidates: u64,
    /// 折叠区间内的候选总数(诚实分母)
    #[serde(default)]
    pub total_candidates: u64,
}

/// 决策 receipt 摘要(decision/asked + decision/answered 折叠一体)。
/// state 原文不落档(隐私 + 日志膨胀),只留摘要,故此处无 state 字段。
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionRecord {
    /// 审计配对 id(asked/answered 同源)
    pub id: String,
    /// 场景:guard / stop / context / tool
    pub scenario: String,
    /// 被询问的模型名
    pub model: String,
    /// 问题 id 列表(保序;条数即「N 问」)
    pub questions: Vec<String>,
    /// state 摘要(不落原文)
    pub state_digest: Option<String>,
    /// 应答原值(answers;None = 未收口)
    pub answers: Option<Value>,
    /// 失败原因(ok=false;None = 成功或未收口)
    pub error: Option<String>,
    /// 耗时毫秒(0 = 缺席)
    pub duration_ms: i64,
    /// 实际修剪条数(仅 context 场景且 enforce 生效时在场;
    /// shadow 只落 receipt 观察,不修剪)
    pub pruned: Option<u64>,
}

/// 单行摘要:首行 + 压缩空白 + 截断
fn one_line(text: &str, cap: usize) -> String {
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let collapsed: String = first.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > cap {
        let truncated: String = collapsed.chars().take(cap).collect();
        format!("{truncated}…")
    } else {
        collapsed
    }
}

/// 从事件 content 抽出纯文本:可能是字符串(AGENTS.md 注入)或数组
/// (@session 快照经桌面拼 block),统一为字符串。
fn content_text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b["type"].as_str() == Some("text"))
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// 当前信封工具目录按名取 spec(OpenAI function 形状优先,扁平兜底;
/// pretty 序列化 → TOOL 记录 Schema 页数据)
fn tool_schema(st: &TrajectoryFolder, name: &str) -> Option<String> {
    let spec = st.current_tools.iter().find(|t| {
        t["function"]["name"].as_str() == Some(name) || t["name"].as_str() == Some(name)
    })?;
    serde_json::to_string_pretty(spec).ok()
}

/// 工具参数规范化:内部方言的 `arguments` 是 JSON **字符串**(流式
/// 增量累积),直接 to_string 会二次转义(`"{\"command\":…}"`)。
/// 返回 (紧凑单行, pretty 全文);字符串不可解析时原文直用
fn normalize_tool_args(v: &Value) -> (String, String) {
    match v {
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(parsed) => (
                serde_json::to_string(&parsed).unwrap_or_else(|_| s.clone()),
                serde_json::to_string_pretty(&parsed).unwrap_or_else(|_| s.clone()),
            ),
            Err(_) => (s.clone(), s.clone()),
        },
        other => (
            serde_json::to_string(other).unwrap_or_default(),
            serde_json::to_string_pretty(other).unwrap_or_default(),
        ),
    }
}

/// 折叠结果
#[derive(Debug, Clone)]
pub struct TrajectoryData {
    /// 台账记录(时间序,驻留窗内)
    pub records: Vec<TrajectoryRecord>,
    /// 请求清单(#1..#N)
    pub requests: Vec<TrajectoryRequest>,
    /// 已丢头部记录数:绝对 index 基准(`total = base_index + records.len()`),
    /// 使驻留窗裁剪不影响 `before_index` 分页与 #N 语义
    pub base_index: u64,
}

/// 宿主驻留记录上限:轨迹驻留态只保留最近 N 条,超出丢最旧并前移
/// `base_index`(绝对 index / 分页语义不变)。
/// 分页结果(`session.trajectory` 出口;桌面进程内消费 typed 形态)。
/// records 为尾窗,requests 恒为全量
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrajectoryPage {
    /// 台账记录(尾窗)
    pub records: Vec<TrajectoryRecord>,
    /// 全量请求清单(#1..#N)
    pub requests: Vec<TrajectoryRequest>,
    /// 是否有更早记录(beforeIndex 向前分页)
    pub has_older: bool,
    /// 总记录数(全会话,不受窗口影响)
    pub total: u64,
}

/// 上一个请求信封(变更检测 → SYSTEM 记录)。
/// 新日志携带全量快照 → 深比对(headerEquals);老日志缺字段
/// 时退化为 (model, systemChars, toolsChars) 字符数比对
#[derive(Clone)]
enum Envelope {
    Full(String, String, Vec<Value>),
    Chars(String, u64, u64),
}

/// 一批台账变更(upsert 语义:records 按 index 定位,requests 按 number)。
/// 宿主 trajectory/delta 帧的载荷来源;同键重复出现取末次(全量对象覆盖)
#[derive(Debug, Default, Clone)]
pub struct TrajectoryChanges {
    /// 新增/更新的记录(全量对象)
    pub records: Vec<TrajectoryRecord>,
    /// 新增/更新的请求(全量对象)
    pub requests: Vec<TrajectoryRequest>,
}

impl TrajectoryChanges {
    /// 是否无待取变更
    pub fn is_empty(&self) -> bool {
        self.records.is_empty() && self.requests.is_empty()
    }
}

/// 增量轨迹折叠器:逐事件 `feed`,驻留台账终态(`records`/`requests`),
/// 快照与直播增量同一份状态——批量折叠 [`fold_trajectory`] 即「新建
/// folder + 逐条 feed + data」的包装,两条路径输出必然一致。
///
/// 批量折叠尾部后处理的增量等价:
/// - Initial System Prompt 置顶:创建时插队首 + 全量重编号(仅一次);
/// - 无结果调用冲刷:tool/call 缓冲,turn/end 冲刷(旧批量在日志尽头,
///   按 seq 插回事件序位置,两者同序);
/// - 每请求 tool_calls:tool/call 到达时就地更新(旧批量尾部回填);
/// - 工具时长:result 配对时附着;晚到的审计完成事件就地补写。
#[derive(Default)]
pub struct TrajectoryFolder {
    /// 最近喂入事件的 seq(宿主增量补喂的连续性判据)
    last_seq: u64,
    turn: u64,
    step: u64,
    /// 本轮是否已出记录(turn_start 归属)
    turn_has_record: bool,
    request_no: u64,
    /// 上一个请求信封(变更检测 → SYSTEM 记录)
    last_envelope: Option<Envelope>,
    /// 当前信封的工具目录(schema 附着数据源)
    current_tools: Vec<Value>,
    /// 打开的请求(audit request 已见,等 request-done)
    open_request: Option<OpenRequest>,
    /// 已完成请求的指标,附着到本步 assistant/message
    pending_metrics: Option<RequestMetrics>,
    /// 本步累积推理文本
    step_reasoning: String,
    /// call seq → (时长 ms)来自审计完成记录
    tool_duration: std::collections::HashMap<u64, i64>,
    /// 等待结果的调用(seq,记录;index 占位 0,入表时定)
    pending_calls: Vec<(u64, TrajectoryRecord)>,
    /// (turn, step) → 工具记录条数
    tools_by_step: std::collections::HashMap<(u64, u64), u64>,
    /// 折叠期暂存(审计先落、摘要后落;摘要到达时合成一条台账行)
    fold_stash: Option<FoldStash>,
    cumulative: TrajectoryUsage,
    /// 台账记录(显示序);不变式:records[i].index == base_index + i + 1。
    /// 驻留**不裁剪**(实测长会话全量 ~10 MB 量级,「加载更早」深分页
    /// 依赖全量在场;响应侧由 page_of 按请求参数开窗)
    records: Vec<TrajectoryRecord>,
    /// index 编号基准(恒 0,保留作不变式与 total 语义的机械部分)
    base_index: u64,
    /// 已完成请求(number 升序)
    requests: Vec<TrajectoryRequest>,
    /// 上次 take_changes 以来的变更积压
    dirty: TrajectoryChanges,
}

struct OpenRequest {
    number: u64,
    start_ts: i64,
    model: String,
    reasoning_effort: Option<String>,
}

struct RequestMetrics {
    number: u64,
    start_ts: i64,
    duration_ms: i64,
    ttft_ms: Option<i64>,
    usage: Option<TrajectoryUsage>,
}

/// 折叠期暂存对:一次折叠的落档序是「audit/call(compaction) →
/// [decision/asked → answered → pruned] → compaction/summary」,而台账的
/// 一行要等最后的摘要才成形。收据与事实在此先攒着,摘要到达时合成
/// 一条带 `fold` 事实(与裁决 receipt)的行。
///
/// 失败/中断(摘要不落)由 turn/end 与冷尾冲刷兜底——有收据就让它独立
/// 成行,不静默丢。
#[derive(Default)]
struct FoldStash {
    /// 折叠开始的审计载荷(detail;触发来源/压力/门槛/保留尾)
    audit: Option<Value>,
    /// 折叠开始时刻(epoch ms;摘要到达时差出本次折叠耗时)
    started_at: i64,
    /// 价值裁定 receipt(入暂存时记源事件,冲刷时按事件序插回)
    decision: Option<(u64, i64, DecisionRecord)>,
}

/// `decision/pruned` 的阶段词缺省(旧载荷无 stage = 上下文裁判期)
const STAGE_CONTEXT: &str = "context";
/// 折叠价值裁定的阶段词(与 liuma-decision 的落档口径同字面)
const STAGE_FOLD: &str = "fold";

/// 批量折叠日志为轨迹数据(增量包装:新建 folder 逐条 feed 后取终态,
/// 与直播增量同一份代码,输出必然一致)。
pub fn fold_trajectory(events: &[EventEnvelope]) -> TrajectoryData {
    let mut folder = TrajectoryFolder::new();
    for ev in events {
        folder.feed(ev);
    }
    folder.data()
}

/// 全量数据裁窗为分页视图(窗口语义唯一实现;快照与冷读路径共用):
/// before_index 给定时保留更早记录仍取尾窗;total 不受窗口影响
pub fn page_of(
    data: TrajectoryData,
    max_records: usize,
    before_index: Option<u64>,
) -> TrajectoryPage {
    let total = data.base_index + data.records.len() as u64;
    let max_records = max_records.clamp(1, 2000);
    let mut records = data.records;
    if let Some(before) = before_index {
        records.retain(|r| r.index < before);
    }
    let has_older = records.len() > max_records;
    if has_older {
        let start = records.len() - max_records;
        records.drain(..start);
    }
    TrajectoryPage {
        records,
        requests: data.requests,
        has_older,
        total,
    }
}

/// 在显示序记录表中按 seq(事件序)插入并修复 index 不变式(纯克隆版;
/// 驻留态版本见 [`TrajectoryFolder::insert_record_ordered`])
fn insert_ordered(records: &mut Vec<TrajectoryRecord>, mut rec: TrajectoryRecord, base: u64) {
    let pos = records
        .iter()
        .position(|r| r.seq > rec.seq)
        .unwrap_or(records.len());
    rec.index = base + pos as u64 + 1;
    records.insert(pos, rec);
    for r in &mut records[pos + 1..] {
        r.index += 1;
    }
}

impl TrajectoryFolder {
    /// 新建空折叠器
    pub fn new() -> Self {
        Self::default()
    }

    /// 最近喂入事件的 seq
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    /// 台账记录总数(驻留 + 等冲刷;turn/end 后与快照 total 一致)
    pub fn total(&self) -> u64 {
        (self.records.len() + self.pending_calls.len()) as u64
    }

    /// 喂入一个事件;返回台账是否有对外可见变更。变更积压在内部
    /// 缓冲,经 [`Self::take_changes`] 取走排空
    pub fn feed(&mut self, ev: &EventEnvelope) -> bool {
        self.last_seq = ev.seq;
        self.feed_inner(ev);
        !self.dirty.is_empty()
    }

    /// 取走并排空积压变更(upsert 载荷)
    pub fn take_changes(&mut self) -> TrajectoryChanges {
        std::mem::take(&mut self.dirty)
    }

    /// 台账终态(尾冲刷 + 占位补全;不分页)
    pub fn data(&self) -> TrajectoryData {
        let mut records = self.records.clone();
        // 冷尾冲刷:无 turn/end 收尾的日志(崩溃/截断)——未配对调用
        // 按事件序插回(时长从审计表补读),在途请求补 error 占位
        // (与批量折叠尾部同构)
        for (seq, rec) in &self.pending_calls {
            let mut rec = rec.clone();
            rec.time_seconds = self.tool_duration.get(seq).map(|ms| *ms as f64 / 1000.0);
            insert_ordered(&mut records, rec, self.base_index);
        }
        let mut requests = self.requests.clone();
        if let Some(open) = &self.open_request {
            requests.push(self.error_request(open));
        }
        TrajectoryData {
            records,
            requests,
            base_index: self.base_index,
        }
    }

    /// 分页快照(桌面出口;语义与批量折叠后裁窗一致)
    pub fn snapshot(&self, max_records: usize, before_index: Option<u64>) -> TrajectoryPage {
        page_of(self.data(), max_records, before_index)
    }

    /// 在途请求 → error 占位(批量折叠尾部同构)
    fn error_request(&self, open: &OpenRequest) -> TrajectoryRequest {
        TrajectoryRequest {
            number: open.number,
            turn: self.turn,
            step: self.step,
            model: open.model.clone(),
            provider: String::new(),
            reasoning_effort: open.reasoning_effort.clone(),
            status: "error".into(),
            started_at: open.start_ts,
            completed_at: 0,
            duration_ms: 0,
            ttft_ms: None,
            usage: None,
            cumulative: self.cumulative,
            tool_calls: self
                .tools_by_step
                .get(&(self.turn, self.step))
                .copied()
                .unwrap_or(0),
        }
    }

    /// 追加一条已完成请求
    fn push_request(&mut self, req: TrajectoryRequest) {
        self.dirty.requests.push(req.clone());
        self.requests.push(req);
    }

    /// 追加一条记录(显示序尾;index = 行序不变式)
    fn stage_record(&mut self, mut rec: TrajectoryRecord) {
        rec.index = self.base_index + self.records.len() as u64 + 1;
        self.dirty.records.push(rec.clone());
        self.records.push(rec);
    }

    /// 按 seq(事件序)插入记录并修复 index 不变式。非纯追加(中途
    /// 插入)时后段整体重编号 → 脏缓冲全量重发(桌面按 index upsert
    /// 收敛);常态追加只重发自身
    fn insert_record_ordered(&mut self, mut rec: TrajectoryRecord) {
        let pos = self
            .records
            .iter()
            .position(|r| r.seq > rec.seq)
            .unwrap_or(self.records.len());
        let appended = pos == self.records.len();
        rec.index = self.base_index + pos as u64 + 1;
        self.records.insert(pos, rec);
        if !appended {
            for r in &mut self.records[pos + 1..] {
                r.index += 1;
            }
            self.dirty.records = self.records.clone();
        } else if let Some(rec) = self.records.last().cloned() {
            self.dirty.records.push(rec);
        }
    }

    /// 折叠事实合成(摘要到达时调用):暂存的审计面 + 摘要载荷面 →
    /// 一条 `fold` 事实;裁决 receipt 与耗时一并取出。
    ///
    /// 审计缺席(旧日志 / 摘要先于审计到达的异常序)时审计面留空,只有
    /// 摘要载荷有的事实(条数/token/裁定计数)——不假装知道触发来源。
    fn compose_fold(
        &mut self,
        ev: &EventEnvelope,
    ) -> (Option<FoldRecord>, Option<DecisionRecord>, Option<f64>) {
        let stash = self.fold_stash.take().unwrap_or_default();
        let d = &ev.data;
        let num = |k: &str| d[k].as_u64().unwrap_or(0);
        let audit = stash.audit.as_ref();
        let record = FoldRecord {
            trigger: audit
                .and_then(|a| a["trigger"].as_str())
                .unwrap_or_default()
                .to_string(),
            pressure_tokens: audit.and_then(|a| a["tokens"].as_u64()).unwrap_or(0),
            threshold_tokens: audit.and_then(|a| a["threshold"].as_u64()),
            retain_tokens: audit.and_then(|a| a["retain"].as_u64()).unwrap_or(0),
            // 遮蔽区间与条数/裁定计数来自摘要载荷(审计侧没有)
            shadowed_start: d["shadowedRange"]["start"].as_u64().unwrap_or(0),
            shadowed_end: d["shadowedRange"]["end"].as_u64().unwrap_or(0),
            items: num("items"),
            prefix_tokens: num("shadowedTokens"),
            pruned_items: num("prunedItems"),
            pruned_tokens: num("prunedTokens"),
            no_value_candidates: num("noValueCandidates"),
            judged_candidates: num("judgedCandidates"),
            total_candidates: num("totalCandidates"),
        };
        let elapsed = (stash.started_at > 0 && ev.time > stash.started_at)
            .then(|| (ev.time - stash.started_at) as f64 / 1000.0);
        (Some(record), stash.decision.map(|(_, _, d)| d), elapsed)
    }

    /// 未合成的折叠暂存兜底出账(失败/中断:审计落了、摘要没落)。
    ///
    /// 有裁决 receipt 就让它独立成行——收据是对外承诺,不静默丢;只有
    /// 审计(一次没有裁定的失败折叠)则丢弃:tell 不出比噪声更有用的东西
    fn flush_fold_stash(&mut self) {
        let Some(stash) = self.fold_stash.take() else {
            return;
        };
        let Some((seq, at, rec)) = stash.decision else {
            return;
        };
        let turn = (self.turn > 0).then_some(self.turn);
        let row = Self::decision_row(seq, at, turn, rec);
        self.insert_record_ordered(row);
    }

    /// 裁决独立行的形态(place_decision 与折叠冲刷共用)
    fn decision_row(seq: u64, at: i64, turn: Option<u64>, rec: DecisionRecord) -> TrajectoryRecord {
        TrajectoryRecord {
            index: 0,
            seq,
            kind: "decision".into(),
            turn,
            group: "Message".into(),
            // 裁决行不顶 Turn 标签:它是过程记录,不是轮次起点
            turn_start: false,
            text: rec.scenario.clone(),
            result: None,
            is_error: rec.error.is_some(),
            time_seconds: (rec.duration_ms > 0).then(|| rec.duration_ms as f64 / 1000.0),
            started_at: Some(at),
            request_number: None,
            input: None,
            output: None,
            think: None,
            ttft_ms: None,
            payload: None,
            output_detail: None,
            thinking_detail: None,
            system_prompt: None,
            tools_catalog: None,
            schema_detail: None,
            source: None,
            decision: Some(rec),
            fold: None,
        }
    }

    /// 决策记录落位:当前开着调用(守卫裁决)→ 挂到那条记录上,不另
    /// 立行;否则(stop/context 等无调用可挂的)→ 按事件序独立成行。
    fn place_decision(&mut self, ev: &EventEnvelope, rec: DecisionRecord) {
        // 顺序即绑定:引擎契约「pre_tool 在 tool/call 落档后、执行前」
        // + 工具调用顺序执行 ⇒ pending_calls 里至多一条,且就是它裁决的
        if let Some((_, call)) = self.pending_calls.last_mut() {
            call.decision = Some(rec);
            return;
        }
        let turn = (self.turn > 0).then_some(self.turn);
        self.insert_record_ordered(Self::decision_row(ev.seq, ev.time, turn, rec));
    }

    /// 决策收口(answered 以 id 配对):两处找——还挂着的调用,或已入
    /// 表的独立裁决行。收口即上报(独立行就地重发自身;挂着的那条等
    /// result 配对时随记录一起出账)。
    fn settle_decision(
        &mut self,
        id: &str,
        answers: Option<Value>,
        error: Option<String>,
        duration_ms: i64,
    ) {
        let attach = |d: &mut DecisionRecord| {
            d.answers = answers;
            d.error = error;
            d.duration_ms = duration_ms;
        };
        let matches = |r: &TrajectoryRecord| r.decision.as_ref().is_some_and(|d| d.id == id);
        if let Some((_, call)) = self
            .pending_calls
            .iter_mut()
            .rev()
            .find(|(_, c)| matches(c))
        {
            if let Some(d) = call.decision.as_mut() {
                attach(d);
            }
            return;
        }
        let Some(pos) = self.records.iter().position(matches) else {
            return;
        };
        let rec = &mut self.records[pos];
        if let Some(d) = rec.decision.as_mut() {
            attach(d);
            rec.is_error = d.error.is_some();
            rec.time_seconds = (d.duration_ms > 0).then(|| d.duration_ms as f64 / 1000.0);
        }
        // 就地上报:index 不变 → 只重发自身(去掉先前那次未收口的副本)
        let updated = rec.clone();
        self.dirty.records.retain(|r| r.index != updated.index);
        self.dirty.records.push(updated);
    }

    /// 修剪生效量补记:最近一条 context 裁决(该场景恒独立成行——裁判
    /// 在 turn 间隙跑,pending_calls 必空)。就地重发自身以便前端收敛。
    fn settle_pruned(&mut self, n: u64, stage: &str) {
        // 按 stage 找最近一条**尚未补记**的同场景裁决(上下文裁判 = context,
        // 折叠价值裁定 = fold):两个场景各自收尾,互不串记
        let Some(pos) = self.records.iter().rposition(|r| {
            r.decision
                .as_ref()
                .is_some_and(|d| d.scenario == stage && d.pruned.is_none())
        }) else {
            return;
        };
        let rec = &mut self.records[pos];
        if let Some(d) = rec.decision.as_mut() {
            d.pruned = Some(n);
        }
        let updated = rec.clone();
        self.dirty.records.retain(|r| r.index != updated.index);
        self.dirty.records.push(updated);
    }

    /// 冲刷等待结果的调用(取消/中断;无结果列)。时长从审计表补读
    /// (完成事件已到的取消场景)
    fn flush_pending_calls(&mut self) {
        let pendings = std::mem::take(&mut self.pending_calls);
        for (seq, mut rec) in pendings {
            rec.time_seconds = self.tool_duration.get(&seq).map(|ms| *ms as f64 / 1000.0);
            self.insert_record_ordered(rec);
        }
    }

    fn feed_inner(&mut self, ev: &EventEnvelope) {
        match ev.r#type.as_str() {
            "turn/start" => {
                self.turn += 1;
                self.step = 0;
                self.turn_has_record = false;
            }
            "step/start" => self.step += 1,
            "turn/end" => {
                // 无结果调用冲刷 + 在途请求收口(取消/中断;旧批量在
                // 日志尽头冲刷,按 seq 插回事件序位置两者同序)。
                // take 后快照不再重复发占位
                self.flush_pending_calls();
                self.flush_fold_stash();
                if let Some(open) = self.open_request.take() {
                    let req = self.error_request(&open);
                    self.push_request(req);
                }
            }
            "user/message" => {
                // 分流(trajectory-message-definitions 的
                // `source.kind !== 'user'` → kind:'context'):真实用户消息
                // 记 kind:"user";注入上下文(AGENTS.md/@session 等,content
                // 可为字符串或块数组)记独立 CONTEXT 行。注入行是用户回合的
                // 上下文注入口,不顶替 Turn 标签(不置 turn_has_record)。
                let source_kind = ev.data["source"]["kind"].as_str().unwrap_or("user");
                let inject = source_kind != "user";
                let text = if inject {
                    content_text_of(&ev.data["content"])
                } else {
                    ev.data["content"].as_str().unwrap_or_default().to_string()
                };
                self.stage_record(TrajectoryRecord {
                    index: 0,
                    seq: ev.seq,
                    kind: if inject { "context" } else { "user" }.into(),
                    turn: Some(self.turn),
                    group: "Message".into(),
                    turn_start: !inject && !self.turn_has_record && self.turn > 0,
                    text: one_line(&text, 200),
                    result: None,
                    is_error: false,
                    time_seconds: None,
                    started_at: Some(ev.time),
                    request_number: None,
                    input: None,
                    output: None,
                    think: None,
                    ttft_ms: None,
                    payload: if text.is_empty() { None } else { Some(text) },
                    output_detail: None,
                    thinking_detail: None,
                    system_prompt: None,
                    tools_catalog: None,
                    schema_detail: None,
                    // 注入行带 source 染色(真用户消息无)
                    source: inject.then(|| ev.data["source"].clone()),
                    decision: None,
                    fold: None,
                });
                if !inject {
                    self.turn_has_record = true;
                }
            }
            "assistant/reasoning" => {
                if let Some(text) = ev.data["text"].as_str() {
                    self.step_reasoning.push_str(text);
                }
            }
            "audit/call" => {
                let boundary = ev.data["boundary"].as_str().unwrap_or_default();
                let operation = ev.data["operation"].as_str().unwrap_or_default();
                let detail = &ev.data["detail"];
                // 审计完成记录:时长键值入表;若对应工具记录已入表
                // (result 先于审计完成的罕见序),就地补写时长
                if boundary == "tool"
                    && let Some(call) = detail["call"].as_u64()
                    && let Some(ms) = detail["durationMs"].as_i64()
                {
                    self.tool_duration.insert(call, ms);
                    if let Some(rec) = self
                        .records
                        .iter_mut()
                        .find(|r| r.kind == "tool" && r.seq == call)
                    {
                        rec.time_seconds = Some(ms as f64 / 1000.0);
                        let rec = rec.clone();
                        self.dirty.records.push(rec);
                    }
                }
                if boundary == "llm" && operation == "compaction" {
                    // 折叠开始:暂存审计事实(摘要到达时合成台账行)。
                    // 上一次折叠若有残留(失败未冲刷),先兜底出账
                    self.flush_fold_stash();
                    self.fold_stash = Some(FoldStash {
                        audit: Some(detail.clone()),
                        started_at: ev.time,
                        decision: None,
                    });
                }
                if boundary == "llm" && operation == "request" {
                    // 新请求:#N + 信封变更检测(SYSTEM 记录)。
                    // 全量快照在场 → 深比对;否则退化字符数比对(老日志)
                    self.request_no += 1;
                    let model = detail["model"].as_str().unwrap_or_default().to_string();
                    let system_chars = detail["systemChars"].as_u64().unwrap_or(0);
                    let tools_chars = detail["toolsChars"].as_u64().unwrap_or(0);
                    let full_system = detail["systemPrompt"].as_str().map(String::from);
                    let full_tools = detail["tools"].as_array().cloned();
                    let full = full_system.clone().zip(full_tools.clone());
                    let (system_changed, tools_changed) = match (&self.last_envelope, &full) {
                        (Some(Envelope::Full(pm, ps, pt)), Some((s, t))) => {
                            (pm != &model || ps != s, pt != t)
                        }
                        (Some(Envelope::Chars(pm, sc, tc)), None) => {
                            (pm != &model || *sc != system_chars, *tc != tools_chars)
                        }
                        // 已落全量快照后事件缺快照 = 引擎判未变更而省略
                        (Some(Envelope::Full(_, _, _)), None) => (false, false),
                        (None, _) => (true, true),
                        // 形态混用(升级前后事件同日志):保守视为变更
                        (Some(Envelope::Chars(_, _, _)), Some(_)) => (true, true),
                    };
                    let label = match &self.last_envelope {
                        None => "Initial System Prompt",
                        Some(_) if system_changed || tools_changed => {
                            match (system_changed, tools_changed) {
                                (true, true) => "System Prompt and Tools Updated",
                                (true, false) => "System Prompt Updated",
                                _ => "Tools Updated",
                            }
                        }
                        Some(_) => "",
                    };
                    if !label.is_empty() {
                        let rec = TrajectoryRecord {
                            index: 0,
                            seq: ev.seq,
                            kind: "system".into(),
                            // 置顶记录独立于轮(事件时序晚于首条用户消息,
                            // 但语义上在第一轮之前,不挂角标/分组);
                            // 更新类记录归属发生轮
                            turn: if self.turn == 0 || label == "Initial System Prompt" {
                                None
                            } else {
                                Some(self.turn)
                            },
                            group: "Message".into(),
                            turn_start: false,
                            text: label.into(),
                            result: None,
                            is_error: false,
                            time_seconds: Some(0.0),
                            started_at: Some(ev.time),
                            request_number: None,
                            input: None,
                            output: None,
                            think: None,
                            ttft_ms: None,
                            payload: Some(format!(
                                "Model {model} · system {system_chars} chars · tools {tools_chars} chars"
                            )),
                            output_detail: None,
                            thinking_detail: None,
                            system_prompt: full_system.clone(),
                            tools_catalog: full_tools.clone(),
                            schema_detail: None,
                            source: None,
                            decision: None,
                            fold: None,
                        };
                        if label == "Initial System Prompt" {
                            // 置顶(Initial System Prompt 事件时序上
                            // 晚于首条用户消息,
                            // 显示层钉在台账首位;Turn 标签仍归属用户行)。
                            // 插队首 + 全量重编号,脏缓冲全量重发
                            self.records.insert(0, rec);
                            let base = self.base_index;
                            for (i, r) in self.records.iter_mut().enumerate() {
                                r.index = base + i as u64 + 1;
                            }
                            self.dirty.records = self.records.clone();
                        } else {
                            self.stage_record(rec);
                        }
                        if self.turn > 0 {
                            self.turn_has_record = true;
                        }
                    }
                    if let Some((s, t)) = &full {
                        self.last_envelope =
                            Some(Envelope::Full(model.clone(), s.clone(), t.clone()));
                        self.current_tools = t.clone();
                    } else {
                        self.last_envelope =
                            Some(Envelope::Chars(model.clone(), system_chars, tools_chars));
                    }
                    self.open_request = Some(OpenRequest {
                        number: self.request_no,
                        start_ts: ev.time,
                        reasoning_effort: detail["reasoningEffort"].as_str().map(String::from),
                        model,
                    });
                } else if boundary == "llm" && operation == "request-done" {
                    // 完成请求:usage + 时长,附着到本步 assistant/message。
                    // 工具数读当前步计数(本步工具调用晚于 request-done,
                    // 到达时经 tool/call 臂就地回填)
                    let Some(open) = self.open_request.take() else {
                        return;
                    };
                    let duration_ms = detail["durationMs"].as_i64().unwrap_or(0);
                    let usage = if detail["usage"].is_null() {
                        None
                    } else {
                        Some(TrajectoryUsage::from_usage_json(&detail["usage"]))
                    };
                    let ttft_ms = detail["usage"]["ttftMs"].as_i64();
                    if let Some(u) = &usage {
                        self.cumulative.add(u);
                    }
                    let cumulative = self.cumulative;
                    let req = TrajectoryRequest {
                        number: open.number,
                        turn: self.turn,
                        step: self.step,
                        model: open.model,
                        provider: String::new(),
                        reasoning_effort: open.reasoning_effort,
                        status: "complete".into(),
                        started_at: open.start_ts,
                        completed_at: ev.time,
                        duration_ms,
                        ttft_ms,
                        usage,
                        cumulative,
                        tool_calls: self
                            .tools_by_step
                            .get(&(self.turn, self.step))
                            .copied()
                            .unwrap_or(0),
                    };
                    self.push_request(req);
                    self.pending_metrics = Some(RequestMetrics {
                        number: open.number,
                        start_ts: open.start_ts,
                        duration_ms,
                        ttft_ms,
                        usage,
                    });
                }
            }
            "assistant/message" => {
                let content = ev.data["content"].as_str().unwrap_or_default();
                let tool_calls = ev.data["tool_calls"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let m = self.pending_metrics.take();
                let reasoning = std::mem::take(&mut self.step_reasoning);
                let text = if content.trim().is_empty() && !tool_calls.is_empty() {
                    "(tool call only)".to_string()
                } else {
                    one_line(content, 200)
                };
                self.stage_record(TrajectoryRecord {
                    index: 0,
                    seq: ev.seq,
                    kind: "message".into(),
                    turn: if self.turn == 0 {
                        None
                    } else {
                        Some(self.turn)
                    },
                    group: format!("Step {}", self.step.max(1)),
                    turn_start: !self.turn_has_record && self.turn > 0,
                    text,
                    result: None,
                    is_error: false,
                    time_seconds: m.as_ref().map(|m| m.duration_ms as f64 / 1000.0),
                    started_at: m.as_ref().map(|m| m.start_ts),
                    request_number: m.as_ref().map(|m| m.number),
                    input: m.as_ref().and_then(|m| m.usage.map(|u| u.input)),
                    output: m.as_ref().and_then(|m| m.usage.map(|u| u.output)),
                    think: m.as_ref().and_then(|m| m.usage.map(|u| u.reasoning)),
                    ttft_ms: m.as_ref().and_then(|m| m.ttft_ms),
                    payload: None,
                    output_detail: if content.is_empty() {
                        None
                    } else {
                        Some(content.to_string())
                    },
                    thinking_detail: if reasoning.is_empty() {
                        None
                    } else {
                        Some(reasoning)
                    },
                    system_prompt: None,
                    tools_catalog: None,
                    schema_detail: None,
                    source: None,
                    decision: None,
                    fold: None,
                });
                if self.turn > 0 {
                    self.turn_has_record = true;
                }
            }
            "tool/call" => {
                let name = ev.data["name"].as_str().unwrap_or_default().to_string();
                let (args_json, args_pretty) = normalize_tool_args(&ev.data["arguments"]);
                let record = TrajectoryRecord {
                    // index 占位:配对入表时按事件序定(显示序不变式)
                    index: 0,
                    seq: ev.seq,
                    kind: "tool".into(),
                    turn: if self.turn == 0 {
                        None
                    } else {
                        Some(self.turn)
                    },
                    group: format!("Step {}", self.step.max(1)),
                    turn_start: false,
                    text: format!("{name} {args_json}"),
                    result: None,
                    is_error: false,
                    // 时长在 result 配对时附着(晚到的审计完成就地补写)
                    time_seconds: None,
                    started_at: Some(ev.time),
                    request_number: None,
                    input: None,
                    output: None,
                    think: None,
                    ttft_ms: None,
                    payload: Some(args_pretty),
                    output_detail: None,
                    thinking_detail: None,
                    system_prompt: None,
                    tools_catalog: None,
                    schema_detail: tool_schema(self, &name),
                    source: None,
                    // 守卫 receipt 在 result 之前到达,此时本记录还在
                    // pending_calls 里 → 就地附着(见 decision 字段文档)
                    decision: None,
                    fold: None,
                };
                *self
                    .tools_by_step
                    .entry((self.turn, self.step))
                    .or_insert(0) += 1;
                // 每请求工具数就地回填(旧批量尾部回填;事件序保证本步
                // 请求已入表,重试同 (turn,step) 的多个请求一并更新)
                let calls = self
                    .tools_by_step
                    .get(&(self.turn, self.step))
                    .copied()
                    .unwrap_or(0);
                for req in self.requests.iter_mut() {
                    if req.turn == self.turn && req.step == self.step {
                        req.tool_calls = calls;
                        let req = req.clone();
                        self.dirty.requests.push(req);
                    }
                }
                self.pending_calls.push((ev.seq, record));
                if self.turn > 0 {
                    self.turn_has_record = true;
                }
            }
            "tool/result" => {
                // 配对:等待中的 tool/call(同 seq)→ 补结果与失败态
                let call_seq = ev.data["call"].as_u64().unwrap_or(0);
                if let Some(pos) = self.pending_calls.iter().position(|(s, _)| *s == call_seq) {
                    let (_, mut record) = self.pending_calls.remove(pos);
                    let output = ev.data["output"].as_str().unwrap_or_default();
                    record.result = Some(if output.trim().is_empty() {
                        "No output".into()
                    } else {
                        one_line(output, 160)
                    });
                    record.is_error = !ev.data["success"].as_bool().unwrap_or(true);
                    record.output_detail = if output.is_empty() {
                        None
                    } else {
                        Some(output.to_string())
                    };
                    // 时长配对附着(审计完成事件通常先于 result)
                    record.time_seconds = self
                        .tool_duration
                        .get(&call_seq)
                        .map(|ms| *ms as f64 / 1000.0);
                    self.insert_record_ordered(record);
                }
            }
            // 决策 receipt:asked 开记录、answered 以 id 配对收口
            // (与 tool/call·tool/result 同款配对)。落位见
            // [`TrajectoryRecord::decision`] 的规则说明。
            "decision/asked" => {
                let rec = DecisionRecord {
                    id: ev.data["id"].as_str().unwrap_or_default().to_string(),
                    scenario: ev.data["scenario"].as_str().unwrap_or_default().to_string(),
                    model: ev.data["model"].as_str().unwrap_or_default().to_string(),
                    questions: ev.data["questions"]
                        .as_array()
                        .map(|qs| {
                            qs.iter()
                                .filter_map(|q| q["id"].as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default(),
                    state_digest: ev.data["stateDigest"].as_str().map(String::from),
                    answers: None,
                    error: None,
                    duration_ms: 0,
                    pruned: None,
                };
                // 折叠期裁定:挂到同一次折叠的 compacted 行上(摘要到达时
                // 合成),不独立成行。暂存不在场(收据先于审计到达/旧日志)
                // 则照常独立成行——receipt 是对外承诺,不丢
                if rec.scenario == STAGE_FOLD
                    && let Some(stash) = self.fold_stash.as_mut()
                {
                    stash.decision = Some((ev.seq, ev.time, rec));
                } else {
                    self.place_decision(ev, rec);
                }
            }
            // 裁定的实际效果(仅 enforce 分支落档):修剪条数补进**对应
            // 阶段**那条裁决——它是本场景的收尾量,单看 receipt 无从知道
            // shadow 观察与 enforce 生效的区别。按 stage 分流:折叠期裁定
            // 与上下文裁判是两个场景,记混等于台账撒谎
            "decision/pruned" => {
                // 空清单 / 缺 pruned 字段:无收尾量可补(不新开记录)
                if let Some(items) = ev.data["pruned"].as_array().filter(|i| !i.is_empty()) {
                    let stage = items
                        .first()
                        .and_then(|p| p["stage"].as_str())
                        .unwrap_or(STAGE_CONTEXT);
                    if stage == STAGE_FOLD {
                        // 折叠期裁定还没有台账行:补记进暂存,摘要到达时随行出账
                        if let Some((_, _, rec)) =
                            self.fold_stash.as_mut().and_then(|s| s.decision.as_mut())
                        {
                            rec.pruned = Some(items.len() as u64);
                        } else {
                            self.settle_pruned(items.len() as u64, stage);
                        }
                    } else {
                        self.settle_pruned(items.len() as u64, stage);
                    }
                }
            }
            "decision/answered" => {
                let id = ev.data["id"].as_str().unwrap_or_default();
                let ok = ev.data["ok"].as_bool().unwrap_or(false);
                let answers = ok
                    .then(|| ev.data.get("answers").filter(|a| !a.is_null()).cloned())
                    .flatten();
                let error = (!ok).then(|| {
                    ev.data["error"]
                        .as_str()
                        .unwrap_or("decision failed")
                        .to_string()
                });
                let duration_ms = ev.data["durationMs"].as_i64().unwrap_or(0);
                // 暂存中的折叠裁决优先收口(它还没有台账行)
                let stashed = self
                    .fold_stash
                    .as_mut()
                    .and_then(|s| s.decision.as_mut())
                    .filter(|(_, _, d)| d.id == id);
                match stashed {
                    Some((_, _, d)) => {
                        d.answers = answers;
                        d.error = error;
                        d.duration_ms = duration_ms;
                    }
                    None => self.settle_decision(id, answers, error, duration_ms),
                }
            }
            // 折叠终局 failed:摘要不会来了(自动路径失败是静默的 Skipped)
            // ——暂存兜底出账,收据不悬置到下一次折叠或 turn 结束
            "compaction/progress" => {
                if ev.data["phase"].as_str() == Some("failed") {
                    self.flush_fold_stash();
                }
            }
            "compaction/summary" => {
                let summary = ev.data["summary"].as_str().unwrap_or_default();
                let (fold, decision, elapsed) = self.compose_fold(ev);
                self.stage_record(TrajectoryRecord {
                    index: 0,
                    seq: ev.seq,
                    kind: "compacted".into(),
                    turn: if self.turn == 0 {
                        None
                    } else {
                        Some(self.turn)
                    },
                    group: "Message".into(),
                    turn_start: !self.turn_has_record && self.turn > 0,
                    text: if summary.trim().is_empty() {
                        "Context compacted".into()
                    } else {
                        one_line(summary, 200)
                    },
                    result: None,
                    is_error: false,
                    // 本次折叠耗时(审计 → 摘要;审计缺席 = 未知)
                    time_seconds: elapsed,
                    started_at: Some(ev.time),
                    request_number: None,
                    input: None,
                    output: None,
                    think: None,
                    ttft_ms: None,
                    payload: None,
                    output_detail: if summary.is_empty() {
                        None
                    } else {
                        Some(summary.to_string())
                    },
                    thinking_detail: None,
                    system_prompt: None,
                    tools_catalog: None,
                    schema_detail: None,
                    source: None,
                    decision,
                    fold,
                });
                if self.turn > 0 {
                    self.turn_has_record = true;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
