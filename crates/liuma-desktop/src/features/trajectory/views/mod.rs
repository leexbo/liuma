//! 轨迹视图(事件台账)。结构自上而下:工具栏(Duration/Turns/Calls/搜索)→ Overview
//! 时间线(3 轨道)→ 台账表 + 右侧检查器。行模型/交互语义 =
//! 台账表 / 时间线 / 工具栏三件套;
//! kind 色板派生自 dark token(常量处注释),骨架色用 theme.rs 现有项。
//!
//! 按部位分文件(见各模块文档);`mod.rs` 持有全量导入(`pub(super) use`,
//! 子模块经 `use super::*` 取用)与子模块 glob 再导出——
//! `trajectory::views::X` 路径不变。

/// 渲染入口与外壳:render、窗口级监听、工具栏与按钮族
mod chrome;
/// 裁决与折叠两页:裁决卡、评分图例、折叠事实 chip 与页正文
mod decision;
/// Diff 与 Schema 页:行级 diff、diff 块、工具 schema
mod diff;
/// 检查器面板:标签页表、面板骨架、dl 行 / 节 / 导航链接 / 等宽块
mod inspector;
/// 检查器缓存:按记录类型预备的正文(工具行 / diff 行 / json token)与几何
mod inspector_cache;
/// JSON 着色与树:token 切分、树 / 块行、折叠展开、代码块
mod json;
/// 台账行模型与视图缓存:行 / 折叠态 / span / 折叠带、RecordIndex、LedgerCache
mod ledger;
/// 色板与格式化:kind 色(派生自 dark token)、标签文案、时长 / token / 时钟格式
mod palette;
/// 台账单行(折叠钮 / Request 圆点 / kind 色 / 标题 / 用时)
mod record;
/// Source / Preview / Tools 页:助手与上下文正文、来源块、系统提示词、工具目录
mod source;
/// Summary 标签页:按记录类型分流的正文块(预览 / 载荷 / 结果 / 计时 / 用量)
mod summary;
/// Overview 时间线与台账表:三轨道时间线、台账行容器、浮动回顶 / 回底钮、摘要行
mod timeline;

/// `views` 的纯逻辑回归锁(行模型 / 时间线 span / json token / diff 等)。
#[cfg(test)]
mod tests;

// ── 共享导入(子模块 `use super::*` 的取用面)──
pub(super) use crate::features::trajectory::{InspectTarget, TrajectoryView};
pub(super) use crate::kits::i18n::t;
pub(super) use crate::kits::icons::{LiumaIcon, fixed};
pub(super) use crate::kits::theme;
pub(super) use crate::shell::store::AppStore;
pub(super) use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
pub(super) use gpui_kit::component::input::Input;
pub(super) use gpui_kit::component::scroll::ScrollableElement;
pub(super) use gpui_kit::component::spinner::Spinner;
pub(super) use gpui_kit::component::toolbar::Toolbar;
pub(super) use gpui_kit::component::{Icon, IconName, Sizable, StyledExt};
pub(super) use gpui_kit::prelude::FluentBuilder;
pub(super) use gpui_kit::{
    App, Bounds, CursorStyle, Div, Entity, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Rgba, ScrollEvent,
    StatefulInteractiveElement, Styled, Window, div, px,
};
pub(super) use liuma_core::trajectory::{TrajectoryRecord, TrajectoryRequest, TrajectoryUsage};
pub(super) use std::cell::Cell;
pub(super) use std::collections::HashSet;
pub(super) use std::rc::Rc;

// ── 子模块再导出(跨文件调用与 `trajectory::views::X` 的可见面)──
pub(crate) use chrome::*;
use decision::*;
use diff::*;
use inspector::*;
pub(crate) use inspector_cache::*;
use json::*;
pub(crate) use ledger::*;
use palette::*;
use record::*;
use source::*;
use summary::*;
use timeline::*;
