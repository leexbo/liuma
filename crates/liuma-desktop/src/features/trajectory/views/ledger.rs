//! ['台账行模型与视图缓存:行 / 折叠态 / span / 折叠带、RecordIndex、LedgerCache']

use super::*;
// ── 台账行模型(折叠/摘要/边界重建)──────────────

/// 一行台账(渲染模型)
pub(crate) enum LedgerRow {
    /// 「加载更早」行(30px)
    LoadEarlier,
    /// Turn 折叠摘要行(20px)
    TurnSummary {
        turn: u64,
        steps: usize,
        tools: usize,
    },
    /// Calls 折叠摘要行(20px)
    CallSummary {
        message_index: u64,
        count: usize,
        names: Vec<String>,
    },
    /// 记录行(30px);turn_start 为过滤后重算的轮首。
    /// `rec_ix` = records 下标:行描述不持借用,虚拟列表按 index 解引用
    Record { rec_ix: usize, turn_start: bool },
}

impl LedgerRow {
    /// 行型(定高行:类型序列相同 = 总内容高不变,列表可零操作)
    pub(super) fn kind(&self) -> u8 {
        match self {
            LedgerRow::LoadEarlier => 0,
            LedgerRow::TurnSummary { .. } => 1,
            LedgerRow::CallSummary { .. } => 2,
            LedgerRow::Record { .. } => 3,
        }
    }
}

/// 搜索命中(空格分词 AND、大小写不敏感)
pub(super) fn search_hit(rec: &TrajectoryRecord, query: &str) -> bool {
    let tokens: Vec<String> = query.split_whitespace().map(|t| t.to_lowercase()).collect();
    if tokens.is_empty() {
        return true;
    }
    let mut hay = format!(
        "{} {} {} {} ",
        rec.kind,
        rec.text,
        rec.result.as_deref().unwrap_or(""),
        rec.group,
    );
    if let Some(t) = rec.turn {
        hay.push_str(&format!("turn {t} "));
    }
    for f in [&rec.payload, &rec.output_detail, &rec.thinking_detail]
        .into_iter()
        .flatten()
    {
        hay.push(' ');
        hay.push_str(&f.to_lowercase());
    }
    let hay = hay.to_lowercase();
    tokens.iter().all(|t| hay.contains(t))
}

/// 折叠判定输入(渲染期从 store 快照)
pub(super) struct CollapseState {
    pub(super) all_turns: bool,
    pub(super) turns: HashSet<u64>,
    pub(super) all_calls: bool,
    pub(super) calls: HashSet<u64>,
}

impl CollapseState {
    pub(super) fn turn_collapsed(&self, turn: u64) -> bool {
        self.all_turns ^ self.turns.contains(&turn)
    }
    pub(super) fn call_collapsed(&self, message_index: u64) -> bool {
        self.all_calls ^ self.calls.contains(&message_index)
    }
}

/// 可见记录 → 渲染行(搜索/时间线选区过滤 + turn/calls 折叠 + 轮首重算)
pub(super) fn build_rows(
    records: &[TrajectoryRecord],
    visible: &[bool],
    collapse: &CollapseState,
) -> Vec<LedgerRow> {
    let mut rows: Vec<LedgerRow> = Vec::new();
    let mut seen_turns: HashSet<u64> = HashSet::new();
    let mut i = 0;
    while i < records.len() {
        if !visible[i] {
            i += 1;
            continue;
        }
        let rec = &records[i];
        let turn_start = rec.turn.is_some_and(|t| seen_turns.insert(t));
        // 轮折叠:保留首条,其余计步数
        if let Some(t) = rec.turn
            && turn_start
            && collapse.turn_collapsed(t)
        {
            let mut steps = 0usize;
            let mut tools = 0usize;
            let mut j = i + 1;
            while j < records.len() {
                let r = &records[j];
                if !visible[j] {
                    j += 1;
                    continue;
                }
                if r.turn != Some(t) {
                    break;
                }
                steps += 1;
                if r.kind == "tool" {
                    tools += 1;
                }
                j += 1;
            }
            rows.push(LedgerRow::Record {
                rec_ix: i,
                turn_start,
            });
            rows.push(LedgerRow::TurnSummary {
                turn: t,
                steps,
                tools,
            });
            i = j;
            continue;
        }
        // Calls 折叠:assistant 步消息后的连续工具行并入摘要
        if rec.kind == "message"
            && rec.group.starts_with("Step")
            && collapse.call_collapsed(rec.index)
        {
            let mut j = i + 1;
            let mut names: Vec<String> = Vec::new();
            let mut count = 0usize;
            while j < records.len() {
                let r = &records[j];
                if !visible[j] {
                    j += 1;
                    continue;
                }
                if r.kind != "tool" || r.group != rec.group {
                    break;
                }
                let (name, _) = split_tool_text(&r.text);
                let name = name.to_string();
                if !names.contains(&name) {
                    names.push(name);
                }
                count += 1;
                j += 1;
            }
            rows.push(LedgerRow::Record {
                rec_ix: i,
                turn_start,
            });
            if count > 0 {
                rows.push(LedgerRow::CallSummary {
                    message_index: rec.index,
                    count,
                    names,
                });
            }
            i = j;
            continue;
        }
        rows.push(LedgerRow::Record {
            rec_ix: i,
            turn_start,
        });
        i += 1;
    }
    rows
}

// ── 时间线投影(sequence/duration 双模式)──────

/// 一条投影条形(域归一化 0..1)
#[derive(Clone)]
pub(super) struct TlSpan {
    pub(super) x0: f64,
    pub(super) x1: f64,
    pub(super) record_index: u64,
    pub(super) kind: String,
    pub(super) is_error: bool,
    /// 助手条 TTFT 分界(条内 0..1;None = 单色)
    pub(super) ttft_split: Option<f64>,
}

/// 投影:sequence = 等宽序列;duration = 按耗时、压缩 idle gap
pub(super) fn build_spans(records: &[TrajectoryRecord], duration_mode: bool) -> Vec<TlSpan> {
    let entries: Vec<&TrajectoryRecord> =
        records.iter().filter(|r| r.started_at.is_some()).collect();
    if entries.is_empty() {
        return vec![];
    }
    let n = entries.len();
    if !duration_mode {
        return entries
            .iter()
            .enumerate()
            .map(|(i, r)| TlSpan {
                x0: i as f64 / n as f64,
                x1: (i + 1) as f64 / n as f64,
                record_index: r.index,
                kind: r.kind.clone(),
                is_error: r.is_error,
                ttft_split: assistant_ttft_split(r),
            })
            .collect();
    }
    let durs: Vec<f64> = entries
        .iter()
        .map(|r| r.time_seconds.unwrap_or(0.) * 1000.)
        .collect();
    let total: f64 = durs.iter().sum();
    if total <= 0. {
        return build_spans(records, false);
    }
    let mut acc = 0.;
    entries
        .iter()
        .zip(durs)
        .map(|(r, d)| {
            let x0 = acc / total;
            acc += d;
            TlSpan {
                x0,
                x1: acc / total,
                record_index: r.index,
                kind: r.kind.clone(),
                is_error: r.is_error,
                ttft_split: assistant_ttft_split(r),
            }
        })
        .collect()
}

/// 助手条 TTFT 分界 = ttft / 总时长(计时完整才有)
pub(super) fn assistant_ttft_split(rec: &TrajectoryRecord) -> Option<f64> {
    if rec.kind != "message" {
        return None;
    }
    let ttft = rec.ttft_ms? as f64;
    let total = rec.time_seconds? * 1000.;
    if ttft <= 0. || total <= ttft {
        return None;
    }
    Some(ttft / total)
}

/// 时间线上的折叠带(域归一化 0..1)
#[derive(Clone)]
pub(super) struct FoldBand {
    pub(super) x0: f64,
    pub(super) x1: f64,
    /// 遮蔽区间起点早于已载窗口(左端不从 0 假装完整)
    pub(super) clipped: bool,
    /// 被点击时选中的台账行(那一次折叠的 compacted 记录)
    pub(super) record_index: u64,
}

/// 折叠带投影:每次折叠遮蔽的 seq 区间 → 条形的 x 区间。
///
/// 映射复用 [`build_spans`] 的结果(sequence 等差 / duration 按耗时,
/// 两条路都不必各自再算一遍);区间端点落在窗口外时退到 0(左)/ 折叠行
/// 自身位置(右),并以 `clipped` 标注——「更早」是有信息量的,
/// 假装完整不是。
pub(super) fn build_fold_bands(records: &[TrajectoryRecord], spans: &[TlSpan]) -> Vec<FoldBand> {
    let first_seq = records.first().map(|r| r.seq).unwrap_or(0);
    let x_of = |ix: u64| {
        spans
            .iter()
            .find(|sp| sp.record_index == ix)
            .map(|sp| (sp.x0, sp.x1))
    };
    let mut out = Vec::new();
    for rec in records.iter().filter(|r| r.kind == "compacted") {
        let Some(f) = rec.fold.as_ref() else {
            continue;
        };
        let covered: Vec<(f64, f64)> = records
            .iter()
            .filter(|r| r.seq >= f.shadowed_start && r.seq <= f.shadowed_end)
            .filter_map(|r| x_of(r.index))
            .collect();
        // 遮蔽区间整体不在窗口(翻页后):退到折叠行自身的位置画一条窄带
        // ——带要说的是「这里折过一次」,不是伪造一段区间
        let xs = if covered.is_empty() {
            match x_of(rec.index) {
                Some((x0, x1)) => vec![(x0, x0.max(x1 - 0.004))],
                None => continue,
            }
        } else {
            covered
        };
        let x0 = xs.iter().map(|(a, _)| *a).fold(f64::MAX, f64::min);
        let x1 = xs.iter().map(|(_, b)| *b).fold(f64::MIN, f64::max);
        out.push(FoldBand {
            x0,
            x1,
            clipped: f.shadowed_start < first_seq,
            record_index: rec.index,
        });
    }
    out
}

/// 条形主色(USER 蓝/TOOL 琥珀/error 红/ASSISTANT 紫)
pub(super) fn span_color(span: &TlSpan, cx: &App) -> Rgba {
    let d = theme::is_dark(cx);
    if span.is_error {
        return theme::danger(cx);
    }
    match span.kind.as_str() {
        "user" => theme::brand(cx),
        "tool" => TOOL_AMBER(d),
        "message" => ASSISTANT_VIOLET(d),
        _ => theme::label_3(cx),
    }
}

// ── 渲染期快照 ─────────────────────────────────────────────────

/// store 一次性读出(避免借用交叉;同 chat_pane 的预取模式)
pub(super) struct Snap<'a> {
    /// 台账(**借用**;此前为每帧 `clone()`——大会话下含 payload /
    /// thinking / system_prompt 的整表深拷贝是滚动卡顿与分配抖动之源)
    pub(super) view: &'a TrajectoryView,
    /// 记录集派生索引(检查器查找用)
    pub(super) index: Option<&'a RecordIndex>,
    /// 检查器选中记录所属轮(每帧算一次;此前 `record_row` **每行**重扫
    /// 全表找选中记录 —— 虚拟化后是「可视行数 × 记录数」的每帧成本)
    pub(super) inspector_turn: Option<u64>,
    pub(super) duration: bool,
    pub(super) collapse: CollapseState,
    pub(super) inspector: Option<InspectTarget>,
    pub(super) inspector_tab: Option<&'static str>,
    pub(super) last_tab: &'static str,
    pub(super) raw_thinking: bool,
    pub(super) json_expanded: HashSet<String>,
    pub(super) expanded_tools: HashSet<String>,
    pub(super) selection: Option<(f64, f64)>,
    pub(super) viewport: Option<(f64, f64)>,
    pub(super) draft: Option<(f64, f64)>,
    pub(super) inspector_width: f32,
}

/// 记录集派生索引(记录变化时一次遍历建齐)。
///
/// 检查器此前三处查找都靠全表扫(`previous_system_snapshot` /
/// `parent_message` / `step_tool_calls`),台账行内还有一处「选中轮」全表扫
/// ——虚拟化后每帧每可视行各扫一遍全表(可视 50 行 × 2000 记录 = 十万级)。
/// 本索引把三者降为 O(1)/O(k)(k = 该步工具数)
pub(crate) struct RecordIndex {
    /// 记录 index → 显示序下标
    pub(super) pos_of: std::collections::HashMap<u64, usize>,
    /// 每行:此前最近一条「带 System Prompt 快照的 SYSTEM 记录」下标
    pub(super) prev_system: Vec<Option<usize>>,
    /// 每行:同 (turn, group) 内此前最近一条 message 下标
    pub(super) parent_msg: Vec<Option<usize>>,
    /// (turn, group) → 该步全部工具记录下标(显示序)
    pub(super) tool_sibs: std::collections::HashMap<(Option<u64>, String), Vec<usize>>,
}

impl RecordIndex {
    pub(super) fn build(records: &[TrajectoryRecord]) -> Self {
        let mut pos_of = std::collections::HashMap::with_capacity(records.len());
        let mut prev_system = Vec::with_capacity(records.len());
        let mut parent_msg = Vec::with_capacity(records.len());
        let mut tool_sibs: std::collections::HashMap<(Option<u64>, String), Vec<usize>> =
            std::collections::HashMap::new();
        // 前一个「带快照 SYSTEM」下标 / 同步前一条 message 下标(前向扫描)
        let mut last_system: Option<usize> = None;
        let mut last_msg: std::collections::HashMap<(Option<u64>, String), usize> =
            std::collections::HashMap::new();
        for (i, r) in records.iter().enumerate() {
            pos_of.insert(r.index, i);
            prev_system.push(last_system);
            let key = (r.turn, r.group.clone());
            // 严格早于本行:先取后写(message 自身不作自己的父)
            parent_msg.push(
                last_msg
                    .get(&key)
                    .copied()
                    .filter(|j| records[*j].index < r.index),
            );
            if r.kind == "message" {
                last_msg.insert(key.clone(), i);
            }
            if r.kind == "system" && r.system_prompt.is_some() {
                last_system = Some(i);
            }
            if r.kind == "tool" {
                tool_sibs.entry(key).or_default().push(i);
            }
        }
        Self {
            pos_of,
            prev_system,
            parent_msg,
            tool_sibs,
        }
    }

    /// 前一个带 System Prompt 快照的 SYSTEM 记录(Diff 页左侧)
    pub(super) fn previous_system_snapshot<'r>(
        &self,
        records: &'r [TrajectoryRecord],
        r: &TrajectoryRecord,
    ) -> Option<&'r TrajectoryRecord> {
        let i = *self.pos_of.get(&r.index)?;
        self.prev_system
            .get(i)
            .copied()
            .flatten()
            .map(|j| &records[j])
    }

    /// 同 (turn, group) 内此前最近一条 message
    pub(super) fn parent_message<'r>(
        &self,
        records: &'r [TrajectoryRecord],
        r: &TrajectoryRecord,
    ) -> Option<&'r TrajectoryRecord> {
        let i = *self.pos_of.get(&r.index)?;
        self.parent_msg
            .get(i)
            .copied()
            .flatten()
            .map(|j| &records[j])
    }

    /// 该步全部工具记录(显示序)
    pub(super) fn step_tool_calls<'r, 'i>(
        &'i self,
        records: &'r [TrajectoryRecord],
        r: &TrajectoryRecord,
    ) -> impl Iterator<Item = &'r TrajectoryRecord> + 'i
    where
        'r: 'i,
    {
        self.tool_sibs
            .get(&(r.turn, r.group.clone()))
            .into_iter()
            .flatten()
            .map(move |j| &records[*j])
    }

    /// 按记录 index 取记录(检查器选中的那一行)
    pub(super) fn get<'r>(
        &self,
        records: &'r [TrajectoryRecord],
        index: u64,
    ) -> Option<&'r TrajectoryRecord> {
        self.pos_of.get(&index).map(|i| &records[*i])
    }
}

/// 行槽/投影缓存签名:任一项变化都会改变行集合或投影条,故变化即重建
#[derive(Clone, PartialEq)]
pub(super) struct LedgerSig {
    /// 台账数据版本(拉取/翻页/增量各 +1)
    pub(super) version: u64,
    /// 数据指纹(O(1) 派生量)。版本号由各写入点维护,指纹兜住「忘了 +1」
    /// 的路径(测试直接替换 records、外部直接改折叠集合等):缓存键必须由
    /// 依赖的数据派生,不能只信手工计数器
    pub(super) records: usize,
    pub(super) first_index: Option<u64>,
    pub(super) last_index: Option<u64>,
    pub(super) total: u64,
    pub(super) has_older: bool,
    pub(super) requests: usize,
    /// 折叠态版本(折叠切换单调 +1)
    pub(super) collapse_ver: u64,
    /// 折叠形状(覆盖绕过版本号的直接改动:搜索页会直接改折叠集合)
    pub(super) all_turns: bool,
    pub(super) turns: usize,
    pub(super) all_calls: bool,
    pub(super) calls: usize,
    /// 搜索串(空 = 不过滤)
    pub(super) search: String,
    /// 时间线 duration 模式
    pub(super) duration: bool,
    /// 时间线选区(域归一化;None = 全览)
    pub(super) selection: Option<(f64, f64)>,
    /// 时间线拖拽草稿选区
    pub(super) draft: Option<(f64, f64)>,
}

/// 行槽与投影行缓存(签名守卫)。虚拟列表每帧按 index 直读本缓存,故
/// `build_spans` / `build_fold_bands` / 可见性过滤 / `build_rows` 只在签名
/// 变化时跑——稳态帧与滚动帧免除全部 O(n) 预计算
pub(crate) struct LedgerCache {
    pub(super) sig: LedgerSig,
    /// 时间线投影条
    pub(super) spans: Vec<TlSpan>,
    /// 投影条上的折叠带
    pub(super) bands: Vec<FoldBand>,
    /// 台账行槽(「加载更早」前缀 + 数据行)
    pub(crate) rows: Vec<LedgerRow>,
    /// 记录集派生索引(检查器 O(1) 查找)
    pub(super) index: RecordIndex,
}

/// 可见性 = 搜索 ∧ 时间线选区(选区按投影条重叠;无条目记录被移出)
pub(super) fn visible_records(
    records: &[TrajectoryRecord],
    spans: &[TlSpan],
    search: &str,
    range: Option<(f64, f64)>,
) -> Vec<bool> {
    let searching = !search.trim().is_empty();
    records
        .iter()
        .map(|r| {
            let ok_search = !searching || search_hit(r, search);
            let ok_range = match range {
                None => true,
                Some((a, b)) => spans
                    .iter()
                    .any(|sp| sp.record_index == r.index && sp.x1 > a && sp.x0 < b),
            };
            ok_search && ok_range
        })
        .collect()
}

/// 重建行槽/投影缓存(签名命中即返回)。渲染前调用
pub(crate) fn refresh_view_cache(st: &mut AppStore, cx: &App) {
    let search = st
        .trajectory
        .trajectory_search
        .as_ref()
        .map(|e| e.read(cx).value().to_string())
        .unwrap_or_default();
    let view = &st.trajectory.trajectory;
    let sig = LedgerSig {
        version: st.trajectory.trajectory_version,
        records: view.records.len(),
        first_index: view.records.first().map(|r| r.index),
        last_index: view.records.last().map(|r| r.index),
        total: view.total,
        has_older: view.has_older,
        requests: view.requests.len(),
        collapse_ver: st.trajectory.collapse_ver,
        all_turns: st.trajectory.all_turns_collapsed,
        turns: st.trajectory.collapsed_turns.len(),
        all_calls: st.trajectory.all_calls_collapsed,
        calls: st.trajectory.collapsed_calls.len(),
        search,
        duration: st.trajectory.trajectory_duration,
        selection: st.trajectory.timeline_selection,
        draft: st.trajectory.timeline_draft,
    };
    if st
        .trajectory
        .view_cache
        .as_ref()
        .is_some_and(|c| c.sig == sig)
    {
        return;
    }
    // 形状变化前的可视锚:当前顶行所在记录(折叠/搜索后据此复位视口,
    // 免长台账跳回顶部)
    let anchor_rec_ix = st.trajectory.view_cache.as_ref().and_then(|c| {
        let top = st.trajectory.trajectory_list.logical_scroll_top();
        c.rows.get(top.item_ix..)?.iter().find_map(|r| match r {
            LedgerRow::Record { rec_ix, .. } => Some(*rec_ix),
            _ => None,
        })
    });

    let records = &st.trajectory.trajectory.records;
    let spans = build_spans(records, sig.duration);
    let bands = build_fold_bands(records, &spans);
    let collapse = CollapseState {
        all_turns: st.trajectory.all_turns_collapsed,
        turns: st.trajectory.collapsed_turns.clone(),
        calls: st.trajectory.collapsed_calls.clone(),
        all_calls: st.trajectory.all_calls_collapsed,
    };
    let visible = visible_records(records, &spans, &sig.search, sig.selection.or(sig.draft));
    let mut rows: Vec<LedgerRow> = Vec::new();
    if st.trajectory.trajectory.has_older {
        rows.push(LedgerRow::LoadEarlier);
    }
    rows.extend(build_rows(records, &visible, &collapse));

    st.trajectory.view_cache = Some(LedgerCache {
        sig,
        spans,
        bands,
        rows,
        index: RecordIndex::build(records),
    });
    sync_trajectory_rows(st, anchor_rec_ix);
}
