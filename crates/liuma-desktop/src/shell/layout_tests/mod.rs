//! 真实整树布局回归:AppHost(fake,临时根)→ AppStore → 注入长会话
//! 节点(用户/助手/工具/收尾混合)→ WorkspaceView 渲染,断言相邻
//! 节点 bounds 垂直不交叠。
//!
//! 用例按界面区域分文件;跨文件共用的装配在 `support`。各文件的 `use`
//! 都从本模块 glob 取(本模块再从 `shell` 取),新增导入写在文件顶部。
//!
//! 主题模块名不得与 `shell` 里可见的小写名(模块、导入)重名:子模块会
//! 遮蔽经 `use super::*` 取到的同名生产模块(如 `panel` / `settings`)。

use super::*;
use crate::features::attachments::DraftAttachment;
use crate::features::chat::projection::{ChatNode, ChatState, Deliverable, ToolState};
use crate::features::opener::probe;
use crate::shell::host::HostBridge;
use crate::shell::store::AppStore;
use gpui_kit::{AppContext, Bounds, TestAppContext};

/// 对话内卡片:计划审批 / 模式切换、问答卡、沙箱审批卡、任务条
mod cards;
/// 消息列的行:气泡 / 工具卡 / diff 卡、助手正文可见性、流式、对齐与滚动
mod chat_rows;
/// 外壳:状态栏徽标与统计 / 计费卡、根级弹层、统计异步回填、首运行引导
mod chrome;
/// 输入区:@ 补全与文件索引、附件 / 粘贴 / 拖放、斜杠与命令行、纯图消息
mod composer;
/// 输入区各下拉:权限 / 模型 / hero 模式、根级菜单的外点关闭与悬浮位置
mod composer_menus;
/// feature 门控的探针与真机全链路(rss-probe / real-llm / real-log)(任一 feature 开启才编译)
#[cfg(any(feature = "rss-probe", feature = "real-llm", feature = "real-log"))]
mod gated_probes;
/// Mermaid 查看器:全交互、缩放防抖、拖拽平移、图源拖选
mod mermaid;
/// 面板终端:生命周期、聚焦与滚动、选区复制、内搜索
mod panel_terminal;
/// 文本拖选:聊天正文 / 用户气泡、跨气泡与跨面板
mod selection;
/// 会话行菜单:⋯ 菜单、归档钮、导出
mod session_menu;
/// 设置页:路由、provider 编辑卡、决策表单、MCP 编辑器、通用区、归档区
mod settings_page;
/// 右栏面板:标签 / 加号菜单、文件树与预览、交付卡、拖宽协商、折叠条
mod side_panel;
/// 侧栏:工作区 / 会话树、置顶、拖拽与选中、标题栏工作区下拉
mod sidebar;
/// 跨主题共用的测试装配:菜单 harness 族、点击 / 等待 / 轮询、长文本夹具
mod support;
/// TextView 驱动窗口与重测范围、常驻面、滚动条映射(性能 / 虚拟化回归锁)
mod textview;
/// 轨迹台账与检查器:行几何、检查器与标签页、增量帧、工具条
mod trajectory;
/// 轨迹台账的列表状态:重绘期 / 滚轮回读 / 翻页自触发 / 行虚拟化
mod trajectory_list_state;
/// 轮内过程的两级折叠与状态行:折叠组、中断轮、todo / TurnStatus / 压缩行、入场动画
mod turn_groups;
