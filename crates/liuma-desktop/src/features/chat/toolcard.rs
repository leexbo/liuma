//! 工具卡家族:渲染意图(ToolView wire 形态)的桌面窄化 + read/
//! search/diff 三张卡。
//!
//! 窄化是线界健壮性:视图跨事件线而来,非法/未知 `card` → None →
//! 通用 IN/OUT 卡(防御姿态)。UI 只 switch
//! `card`,从不 switch 工具名。
//!
//! 家族几何:rounded 12、bg `theme::code(cx)`(#1b1b1c)、
//! 聊天位 `ml(4)`、Menlo 正文 13/22、`pre` 不软换行(内层列无定宽 →
//! MaxContent 单行测宽,外层横向滚动)、复制钮 label-secondary
//! 「复制→复制成功」同色、head/tail cap 8(4 头 + 4 尾 +「… 其余 N 行」
//! /「收起」)。read/search 横幅 bg `theme::card(cx)`(bluish-850 banner
//! token);diff 无横幅(浮动复制钮)。

use gpui_kit::AppContext as _;
use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::diff::{
    Diff, DiffDecoration, DiffFile, DiffGutterMarker, DiffLinePosition, DiffLineRange, DiffSide,
    DiffState,
};
use gpui_kit::component::{Icon, IconName, Sizable as _, StyledExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Entity, Hsla, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement,
    Styled, div, px,
};
use tracing::warn;

use super::projection::relativize;
use crate::kits::filetype::{class_icon, file_class};
use crate::kits::highlight::Span;
use crate::kits::i18n::t;
use crate::kits::theme;
use crate::shell::store::AppStore;

// ── 窄化类型(防御性逐字段校验)────────────────────────────────

/// 终端卡详情(Terminal 视图)
pub(crate) struct TerminalDetail {
    pub(crate) exit_code: Option<i32>,
    pub(crate) signal: Option<String>,
    pub(crate) cwd: Option<String>,
}

/// read 卡素材(Read 视图)
pub(crate) struct ReadCard {
    pub(crate) path: String,
    pub(crate) lines: Vec<(u64, String)>,
    pub(crate) total_lines: u64,
    pub(crate) lang: Option<String>,
}

/// 一个文件的分组匹配
pub(crate) struct FileGroup {
    pub(crate) path: String,
    pub(crate) matches: Vec<(u64, String)>,
}

/// search 卡素材(两形态)
pub(crate) enum SearchCard {
    Matches {
        files: Vec<FileGroup>,
        truncated: bool,
        total: u64,
    },
    Paths {
        paths: Vec<String>,
        truncated: bool,
        total: u64,
    },
}

/// 一条文件变更
pub(crate) struct DiffHunk {
    pub(crate) path: String,
    pub(crate) old_text: Option<String>,
    pub(crate) new_text: String,
}

/// diff 卡素材(Diff 视图;call 意图与 result 事实同构)
pub(crate) struct DiffCard {
    pub(crate) diffs: Vec<DiffHunk>,
}

/// present 卡素材(交付宣告)
pub(crate) struct PresentCard {
    pub(crate) path: String,
    pub(crate) description: Option<String>,
}

/// 窄化后的卡视图(路由用)
pub(crate) enum CardView {
    Terminal(TerminalDetail),
    Read(ReadCard),
    Search(SearchCard),
    Diff(DiffCard),
    Present(PresentCard),
}

/// 非法/未知视图 → None(通用 IN/OUT 卡);逐字段校验,任一不符即拒
pub(crate) fn narrow(view: &serde_json::Value) -> Option<CardView> {
    let card = view["card"].as_str()?;
    match card {
        "terminal" => Some(CardView::Terminal(TerminalDetail {
            exit_code: view["exitCode"].as_i64().map(|c| c as i32),
            signal: view["signal"].as_str().map(str::to_string),
            cwd: view["cwd"].as_str().map(str::to_string),
        })),
        "read" => Some(CardView::Read(ReadCard {
            path: view["path"].as_str()?.to_string(),
            lines: view["lines"]
                .as_array()?
                .iter()
                .map(|l| Some((l["number"].as_u64()?, l["text"].as_str()?.to_string())))
                .collect::<Option<Vec<_>>>()?,
            total_lines: view["totalLines"].as_u64()?,
            lang: view["lang"].as_str().map(str::to_string),
        })),
        "search" => {
            let truncated = view["truncated"].as_bool()?;
            let total = view["total"].as_u64()?;
            match view["shape"].as_str()? {
                // RS wire:searchMatches/searchPaths 变体名即形态
                "searchMatches" => Some(CardView::Search(SearchCard::Matches {
                    files: view["files"]
                        .as_array()?
                        .iter()
                        .map(|f| {
                            Some(FileGroup {
                                path: f["path"].as_str()?.to_string(),
                                matches: f["matches"]
                                    .as_array()?
                                    .iter()
                                    .map(|m| {
                                        Some((
                                            m["number"].as_u64()?,
                                            m["text"].as_str()?.to_string(),
                                        ))
                                    })
                                    .collect::<Option<Vec<_>>>()?,
                            })
                        })
                        .collect::<Option<Vec<_>>>()?,
                    truncated,
                    total,
                })),
                "searchPaths" => Some(CardView::Search(SearchCard::Paths {
                    paths: view["paths"]
                        .as_array()?
                        .iter()
                        .map(|p| Some(p.as_str()?.to_string()))
                        .collect::<Option<Vec<_>>>()?,
                    truncated,
                    total,
                })),
                _ => None,
            }
        }
        "diff" => {
            let diffs = view["diffs"]
                .as_array()?
                .iter()
                .map(|d| {
                    Some(DiffHunk {
                        path: d["path"].as_str()?.to_string(),
                        old_text: d["oldText"].as_str().map(str::to_string),
                        new_text: d["newText"].as_str()?.to_string(),
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            // 空 diffs 无卡可画(diffs.length === 0 → null)
            if diffs.is_empty() {
                return None;
            }
            Some(CardView::Diff(DiffCard { diffs }))
        }
        "present" => Some(CardView::Present(PresentCard {
            path: view["path"].as_str()?.to_string(),
            description: view["description"].as_str().map(str::to_string),
        })),
        _ => None,
    }
}

/// 交付卡文案:(主名, 副标题)。副标题回退链 = 模型宣告描述(交付层
/// 「是什么」)→ diff 统计 `+N -M`(变更层「改了多少」)→ 大写扩展名
/// (无扩展名时 "FILE")
pub(crate) fn deliverable_texts(
    path: &str,
    description: Option<&str>,
    stat: Option<(u64, u64)>,
) -> (String, String) {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path).to_string();
    let subtitle = match description.map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => d.to_string(),
        None => match stat {
            Some((added, removed)) => format!("+{added} -{removed}"),
            None => {
                let label = liuma_attachment::file_extension_label(&name);
                if label.is_empty() {
                    "FILE".to_string()
                } else {
                    label
                }
            }
        },
    };
    (name, subtitle)
}

// ── 家族公共件 ────────────────────────────────────────────────

/// 头尾切分算术:head = ceil(cap/2),tail = 余数
struct HeadTail {
    hidden: usize,
    capped: bool,
    head: usize,
    tail: usize,
}

fn head_tail(total: usize, cap: usize, expanded: bool) -> HeadTail {
    let hidden = total.saturating_sub(cap);
    HeadTail {
        hidden,
        capped: hidden > 0 && !expanded,
        head: cap.div_ceil(2),
        tail: cap - cap.div_ceil(2),
    }
}

// ── present 卡 ────────────────────────────────────────────────

/// present 卡:类型 tile(24px 小形态)+ 相对化路径 + 描述/扩展名
/// 副标题;整卡点击 = 侧栏预览(与轮尾交付卡同语义)。家族几何
/// ml(4) / rounded 12 / bg code
pub(crate) fn render_present(
    store: &Entity<AppStore>,
    cx: &App,
    ix: usize,
    card: &PresentCard,
    ws_root: Option<&str>,
) -> gpui_kit::AnyElement {
    let (name, subtitle) = deliverable_texts(&card.path, card.description.as_deref(), None);
    let class = file_class(&name);
    let tint = theme::deliverable_tile_tint(class);
    let s = store.clone();
    let p = card.path.clone();
    let shown = relativize(ws_root, &card.path);
    div()
        .id(("present-card", ix))
        .debug_selector(move || format!("present-card-{ix}"))
        .ml(px(4.))
        .rounded(px(12.))
        .bg(theme::code(cx))
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .py(px(8.))
        .cursor_pointer()
        .hover(|st| st.bg(theme::dock(cx)))
        .on_click(move |_, _, cx| {
            let p = p.clone();
            s.update(cx, |st, cx| st.open_deliverable(&p, cx));
        })
        .child(
            div()
                .size(px(24.))
                .flex_shrink_0()
                .rounded(px(6.))
                .bg(gpui_kit::Rgba { a: 0.14, ..tint })
                .flex()
                .items_center()
                .justify_center()
                .child(class_icon(class, 14.).text_color(tint)),
        )
        .child(
            div()
                .min_w(px(0.))
                .flex_1()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme::label(cx))
                        .truncate()
                        .child(shown),
                )
                .child(
                    div()
                        .text_size(px(10.))
                        .text_color(theme::label_3(cx))
                        .truncate()
                        .child(subtitle),
                ),
        )
        .into_any_element()
}

// ── read 卡 ───────────────────────────────────────────────────

/// read 卡:横幅(path + 窗口计数 + lang + 复制)+ 行号槽正文。
/// 行号槽 48px 右对齐 LABEL_3,内容 LABEL,行高 22,横向滚动
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_read(
    store: &Entity<AppStore>,
    cx: &App,
    ix: usize,
    key: &str,
    card: &ReadCard,
    ws_root: Option<&str>,
) -> gpui_kit::AnyElement {
    let expanded = store.read(cx).chat.card_expanded.contains(key);
    let windowed = (card.lines.len() as u64) < card.total_lines;
    let raw = card
        .lines
        .iter()
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let ht = head_tail(card.lines.len(), CHAT_CARD_MAX_LINES, expanded);
    // 语法高亮(行级有状态,块缓存;lang 缺省/未知名 → None 纯等宽)
    let hl = crate::kits::highlight::highlight_window(
        &format!("{key}·read"),
        card.lang.as_deref(),
        &card
            .lines
            .iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>(),
        theme::is_dark(cx),
    );

    let mut body_rows: Vec<gpui_kit::AnyElement> = card
        .lines
        .iter()
        .enumerate()
        .take(if ht.capped { ht.head } else { usize::MAX })
        .map(|(i, (n, text))| read_line(*n, text, hl.as_ref().map(|h| h[i].as_slice()), cx))
        .collect();
    // 展开/收起行在 hidden>0 时**恒显示**(无条件渲染;
    // 展开后文案切「收起」,不随展开消失)。展开(capped=false)时按钮独立于
    // 头尾切片之外(hidden 仍准确),capped 时插在头尾之间。
    if ht.hidden > 0 {
        body_rows.push(read_expand_row(store, cx, ix, key, ht.hidden));
    }
    if ht.capped {
        body_rows.extend(
            card.lines[card.lines.len() - ht.tail..]
                .iter()
                .enumerate()
                .map(|(i, (n, text))| {
                    let ix0 = card.lines.len() - ht.tail + i;
                    read_line(*n, text, hl.as_ref().map(|h| h[ix0].as_slice()), cx)
                }),
        );
    }

    div()
        .id(("read-card", ix))
        .relative()
        .v_flex()
        .ml(px(4.))
        .rounded(px(12.))
        .bg(theme::code(cx))
        .overflow_hidden()
        .font_family("Menlo")
        .text_size(px(13.))
        .line_height(px(22.))
        // 横幅:label(相对化 + 省略号,12/18)+ [窗口计数 · lang · 复制]
        .child(
            div()
                .flex()
                .min_w(px(0.))
                .items_center()
                .gap(px(12.))
                .px(px(14.))
                .py(px(9.))
                .bg(theme::card(cx))
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .truncate()
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .text_color(theme::label(cx))
                        .child(relativize(ws_root, &card.path)),
                )
                .when(windowed, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .text_color(theme::label_3(cx))
                            .child(t!(
                                "chat.show_rows",
                                shown = card.lines.len(),
                                total = card.total_lines
                            )),
                    )
                })
                .children(card.lang.as_deref().map(|l| {
                    div()
                        .flex_shrink_0()
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .text_color(theme::label_3(cx))
                        .child(l.to_string())
                }))
                // 空窗口无复制钮(复制会以空串覆写剪贴板)
                .when(!card.lines.is_empty(), |el| {
                    el.child(copy_button(
                        store,
                        cx,
                        ("read-copy", ix),
                        &format!("{key}·read"),
                        &raw,
                    ))
                }),
        )
        // 正文:py 12、行号槽 48px(pr 14 右对齐)+ 内容;不软换行横向滚
        .child(
            div()
                .id(("read-body", ix))
                .overflow_scroll()
                .py(px(12.))
                .child(div().v_flex().children(body_rows)),
        )
        .into_any_element()
}

/// 一行读取窗口:行号槽(固定 48px 右对齐)+ 内容行(高亮 spans
/// 横排不折行;无高亮回退单色文本)
fn read_line(number: u64, text: &str, spans: Option<&[Span]>, cx: &App) -> gpui_kit::AnyElement {
    let content = match spans {
        Some(spans) if !spans.is_empty() => {
            // 横排 span(div 默认列向会竖排;pre 不折行 → 行超宽由外层横滚)
            let mut el = div().flex();
            for s in spans {
                el = el.child(div().text_color(s.color).child(s.text.clone()));
            }
            el
        }
        _ => div().text_color(theme::label(cx)).child(text.to_string()),
    };
    div()
        .flex()
        .min_h(px(22.))
        .line_height(px(22.))
        .child(
            div()
                .flex_shrink_0()
                .w(px(48.))
                .pr(px(14.))
                .text_right()
                .text_color(theme::label_3(cx))
                .child(number.to_string()),
        )
        .child(content)
        .into_any_element()
}

/// read 展开钮(让位行号槽:pl 48)
fn read_expand_row(
    store: &Entity<AppStore>,
    cx: &App,
    ix: usize,
    key: &str,
    hidden: usize,
) -> gpui_kit::AnyElement {
    let expanded = store.read(cx).chat.card_expanded.contains(key);
    let s = store.clone();
    let k = key.to_string();
    div()
        .id(("read-expand", ix))
        .debug_selector(move || format!("read-expand-{ix}"))
        .pl(px(48.))
        .min_h(px(22.))
        .line_height(px(22.))
        .cursor_pointer()
        .text_color(theme::label_3(cx))
        .hover(|st| st.text_color(theme::label_2(cx)))
        .child(if expanded {
            t!("common.collapse").to_string()
        } else if hidden == 1 {
            t!("chat.more_rows_one", hidden = hidden).into_owned()
        } else {
            t!("chat.more_rows_other", hidden = hidden).into_owned()
        })
        .on_click(move |_, _, cx| {
            let k = k.clone();
            s.update(cx, |st, cx| st.toggle_card_expanded(&k, cx));
        })
        .into_any_element()
}

// ── search 卡 ─────────────────────────────────────────────────

/// 展平行(头尾切片的统一单元:文件头/匹配行/路径行各占一行)
#[derive(Clone)]
enum SearchRow {
    File {
        path: String,
        count: usize,
        group: usize,
    },
    Match {
        number: u64,
        line: String,
        group: usize,
    },
    Path(String),
}

/// search 卡:header(计数摘要 + 复制)+ matches 分组(paths 列表)。
/// 截断时卡下 recovery footer 由调用方(render_search_footnote)渲染
pub(crate) fn render_search(
    store: &Entity<AppStore>,
    cx: &App,
    ix: usize,
    key: &str,
    card: &SearchCard,
) -> gpui_kit::AnyElement {
    let st = store.read(cx);
    let expanded = st.chat.card_expanded.contains(key);
    let prefix = format!("{key}:");
    let collapsed: std::collections::HashSet<String> = st
        .chat
        .search_collapsed
        .iter()
        .filter(|k| k.starts_with(&prefix))
        .cloned()
        .collect();

    let (rows, summary, copy_text) = match card {
        SearchCard::Matches {
            files,
            truncated,
            total,
        } => {
            let shown: usize = files.iter().map(|f| f.matches.len()).sum();
            let count = if *truncated {
                t!("chat.show_total", shown = shown, total = *total).into_owned()
            } else {
                shown.to_string()
            };
            let summary = t!("chat.match_summary", count = &count, files = files.len());
            let mut rows: Vec<SearchRow> = Vec::new();
            for (group, f) in files.iter().enumerate() {
                rows.push(SearchRow::File {
                    path: f.path.clone(),
                    count: f.matches.len(),
                    group,
                });
                if collapsed.contains(&format!("{key}:{}", f.path)) {
                    continue;
                }
                rows.extend(f.matches.iter().map(|(n, l)| SearchRow::Match {
                    number: *n,
                    line: l.clone(),
                    group,
                }));
            }
            let copy = files
                .iter()
                .map(|f| {
                    [f.path.clone()]
                        .into_iter()
                        .chain(f.matches.iter().map(|(n, l)| format!("{n}: {l}")))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            (rows, summary, copy)
        }
        SearchCard::Paths {
            paths,
            truncated,
            total,
        } => {
            let count = if *truncated {
                t!("chat.show_total", shown = paths.len(), total = *total).into_owned()
            } else {
                paths.len().to_string()
            };
            let summary = t!("chat.paths_summary", count = &count);
            let rows = paths.iter().map(|p| SearchRow::Path(p.clone())).collect();
            (rows, summary, paths.join("\n"))
        }
    };

    // 头尾切片 + tail 文件头修复:tail 首行是匹配且 head 无其文件头时
    // 补回(并从 tail 删一行抵消,hidden 保持精确)
    let empty = rows.is_empty();
    let ht = head_tail(rows.len(), CHAT_CARD_MAX_LINES, expanded);
    let (head, tail, tail_header): (Vec<SearchRow>, Vec<SearchRow>, Option<SearchRow>) = if ht
        .capped
    {
        let head: Vec<SearchRow> = rows[..ht.head].to_vec();
        let mut natural_tail: Vec<SearchRow> = rows[rows.len() - ht.tail..].to_vec();
        let restore_group = match natural_tail.first() {
            Some(SearchRow::Match { group, .. }) => Some(*group),
            _ => None,
        };
        let tail_header = restore_group.and_then(|g| {
            let head_has = head
                .iter()
                .any(|r| matches!(r, SearchRow::File { group, .. } if *group == g));
            if head_has {
                return None;
            }
            rows.iter().find_map(|r| match r {
                SearchRow::File { path, count, group } if *group == g => Some(SearchRow::File {
                    path: path.clone(),
                    count: *count,
                    group: *group,
                }),
                _ => None,
            })
        });
        if tail_header.is_some() {
            natural_tail.remove(0);
        }
        (head, natural_tail, tail_header)
    } else {
        (rows, Vec::new(), None)
    };

    let mut card_el = div()
        .id(("search-card", ix))
        .relative()
        .v_flex()
        .ml(px(4.))
        .rounded(px(12.))
        .bg(theme::code(cx))
        .overflow_hidden()
        .font_family("Menlo")
        .text_size(px(13.))
        .line_height(px(22.))
        // header:摘要(13 LABEL_2 截断)+ 复制(空结果无)
        .child(
            div()
                .flex()
                .min_w(px(0.))
                .items_center()
                .gap(px(12.))
                .px(px(14.))
                .py(px(9.))
                .bg(theme::card(cx))
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .truncate()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .text_color(theme::label_2(cx))
                        .child(summary),
                )
                .when(!empty, |el| {
                    el.child(copy_button(
                        store,
                        cx,
                        ("search-copy", ix),
                        &format!("{key}·search"),
                        &copy_text,
                    ))
                }),
        );
    if empty {
        card_el = card_el.child(
            div()
                .px(px(14.))
                .py(px(12.))
                .text_color(theme::label_3(cx))
                .child(t!("chat.no_results")),
        );
    } else {
        card_el = card_el.child(
            div()
                .id(("search-body", ix))
                .overflow_scroll()
                // 源 .body padding: 8px 14px 12px 0(左 14 由行 pl 14 承担)
                .pt(px(8.))
                .pb(px(12.))
                .child(
                    div().v_flex().children(
                        head.iter()
                            .map(|r| search_row_el(store, ix, key, r, cx))
                            .chain(std::iter::once(search_expand_row(
                                store, cx, ix, key, ht.hidden,
                            )))
                            .chain(
                                tail_header
                                    .iter()
                                    .map(|r| search_row_el(store, ix, key, r, cx)),
                            )
                            .chain(tail.iter().map(|r| search_row_el(store, ix, key, r, cx)))
                            .collect::<Vec<_>>(),
                    ),
                ),
        );
    }
    card_el.into_any_element()
}

/// 一条展平行(文件头可点击折叠组;匹配行 `N: ` 前缀 + 文本)
fn search_row_el(
    store: &Entity<AppStore>,
    ix: usize,
    key: &str,
    row: &SearchRow,
    cx: &App,
) -> gpui_kit::AnyElement {
    match row {
        SearchRow::File { path, count, group } => {
            let s = store.clone();
            let k = format!("{key}:{path}");
            div()
                .id(gpui_kit::ElementId::Name(
                    format!("search-file-{ix}-{group}").into(),
                ))
                .flex()
                .min_h(px(22.))
                .line_height(px(22.))
                .items_baseline()
                .gap(px(8.))
                .pl(px(14.))
                .cursor_pointer()
                .child(
                    div()
                        .min_w(px(0.))
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .text_color(theme::label(cx))
                        .child(path.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme::label_3(cx))
                        .child(count.to_string()),
                )
                .on_click(move |_, _, cx| {
                    let k = k.clone();
                    s.update(cx, |st, cx| st.toggle_search_group(&k, cx));
                })
                .into_any_element()
        }
        SearchRow::Match { number, line, .. } => div()
            .flex()
            .min_h(px(22.))
            .line_height(px(22.))
            .pl(px(14.))
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(theme::label_3(cx))
                    .child(format!("{number}: ")),
            )
            .child(div().text_color(theme::label(cx)).child(line.clone()))
            .into_any_element(),
        SearchRow::Path(path) => div()
            .flex()
            .min_h(px(22.))
            .line_height(px(22.))
            .pl(px(14.))
            .text_color(theme::label(cx))
            .child(path.clone())
            .into_any_element(),
    }
}

/// search 展开钮(pl 14,与行对齐)
fn search_expand_row(
    store: &Entity<AppStore>,
    cx: &App,
    ix: usize,
    key: &str,
    hidden: usize,
) -> gpui_kit::AnyElement {
    // 收敛行在 hidden>0 时恒显示(hidden>0 无条件渲染),不随
    // capped(展开)消失;capped 仅决定展开前头尾是否截断,不影响按钮存在。
    if hidden == 0 {
        return div().into_any_element();
    }
    let expanded = store.read(cx).chat.card_expanded.contains(key);
    let s = store.clone();
    let k = key.to_string();
    div()
        .id(("search-expand", ix))
        .pl(px(14.))
        .min_h(px(22.))
        .line_height(px(22.))
        .cursor_pointer()
        .text_color(theme::label_3(cx))
        .hover(|st| st.text_color(theme::label_2(cx)))
        .child(if expanded {
            t!("common.collapse").to_string()
        } else if hidden == 1 {
            t!("chat.more_rows_one", hidden = hidden).into_owned()
        } else {
            t!("chat.more_rows_other", hidden = hidden).into_owned()
        })
        .on_click(move |_, _, cx| {
            let k = k.clone();
            s.update(cx, |st, cx| st.toggle_card_expanded(&k, cx));
        })
        .into_any_element()
}

/// 截断 recovery footer(卡下,tertiary 13px):截断尾注自原始输出提取
pub(crate) fn search_recovery_footer(output: Option<&str>) -> Option<String> {
    let note = output?.lines().find(|l| l.starts_with("(truncated"))?;
    Some(note.to_string())
}

// ── diff 卡 ───────────────────────────────────────────────────

/// wire hunk 序列 → unified patch 文本(喂库 `DiffFile::parse`)。
/// wire 语义是整块替换(old 全删/new 全增,无行级对齐),patch 直排即可;
/// 同 path 连续 hunk 合并进同一文件段,行号按出现序累计(显示用——
/// 卡内渲染关掉行号列,只为满足格式)。全空 hunk 跳过。
fn unified_patch(diffs: &[DiffHunk]) -> String {
    let mut patch = String::new();
    let mut prev_path: Option<&str> = None;
    let (mut old_at, mut new_at) = (0usize, 0usize);
    for d in diffs {
        let old_lines: Vec<&str> = d.old_text.as_deref().map(content_lines).unwrap_or_default();
        let new_lines = content_lines(&d.new_text);
        if old_lines.is_empty() && new_lines.is_empty() {
            continue;
        }
        if prev_path != Some(d.path.as_str()) {
            patch.push_str(&format!("--- a/{}\n+++ b/{}\n", d.path, d.path));
            (old_at, new_at) = (0, 0);
        }
        patch.push_str(&format!(
            "@@ -{old_start},{o} +{new_start},{n} @@\n",
            old_start = old_at + 1,
            o = old_lines.len(),
            new_start = new_at + 1,
            n = new_lines.len()
        ));
        for line in &old_lines {
            patch.push('-');
            patch.push_str(line);
            patch.push('\n');
        }
        for line in &new_lines {
            patch.push('+');
            patch.push_str(line);
            patch.push('\n');
        }
        old_at += old_lines.len();
        new_at += new_lines.len();
        prev_path = Some(d.path.as_str());
    }
    patch
}

/// diff 卡:无横幅,库 `Diff` 视图(统一模式,关行号列/文件头,库自管
/// 虚拟滚动 + 语法高亮)+ `└ +A -R · N file(s)` footer + 浮动复制钮。
/// 收起态视口 ≈ 旧头尾截断的 8 行;展开钮改展视口(DiffState 虚拟化,
/// 全量行常驻)。DiffState 挂 store 缓存(键 = 卡 key,内容哈希变则重建)。
pub(crate) fn render_diff(
    store: &Entity<AppStore>,
    cx: &App,
    ix: usize,
    key: &str,
    card: &DiffCard,
) -> gpui_kit::AnyElement {
    let expanded = store.read(cx).chat.card_expanded.contains(key);

    let mut added = 0usize;
    let mut removed = 0usize;
    let mut paths = std::collections::HashSet::new();
    let mut copy_text = String::new();
    for d in &card.diffs {
        paths.insert(d.path.as_str());
        let old = d.old_text.as_deref().map(content_lines).unwrap_or_default();
        let new = content_lines(&d.new_text);
        removed += old.len();
        added += new.len();
        for line in &old {
            copy_text.push_str("- ");
            copy_text.push_str(line);
            copy_text.push('\n');
        }
        for line in &new {
            copy_text.push_str("+ ");
            copy_text.push_str(line);
            copy_text.push('\n');
        }
    }
    if added + removed == 0 {
        return div().into_any_element();
    }
    let copy_text = copy_text.trim_end_matches('\n').to_string();

    // patch → 解析 → 缓存态(内容哈希哨兵:变即重建,滚动位归零可接受)。
    // 渲染期只有 &App,缓存未命中时派一拍后台任务落 store,本帧以等高
    // 占位顶住(工具结果流式多帧,占位一拍不可感知)
    let patch = unified_patch(&card.diffs);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&patch, &mut hasher);
    let content_hash = std::hash::Hasher::finish(&hasher);
    let viewport_h = if expanded { px(480.) } else { px(200.) };
    let cached = store
        .read(cx)
        .chat
        .diff_states
        .get(key)
        .filter(|(h, _)| *h == content_hash)
        .map(|(_, e)| e.clone());
    let state = match cached {
        Some(entity) => entity,
        None => {
            let store = store.clone();
            let cache_key = key.to_string();
            let patch = patch.clone();
            cx.spawn(async move |cx| {
                cx.update(|cx| {
                    store.update(cx, |st, cx| {
                        // 解析失败建空实体并照常入缓存:失败结果随 content_hash
                        // 哨兵稳定,重试无意义且日志会逐帧刷屏
                        let entity = match DiffFile::parse(&patch) {
                            Ok(files) => cx.new(|cx| DiffState::new(files, cx)),
                            Err(err) => {
                                warn!("[diff] patch 解析失败 key={cache_key}: {err}");
                                cx.new(|cx| DiffState::new(Vec::new(), cx))
                            }
                        };
                        // 护栏:纯加速面,超量全清重建(重建 = 一帧占位 +
                        // 一次后台任务,廉价);防长会话多卡无界积累
                        if st.chat.diff_states.len() >= DIFF_STATE_CACHE_CAP {
                            st.chat.diff_states.clear();
                        }
                        st.chat
                            .diff_states
                            .insert(cache_key, (content_hash, entity));
                    });
                });
            })
            .detach();
            return placeholder_diff(ix, key, viewport_h);
        }
    };

    let files = paths.len();
    // footer 统计行文案(复数为手动键对,库无 CLDR:中文不随数变形,
    // 英文 file/files 分列——旧的 `%{s}` 后缀把英文复数形态漏进了中文档)
    let stat = if files == 1 {
        t!(
            "chat.diff_stat_one",
            added = added,
            removed = removed,
            files = files
        )
    } else {
        t!(
            "chat.diff_stat_other",
            added = added,
            removed = removed,
            files = files
        )
    };

    // hunk 标记簿(与 unified_patch 同一口径:new_at 逐 hunk 累计,path
    // 换段归零;modified 侧 1-based)。每段一枚行内标记 = 复制该段新文
    // 本;最近复制的段以半透明 success 行背景高亮(装饰的交互挂钩)
    let copied_key = store.read(cx).chat.copied_key.clone();
    let mut new_at = 0usize;
    let mut prev_path: Option<&str> = None;
    // (起点行, path, hunk_key, modified 侧区间, 新文本)
    let mut hunks: Vec<(usize, String, String, DiffLineRange, String)> = Vec::new();
    for d in card.diffs.iter() {
        let old_lines: Vec<&str> = d.old_text.as_deref().map(content_lines).unwrap_or_default();
        let new_lines = content_lines(&d.new_text);
        if old_lines.is_empty() && new_lines.is_empty() {
            continue;
        }
        if prev_path != Some(d.path.as_str()) {
            new_at = 0;
        }
        if !new_lines.is_empty() {
            let start = new_at + 1;
            let end = (new_at + new_lines.len()).max(1);
            hunks.push((
                start,
                d.path.clone(),
                format!("{key}·hunk-{start}"),
                DiffLineRange::new(d.path.clone(), DiffSide::Modified, start, end),
                d.new_text.clone(),
            ));
        }
        new_at += new_lines.len();
        prev_path = Some(d.path.as_str());
    }
    let hunk_texts: std::collections::HashMap<usize, String> = hunks
        .iter()
        .map(|(start, _, _, _, text)| (*start, text.clone()))
        .collect();
    let markers: Vec<DiffGutterMarker> = hunks
        .iter()
        .map(|(start, path, hunk_key, _, _)| {
            DiffGutterMarker::new(
                hunk_key.clone(),
                DiffLinePosition::new(path.clone(), DiffSide::Modified, *start),
            )
            .with_label(t!("chat.diff_hunk_copy"))
        })
        .collect();
    let decorations: Vec<DiffDecoration> = hunks
        .iter()
        .filter(|(_, _, hunk_key, ..)| copied_key.as_deref() == Some(hunk_key.as_str()))
        .map(|(_, _, _, range, _)| {
            DiffDecoration::new(range.clone()).with_background(Hsla {
                a: 0.2,
                ..theme::success(cx).into()
            })
        })
        .collect();
    let st_hunk = store.clone();
    let card_key = key.to_string();

    div()
        .id(("diff-card", ix))
        .relative()
        .v_flex()
        .ml(px(4.))
        .rounded(px(12.))
        .bg(theme::code(cx))
        .overflow_hidden()
        .child(
            // 库 Diff 外壳 size_full + flex_1 依赖有界父级:max_h 不构成
            // 确定高度,虚拟列表在 auto 祖先链里塌 0 高,故这里给死高
            div()
                .id(("diff-body", ix))
                .debug_selector(|| format!("diff-body-{key}"))
                .h(viewport_h)
                .px(px(8.))
                .py(px(8.))
                .child(
                    // 库 root 自带 bg(background)+ border_1,叠进卡框是
                    // 第二层边框;refine_style 在其后生效,这里抹平,
                    // 边界交给卡片自身框架(底色同源防双底)
                    Diff::new(&state)
                        .header_visible(false)
                        .line_number(false)
                        .bg(theme::code(cx))
                        .border_0()
                        .decorations(decorations)
                        .gutter_markers(markers)
                        .render_gutter_marker(move |marker, _, cx| {
                            // 标记点按 = 复制该段新文本(copy_message:写
                            // 剪贴板 + copied_key 1.2s 反馈;对勾图标与
                            // 行高亮装饰同源该键)
                            let line = marker.position().line();
                            let card_key = card_key.clone();
                            let hunk_key = format!("{card_key}·hunk-{line}");
                            let copied = copied_key.as_deref() == Some(hunk_key.as_str());
                            let text = hunk_texts.get(&line).cloned().unwrap_or_default();
                            let st_hunk = st_hunk.clone();
                            div()
                                .id(marker.id().clone())
                                .debug_selector(move || {
                                    format!("diff-hunk-marker-{card_key}-{line}")
                                })
                                .flex()
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    st_hunk.update(cx, |st, cx| {
                                        st.copy_message(&hunk_key, &text, cx);
                                    });
                                })
                                .child(
                                    Icon::new(if copied {
                                        IconName::Check
                                    } else {
                                        IconName::Copy
                                    })
                                    .small()
                                    .text_color(if copied {
                                        theme::success(cx)
                                    } else {
                                        theme::label_2(cx)
                                    }),
                                )
                        }),
                ),
        )
        // footer:└ +A -R · N file(s)。字号钉 11px 等宽 = 折叠行尾
        // stats 的同款字体(chat_pane row-suffix)——不设则继承环境
        // 16px,同屏重复信息两档字号
        .child(
            div()
                .debug_selector(|| "diff-card-footer".to_string())
                .px(px(14.))
                .pb(px(12.))
                .text_size(px(11.))
                .font_family("Menlo")
                .text_color(theme::label_3(cx))
                .child(stat.clone())
                // 布局测试 painted-text 观测口(TestTextExt 只收标注元素)
                .test_text(stat.to_string()),
        )
        .when(!copy_text.is_empty(), |el| {
            el.child(
                div()
                    .absolute()
                    .top(px(8.))
                    .right(px(12.))
                    .child(copy_button(
                        store,
                        cx,
                        ("diff-copy", ix),
                        &format!("{key}·diff"),
                        &copy_text,
                    )),
            )
        })
        .into_any_element()
}

/// 缓存未命中帧的等高占位(DiffState 后台任务下一拍落 store,届时
/// 本函数不再被走到;等高防卡片高度跳动)
fn placeholder_diff(ix: usize, key: &str, viewport_h: gpui_kit::Pixels) -> gpui_kit::AnyElement {
    div()
        .id(("diff-placeholder", ix))
        .debug_selector(|| format!("diff-placeholder-{key}"))
        .h(viewport_h)
        .into_any_element()
}

/// 变更侧文本 → 内容行(空文本零行;单一尾换行是终结符不是空行)
fn content_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    body.split('\n').collect()
}

/// 折叠行内 diff 统计(+增/−删行数;非 diff 视图 → None)
pub(crate) fn diff_totals(view: Option<&serde_json::Value>) -> Option<(usize, usize)> {
    let card = match narrow(view?) {
        Some(CardView::Diff(card)) => card,
        _ => return None,
    };
    let mut added = 0usize;
    let mut removed = 0usize;
    for d in &card.diffs {
        if let Some(old) = &d.old_text {
            removed += content_lines(old).len();
        }
        added += content_lines(&d.new_text).len();
    }
    Some((added, removed))
}

// ── 公共复制钮(label-secondary,13px,文案切换)──

fn copy_button(
    store: &Entity<AppStore>,
    cx: &App,
    id: impl Into<gpui_kit::ElementId>,
    key: &str,
    text: &str,
) -> impl IntoElement {
    let copied = store.read(cx).chat.copied_key.as_deref() == Some(key);
    let s = store.clone();
    let (k, t) = (key.to_string(), text.to_string());
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .cursor_pointer()
        .text_size(px(13.))
        .line_height(px(18.))
        .text_color(theme::label_2(cx))
        .hover(|st| st.text_color(theme::label(cx)))
        .child(if copied {
            t!("common.copied")
        } else {
            t!("common.copy")
        })
        .on_click(move |_, _, cx| {
            let (k, t) = (k.clone(), t.clone());
            s.update(cx, |st, cx| st.copy_message(&k, &t, cx));
        })
}

/// 聊天位卡体头尾上限(CHAT_*_MAX_LINES = 原语默认 16 的一半)
pub(crate) const CHAT_CARD_MAX_LINES: usize = 8;

/// diff 卡 `DiffState` 缓存条目上限(超量全清,见 render_diff 护栏)
const DIFF_STATE_CACHE_CAP: usize = 256;

// ── skill 卡────────────────────────────────────

/// 解析 skill 调用参数的 name(折叠行「Skill <名>」摘要用;JSON 字符串
/// 与对象两形态都接受——wire 上 arguments 是编码字符串)
pub(crate) fn skill_arg_name(arguments: &str) -> Option<String> {
    let args: serde_json::Value = serde_json::from_str(arguments).ok()?;
    args["name"].as_str().map(str::to_string)
}

/// skill 卡展开体(折叠态「Skill <名>」由聊天行头承担;
/// 展开体 = Instructions 正文 + 复制)。GPUI list
/// 行内嵌滚动容器有测量/绘制脱节叠绘前科(D48),故用家族统一的头尾
/// 截断 + 展开钮。加载中 = 「正在加载 skill」;失败 = 错误首行红字。
pub(crate) fn render_skill(
    store: &Entity<AppStore>,
    cx: &App,
    ix: usize,
    key: &str,
    output: Option<&str>,
    error: bool,
) -> gpui_kit::AnyElement {
    if error {
        let first = output
            .and_then(|o| o.lines().find(|l| !l.trim().is_empty()))
            .map(str::to_string)
            .unwrap_or_else(|| t!("chat.skill_failed").into_owned());
        return div()
            .ml(px(4.))
            .rounded(px(12.))
            .bg(theme::code(cx))
            .px(px(14.))
            .py(px(12.))
            .text_size(px(13.))
            .line_height(px(22.))
            .text_color(theme::danger(cx))
            .child(first.to_string())
            .into_any_element();
    }
    let Some(output) = output else {
        return div()
            .ml(px(4.))
            .text_size(px(13.))
            .text_color(theme::label_3(cx))
            .child(t!("chat.skill_loading"))
            .into_any_element();
    };
    let expand_key = format!("{key}·skill");
    let expanded = store.read(cx).chat.card_expanded.contains(&expand_key);
    let lines: Vec<&str> = output.split('\n').collect();
    let ht = head_tail(lines.len(), CHAT_CARD_MAX_LINES, expanded);
    let shown: Vec<&str> = if ht.capped {
        lines[..ht.head].to_vec()
    } else {
        lines.clone()
    };
    div()
        .id(("skill-card", ix))
        .v_flex()
        .ml(px(4.))
        .rounded(px(12.))
        .bg(theme::code(cx))
        .overflow_hidden()
        .font_family("Menlo")
        .text_size(px(13.))
        .line_height(px(22.))
        // 横幅:Instructions + 复制
        .child(
            div()
                .flex()
                .min_w(px(0.))
                .items_center()
                .gap(px(12.))
                .px(px(14.))
                .py(px(9.))
                .bg(theme::card(cx))
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .truncate()
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .text_color(theme::label(cx))
                        .child(t!("chat.skill_instructions")),
                )
                .child(copy_button(
                    store,
                    cx,
                    ("skill-copy", ix),
                    &format!("{key}·skill"),
                    output,
                )),
        )
        // 正文(截断 + 展开钮;预格式不软换行,超宽横向滚)
        .child(
            div()
                .id(("skill-body", ix))
                .overflow_scroll()
                .py(px(12.))
                .child(
                    div().v_flex().children(
                        shown
                            .iter()
                            .map(|l| {
                                div()
                                    .pl(px(14.))
                                    .min_h(px(22.))
                                    .line_height(px(22.))
                                    .text_color(theme::label(cx))
                                    .child(l.to_string())
                                    .into_any_element()
                            })
                            .chain(std::iter::once(skill_expand_row(
                                store,
                                cx,
                                ix,
                                &expand_key,
                                ht.hidden,
                            )))
                            .collect::<Vec<_>>(),
                    ),
                ),
        )
        .into_any_element()
}

/// skill 展开钮(与 read 家族同款;收起态复用 card_expanded 键)
fn skill_expand_row(
    store: &Entity<AppStore>,
    cx: &App,
    ix: usize,
    key: &str,
    hidden: usize,
) -> gpui_kit::AnyElement {
    if hidden == 0 {
        return div().into_any_element();
    }
    let expanded = store.read(cx).chat.card_expanded.contains(key);
    let s = store.clone();
    let k = key.to_string();
    div()
        .id(("skill-expand", ix))
        .pl(px(14.))
        .min_h(px(22.))
        .line_height(px(22.))
        .cursor_pointer()
        .text_color(theme::label_3(cx))
        .hover(|st| st.text_color(theme::label_2(cx)))
        .child(if expanded {
            t!("common.collapse").to_string()
        } else if hidden == 1 {
            t!("chat.more_rows_one", hidden = hidden).into_owned()
        } else {
            t!("chat.more_rows_other", hidden = hidden).into_owned()
        })
        .on_click(move |_, _, cx| {
            let k = k.clone();
            s.update(cx, |st, cx| st.toggle_card_expanded(&k, cx));
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── 窄化:合法/非法样本 ────────────────────────────────────

    #[test]
    fn narrow_valid_views() {
        let v = narrow(&serde_json::json!({
            "card": "read", "path": "a.rs", "offset": 1,
            "lines": [ { "number": 1, "text": "x" } ],
            "totalLines": 9, "lang": "rust",
        }))
        .expect("合法 read");
        match v {
            CardView::Read(r) => {
                assert_eq!(r.path, "a.rs");
                assert_eq!(r.total_lines, 9);
                assert_eq!(r.lines, vec![(1, "x".to_string())]);
            }
            _ => panic!(),
        }

        match narrow(&serde_json::json!({
            "card": "search", "shape": "searchMatches", "truncated": true, "total": 10,
            "files": [ { "path": "a.rs", "matches": [ { "number": 2, "text": "m" } ] } ],
        }))
        .expect("合法 matches")
        {
            CardView::Search(SearchCard::Matches {
                files,
                truncated,
                total,
            }) => {
                assert!(truncated);
                assert_eq!(total, 10);
                assert_eq!(files[0].matches, vec![(2, "m".to_string())]);
            }
            _ => panic!(),
        }

        assert!(matches!(
            narrow(&serde_json::json!({
                "card": "terminal", "exitCode": 3, "signal": null, "cwd": "/w",
            }))
            .unwrap(),
            CardView::Terminal(_)
        ));
        assert!(matches!(
            narrow(&serde_json::json!({
                "card": "diff",
                "diffs": [ { "path": "a", "oldText": null, "newText": "n" } ],
            }))
            .unwrap(),
            CardView::Diff(_)
        ));
        // present:合法(description 缺席 = None)
        match narrow(&serde_json::json!({ "card": "present", "path": "a.svg" }))
            .expect("合法 present")
        {
            CardView::Present(pc) => {
                assert_eq!(pc.path, "a.svg");
                assert_eq!(pc.description, None);
            }
            _ => panic!(),
        }
    }

    /// 非法/未知视图 → None(线界健壮性:字段缺失、类型错、未知 card)
    #[test]
    fn narrow_rejects_invalid_views() {
        for bad in [
            serde_json::json!({}),                 // 无 card
            serde_json::json!({ "card": "web" }),  // 未知卡(词汇表预留位)
            serde_json::json!({ "card": "read" }), // 字段缺失
            serde_json::json!({ "card": "read", "path": 3, "offset": 1,
                "lines": [], "totalLines": 1 }), // 类型错
            serde_json::json!({ "card": "search", "shape": "weird",
                "truncated": false, "total": 0 }), // 未知 shape
            serde_json::json!({ "card": "diff", "diffs": [] }), // 空 diffs
            serde_json::json!({ "card": "present" }), // 缺 path
            serde_json::json!({ "card": "present", "path": 3 }), // 类型错
        ] {
            assert!(narrow(&bad).is_none(), "应拒绝: {bad}");
        }
    }

    // ── 纯逻辑单元 ────────────────────────────────────────────

    #[test]
    fn head_tail_split() {
        let ht = head_tail(20, 8, false);
        assert_eq!((ht.hidden, ht.head, ht.tail), (12, 4, 4));
        assert!(ht.capped);
        let ht = head_tail(8, 8, false);
        assert_eq!(ht.hidden, 0);
        assert!(!ht.capped);
        // 展开不切(capped=false),但 hidden 仍非零——收起按钮在展开后
        // 仍应渲染(收起按钮的渲染条件 = hidden>0)。
        let ht = head_tail(20, 8, true);
        assert!(!ht.capped);
        assert_eq!(ht.hidden, 12, "展开后 hidden 仍准确(收起按钮据此恒渲染)");
    }

    #[test]
    fn content_lines_terminator_rule() {
        assert!(content_lines("").is_empty());
        assert_eq!(content_lines("a\n"), vec!["a"]);
        assert_eq!(content_lines("a\nb"), vec!["a", "b"]);
        assert_eq!(content_lines("a\n\n"), vec!["a", ""]); // 内部空行保留
    }

    /// diff 卡 wire→patch 锁:整块替换语义直排 unified patch(旧全删/
    /// 新全增),同文件连续 hunk 合并文件段、行号累计;空侧计 0。渲染面
    /// 的行级高亮/虚拟滚动由库 `Diff` 承担(2026-10 迁库,手搓
    /// attach_diff_spans 退役;回归锚 = 同前的「file_edit 语法高亮」真机
    /// 反馈——高亮现由 gpui-kit syntax_highlight 提供)。
    #[test]
    fn unified_patch_encodes_block_replacement() {
        let hunks = vec![
            DiffHunk {
                path: "src/lib.rs".into(),
                old_text: Some("fn old() {}".into()),
                new_text: "fn new() {\n    let s = 1;\n}\n".into(),
            },
            DiffHunk {
                path: "src/lib.rs".into(),
                old_text: None,
                new_text: "fn added() {}\n".into(),
            },
            DiffHunk {
                path: "README".into(),
                old_text: Some("a\n".into()),
                new_text: String::new(),
            },
        ];
        let patch = unified_patch(&hunks);
        // 同 path 两 hunk 合并一个文件段,README 新开 → 两个文件头
        assert_eq!(patch.matches("--- a/").count(), 2);
        assert!(patch.contains("@@ -1,1 +1,3 @@"), "首 hunk 头");
        assert!(patch.contains("@@ -2,0 +4,1 @@"), "同行号累计:old 空侧计 0");
        assert!(
            patch.contains("@@ -1,1 +1,0 @@"),
            "新文件段重置行号,new 空侧计 0"
        );
        assert!(patch.lines().any(|l| l == "-fn old() {}"));
        assert!(patch.lines().any(|l| l == "+fn added() {}"));
        // 产物可被库解析,文件数正确
        let files = DiffFile::parse(&patch).expect("patch 合法");
        assert_eq!(files.len(), 2);
    }
}
