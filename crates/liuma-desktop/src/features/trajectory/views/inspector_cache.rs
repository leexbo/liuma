//! ['检查器缓存:按记录类型预备的正文(工具行 / diff 行 / json token)与几何']

use super::*;
// ── 检查器正文派生缓存 ─────────────────────────────────────────

/// 单行 JSON 分色 token(pretty JSON 的行级切分)
pub(super) type JsonTokens = Vec<(JKind, String)>;

/// Diff 行(操作 + 文本)
pub(super) type DiffLine = (DiffOp, String);

/// Tools 页单工具行(目录卡数据;参数 pretty/token 只在展开过才建)
pub(super) struct ToolRow {
    pub(super) name: String,
    pub(super) description: String,
    /// parameters 字段在场(object/array 形态才出 JSON 块)
    pub(super) has_params: bool,
    /// pretty 文本的逐行 token(展开过才建一次;渲染只建 div,不再分词)
    pub(super) params_tokens: Option<Rc<Vec<JsonTokens>>>,
}

/// 检查器正文派生数据(单槽 = 当前 target+tab)。**只存纯数据**:
/// 颜色/文案渲染期从 cx 取,主题或语言切换后无需失效
pub(super) enum InspectorBody {
    /// Tools 页目录卡
    Tools(Vec<ToolRow>),
    /// Diff 页行 diff(None = 该节无变化;两节皆 None 出缺省占位)
    Diff {
        system: Option<Vec<DiffLine>>,
        tools: Option<Vec<DiffLine>>,
    },
    /// Schema 页:解析后的 spec + 头部字段(免每帧 from_str)
    Schema {
        name: String,
        description: String,
        spec: Rc<serde_json::Value>,
    },
    /// Source 页:pretty 结果
    Source(String),
    /// 无可缓存目标(tab 数据极薄或记录缺位)
    None,
}

/// 检查器正文缓存签名(与 LedgerSig 同哲学:版本 + 形状守卫 +
/// 交互态版本;缓存键由依赖的数据派生)
#[derive(Clone, PartialEq)]
pub(super) struct InspectorSig {
    pub(super) version: u64,
    pub(super) records: usize,
    pub(super) first_index: Option<u64>,
    pub(super) last_index: Option<u64>,
    pub(super) target: InspectTarget,
    pub(super) tab: &'static str,
    /// Tools 页展开集版本(决定哪些工具建了参数派生)
    pub(super) tools_ver: u64,
    pub(super) tools_len: usize,
}

/// 检查器正文缓存(签名守卫)。Tools/Diff/Schema/Source 页的
/// pretty 序列化、逐行 tokenize、LCS 都是纯函数于记录数据——
/// 流式增量每帧 notify 时整页重算 = 打开期间卡顿之源
pub(crate) struct InspectorCache {
    pub(super) sig: InspectorSig,
    pub(super) body: InspectorBody,
}

/// 重建检查器正文派生缓存(签名命中即返回)。渲染前调用,须在
/// refresh_view_cache 之后(index 借 view_cache)
pub(crate) fn refresh_inspector_cache(st: &mut AppStore) {
    use crate::features::trajectory::store::InspectTarget;
    let view = &st.trajectory.trajectory;
    let index = st.trajectory.view_cache.as_ref().map(|c| &c.index);
    let Some(target) = st.trajectory.inspector else {
        if st.trajectory.inspector_cache.is_some() {
            st.trajectory.inspector_cache = None; // 关检查器即弃
        }
        return;
    };
    let Some(record) = (match target {
        InspectTarget::Record(ix) => index.and_then(|i| i.get(&view.records, ix)),
        InspectTarget::Request(_) => None,
    }) else {
        st.trajectory.inspector_cache = None;
        return;
    };
    // tab/diff 判定与 inspector() 一致(显式选择 → 最近访问 → 首 tab)
    let diff_available = record.kind == "system"
        && system_sentinel_key(&record.text) != Some("trajectory.initial_system_prompt")
        && index.is_some_and(|i| i.previous_system_snapshot(&view.records, record).is_some());
    let tabs = inspector_tabs_for(Some(record), diff_available);
    let last_tab = st.trajectory.inspector_last_tab;
    let tab = st
        .trajectory
        .inspector_tab
        .filter(|t| tabs.contains(t))
        .unwrap_or_else(|| {
            if tabs.contains(&last_tab) {
                last_tab
            } else {
                tabs.first().copied().unwrap_or("summary")
            }
        });
    let sig = InspectorSig {
        version: st.trajectory.trajectory_version,
        records: view.records.len(),
        first_index: view.records.first().map(|r| r.index),
        last_index: view.records.last().map(|r| r.index),
        target,
        tab,
        tools_ver: st.trajectory.expanded_tools_ver,
        tools_len: st.trajectory.expanded_inspector_tools.len(),
    };
    if st
        .trajectory
        .inspector_cache
        .as_ref()
        .is_some_and(|c| c.sig == sig)
    {
        return;
    }
    let prev = index.and_then(|i| i.previous_system_snapshot(&view.records, record));
    let body = match tab {
        "tools" => tools_rows(record, &st.trajectory.expanded_inspector_tools)
            .map(InspectorBody::Tools)
            .unwrap_or(InspectorBody::None),
        "diff" => InspectorBody::Diff {
            system: diff_lines(
                prev.and_then(|p| p.system_prompt.as_deref()),
                record.system_prompt.as_deref(),
            ),
            tools: diff_catalogs(
                prev.and_then(|p| p.tools_catalog.as_deref()),
                record.tools_catalog.as_deref(),
            ),
        },
        "schema" => record
            .schema_detail
            .as_deref()
            .and_then(|raw| {
                serde_json::from_str::<serde_json::Value>(raw)
                    .ok()
                    .map(|spec| InspectorBody::Schema {
                        name: spec_name(&spec),
                        description: spec_field(&spec, "description")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        spec: Rc::new(spec),
                    })
            })
            .unwrap_or(InspectorBody::None),
        "source" => record
            .source
            .as_ref()
            .map(|s| InspectorBody::Source(serde_json::to_string_pretty(s).unwrap_or_default()))
            .unwrap_or(InspectorBody::None),
        _ => InspectorBody::None,
    };
    st.trajectory.inspector_cache = Some(InspectorCache { sig, body });
}

/// 目录卡数据集(catalog 缺位/空 = None)。参数 pretty/token 仅对
/// 展开的工具构建一次——折叠行零参数派生成本
pub(super) fn tools_rows(
    record: &TrajectoryRecord,
    expanded: &HashSet<String>,
) -> Option<Vec<ToolRow>> {
    let catalog = record.tools_catalog.as_ref().filter(|c| !c.is_empty())?;
    Some(
        catalog
            .iter()
            .map(|t| {
                let name = spec_name(t);
                let description = spec_field(t, "description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let params = spec_field(t, "parameters").filter(|v| v.is_object() || v.is_array());
                let params_tokens = match (expanded.contains(&name), params) {
                    (true, Some(p)) => Some(Rc::new(
                        serde_json::to_string_pretty(p)
                            .unwrap_or_default()
                            .lines()
                            .map(json_tokens)
                            .collect::<Vec<_>>(),
                    )),
                    _ => None,
                };
                ToolRow {
                    name,
                    description,
                    has_params: params.is_some(),
                    params_tokens,
                }
            })
            .collect(),
    )
}

/// 两文本行级 diff(None = 缺一方或无变化)
pub(super) fn diff_lines(a: Option<&str>, b: Option<&str>) -> Option<Vec<(DiffOp, String)>> {
    let (a, b) = (a?, b?);
    if a == b {
        return None;
    }
    let la: Vec<&str> = a.lines().collect();
    let lb: Vec<&str> = b.lines().collect();
    Some(line_diff(&la, &lb))
}

/// 两目录 pretty 序列化后行 diff(None = 缺一方或相等)
pub(super) fn diff_catalogs(
    a: Option<&[serde_json::Value]>,
    b: Option<&[serde_json::Value]>,
) -> Option<Vec<(DiffOp, String)>> {
    let (a, b) = (a?, b?);
    if a == b {
        return None;
    }
    let pa = serde_json::to_string_pretty(a).unwrap_or_default();
    let pb = serde_json::to_string_pretty(b).unwrap_or_default();
    let la: Vec<&str> = pa.lines().collect();
    let lb: Vec<&str> = pb.lines().collect();
    Some(line_diff(&la, &lb))
}

/// 行槽对齐 ListState。行高按型定值(记录 30px;摘要行 20px;「加载更早」
/// 30px),故只按**行型序列**判变化,不做无谓重排:
/// - 序列同长同型 = 纯内容更新(流式 upsert / 状态翻转),列表零操作;
/// - 纯追加 → `splice(old..old, added)`(新项 Unmeasured,入视口才测高);
/// - 纯前插 → `splice(0..0, added)`:list 内部把 `logical_scroll_top` 的
///   `item_ix` 平移 +added 且保留已测高度,「加载更早」不跳视口;
/// - 形状变化(折叠/搜索/换会话)→ `reset` + 按锚记录复位视口
pub(super) fn sync_trajectory_rows(st: &mut AppStore, anchor_rec_ix: Option<usize>) {
    let Some(cache) = st.trajectory.view_cache.as_ref() else {
        return;
    };
    let kinds: Vec<u8> = cache.rows.iter().map(LedgerRow::kind).collect();
    let old = std::mem::replace(&mut st.trajectory.row_kinds, kinds.clone());
    if old == kinds {
        return; // 行型未变 = 总高未变
    }
    let list = st.trajectory.trajectory_list.clone();
    let (old_len, new_len) = (old.len(), kinds.len());
    if old_len < new_len {
        let added = new_len - old_len;
        if kinds[..old_len] == old[..] {
            list.splice(old_len..old_len, added); // 纯追加
            return;
        }
        if kinds[added..] == old[..] {
            list.splice(0..0, added); // 纯前插(滚动位自动平移)
            return;
        }
    }
    // 形状变化:重建 + 复位到原可视记录。reset 会清掉 logical_scroll_top,
    // 位置自此不可信(见 store::scroll_pos_known),须等下一次真滚动
    st.trajectory.scroll_pos_known = false;
    list.reset(new_len);
    if let Some(target) = anchor_rec_ix
        && let Some(ix) = cache
            .rows
            .iter()
            .position(|r| matches!(r, LedgerRow::Record { rec_ix, .. } if *rec_ix == target))
    {
        list.scroll_to(gpui_kit::ListOffset {
            item_ix: ix,
            offset_in_item: px(0.),
        });
    }
}

pub(super) fn snap(st: &AppStore) -> Snap<'_> {
    let index = st.trajectory.view_cache.as_ref().map(|c| &c.index);
    let inspector_turn = match st.trajectory.inspector {
        Some(InspectTarget::Record(ix)) => index
            .and_then(|i| i.get(&st.trajectory.trajectory.records, ix))
            .and_then(|r| r.turn),
        _ => None,
    };
    Snap {
        view: &st.trajectory.trajectory,
        index,
        inspector_turn,
        duration: st.trajectory.trajectory_duration,
        collapse: CollapseState {
            all_turns: st.trajectory.all_turns_collapsed,
            turns: st.trajectory.collapsed_turns.clone(),
            all_calls: st.trajectory.all_calls_collapsed,
            calls: st.trajectory.collapsed_calls.clone(),
        },
        inspector: st.trajectory.inspector,
        inspector_tab: st.trajectory.inspector_tab,
        last_tab: st.trajectory.inspector_last_tab,
        raw_thinking: st.trajectory.inspector_raw_thinking,
        json_expanded: st.trajectory.json_expanded.clone(),
        expanded_tools: st.trajectory.expanded_inspector_tools.clone(),
        selection: st.trajectory.timeline_selection,
        viewport: st.trajectory.timeline_viewport,
        draft: st.trajectory.timeline_draft,
        inspector_width: st.trajectory.inspector_width,
    }
}

/// track bounds 共享单元格(渲染期 canvas 写入,事件闭包读取;
/// GPUI 渲染单线程串行,thread-local 安全)
pub(super) fn track_bounds_cell() -> Rc<Cell<Option<Bounds<Pixels>>>> {
    thread_local! {
        static CELL: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::default();
    }
    CELL.with(|c| c.clone())
}

/// 窗口 x → track 原始分数 0..1
pub(super) fn local_frac(cell: &Rc<Cell<Option<Bounds<Pixels>>>>, window_x: Pixels) -> Option<f64> {
    let b = cell.get()?;
    let w = f32::from(b.size.width).max(1.) as f64;
    Some(f32::from(window_x - b.origin.x) as f64 / w)
}
