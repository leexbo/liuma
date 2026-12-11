//! MCP Server 管理页:详情表单/导入提交/列表开关与视图。
//!
//! 本文件持状态类型、`AppStore` 上的 MCP 动作与页面分发;渲染按部位
//! 分文件——`list`(列表页)、`detail`(详情页外壳与 JSON 页签)、`form`
//! (表单页签)。元素 id 与 i18n 键随各文件,跨文件只见 `mcp_list` /
//! `mcp_detail` / `mcp_form` 三个入口。

mod detail;
mod form;
mod list;

use super::*;

/// MCP 详情页状态(新增 / 编辑 / JSON 导入三态共用载体)
#[derive(Clone)]
pub struct McpDetailState {
    /// 编辑中的 server id(None = 新增;编辑态 id 锁定)
    pub editing: Option<String>,
    /// 页签:表单 / JSON 粘贴
    pub mode: McpDetailMode,
    /// 启用开关表单值
    pub form_enabled: bool,
    /// 表单:id(仅新增可输入;编辑态身份锁定)
    pub form_id: Option<Entity<InputState>>,
    pub form_command: Option<Entity<InputState>>,
    pub form_cwd: Option<Entity<InputState>>,
    /// 参数(每参数一条;空格分隔单行会吞含空格的参数)
    pub form_args: Vec<Entity<InputState>>,
    /// 单次调用超时 MS(空 = 默认 60000)
    pub form_timeout: Option<Entity<InputState>>,
    /// 动态环境变量键值对列表
    pub form_env: Vec<(Entity<InputState>, Entity<InputState>)>,
    /// 传输形态(true = streamable-http,false = stdio)
    pub form_http: bool,
    /// http endpoint URL
    pub form_url: Option<Entity<InputState>>,
    /// http 附加请求头键值对列表(原样透传,如 Authorization)
    pub form_headers: Vec<(Entity<InputState>, Entity<InputState>)>,
    /// JSON 粘贴区输入
    pub json_input: Option<Entity<EditorState>>,
    /// JSON 页签预填文本(编辑模式 = 当前配置;新建 = None 显示占位示例)
    pub json_draft: Option<String>,
    /// JSON 实时解析预览(None = 未解析;Err = 结构化诊断,含行定位)
    pub json_preview: Option<
        Result<Vec<liuma_core::settings::McpServerEntry>, liuma_core::settings::McpJsonError>,
    >,
    /// 行号条装饰集合(建编辑器时占条带,错误行整批 set;切回 Form
    /// 页签随 json_input 一并弃置)
    pub json_gutter: Option<GutterDecorationCollection>,
    /// 滚动条轨道装饰集合(错误行在轨道上的定位点,与行号条同源)
    pub json_ruler: Option<OverviewRulerDecorationCollection>,
}

/// 详情页页签
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpDetailMode {
    /// 表单(逐字段)
    Form,
    /// JSON 粘贴导入
    Json,
}

impl AppStore {
    /// 打开详情页(新增模式:id 可输入;JSON 页签不激活)
    pub fn open_mcp_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form_id = Some(cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("settings.mcp_name_placeholder"))
        }));
        let form_command = Some(cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("settings.mcp_command_placeholder"))
        }));
        let form_cwd =
            Some(cx.new(|cx| {
                InputState::new(window, cx).placeholder(t!("settings.mcp_cwd_placeholder"))
            }));
        let form_timeout = Some(cx.new(|cx| InputState::new(window, cx).placeholder("60000")));
        self.settings.mcp_detail = Some(McpDetailState {
            editing: None,
            mode: McpDetailMode::Form,
            form_enabled: true,
            form_id,
            form_command,
            form_cwd,
            form_args: Vec::new(),
            form_timeout,
            form_env: Vec::new(),
            form_http: false,
            form_url: Some(
                cx.new(|cx| InputState::new(window, cx).placeholder("https://host/mcp")),
            ),
            form_headers: Vec::new(),
            json_input: None,
            json_draft: None,
            json_preview: None,
            json_gutter: None,
            json_ruler: None,
        });
        cx.notify();
    }

    /// 打开详情页(编辑模式:按 id 从快照预填;id 锁定只读)
    pub fn open_mcp_edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.settings.settings_snapshot["mcpServers"]
            .as_array()
            .and_then(|list| list.iter().find(|e| e["id"] == *id).cloned())
            .and_then(|v| serde_json::from_value::<liuma_core::settings::McpServerEntry>(v).ok())
        else {
            return;
        };
        let form_id = cx
            .new(|cx| InputState::new(window, cx).placeholder(t!("settings.mcp_name_placeholder")));
        let form_command = cx.new(|cx| InputState::new(window, cx));
        form_command.update(cx, |s, cx| {
            s.set_value(entry.command.clone(), window, cx);
        });
        let form_cwd = cx
            .new(|cx| InputState::new(window, cx).placeholder(t!("settings.mcp_cwd_placeholder")));
        if let Some(cwd) = &entry.cwd {
            form_cwd.update(cx, |s, cx| {
                s.set_value(cwd.clone(), window, cx);
            });
        }
        let mut form_args = Vec::new();
        for a in &entry.args {
            let input = cx.new(|cx| InputState::new(window, cx));
            input.update(cx, |s, cx| s.set_value(a.clone(), window, cx));
            form_args.push(input);
        }
        let form_timeout = cx.new(|cx| InputState::new(window, cx).placeholder("60000"));
        if let Some(ms) = entry.tool_call_timeout_ms {
            form_timeout.update(cx, |s, cx| {
                s.set_value(ms.to_string(), window, cx);
            });
        }
        let mut form_env = Vec::new();
        for (k, v) in &entry.env {
            let k_in = cx.new(|cx| InputState::new(window, cx));
            k_in.update(cx, |s, cx| s.set_value(k.clone(), window, cx));
            let v_in = cx.new(|cx| InputState::new(window, cx));
            v_in.update(cx, |s, cx| s.set_value(v.clone(), window, cx));
            form_env.push((k_in, v_in));
        }
        let form_http = entry.is_http();
        let form_url = cx.new(|cx| InputState::new(window, cx).placeholder("https://host/mcp"));
        if let Some(url) = &entry.url {
            form_url.update(cx, |s, cx| {
                s.set_value(url.clone(), window, cx);
            });
        }
        let mut form_headers = Vec::new();
        for (k, v) in &entry.headers {
            let k_in = cx.new(|cx| InputState::new(window, cx));
            k_in.update(cx, |s, cx| s.set_value(k.clone(), window, cx));
            let v_in = cx.new(|cx| InputState::new(window, cx));
            v_in.update(cx, |s, cx| s.set_value(v.clone(), window, cx));
            form_headers.push((k_in, v_in));
        }
        // JSON 页签预填:当前配置回显为 mcpServers 形态(去 id/enabled——
        // 编辑态身份在标题锁定,启停在表单)
        let mut body = serde_json::to_value(&entry).unwrap_or(serde_json::json!({}));
        if let Some(map) = body.as_object_mut() {
            map.remove("id");
            map.remove("enabled");
        }
        let json_draft = serde_json::to_string_pretty(&serde_json::json!({
            "mcpServers": { entry.id.clone(): body }
        }))
        .ok();
        self.settings.mcp_detail = Some(McpDetailState {
            editing: Some(id.to_string()),
            mode: McpDetailMode::Form,
            form_enabled: entry.enabled,
            form_id: Some(form_id),
            form_command: Some(form_command),
            form_cwd: Some(form_cwd),
            form_args,
            form_timeout: Some(form_timeout),
            form_env,
            form_http,
            form_url: Some(form_url),
            form_headers,
            json_input: None,
            json_draft,
            json_preview: None,
            json_gutter: None,
            json_ruler: None,
        });
        cx.notify();
    }

    /// 返回列表页(弃草稿)
    pub fn close_mcp_detail(&mut self, cx: &mut Context<Self>) {
        self.settings.mcp_detail = None;
        cx.notify();
    }

    /// 添加一条参数输入
    pub fn add_mcp_arg(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = self.settings.mcp_detail.as_mut() else {
            return;
        };
        detail
            .form_args
            .push(cx.new(|cx| InputState::new(window, cx)));
        cx.notify();
    }

    /// 移除一条参数输入
    pub fn remove_mcp_arg(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(detail) = self.settings.mcp_detail.as_mut() else {
            return;
        };
        if ix < detail.form_args.len() {
            detail.form_args.remove(ix);
            cx.notify();
        }
    }

    /// 添加一组环境变量键值输入
    pub fn add_mcp_env(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = self.settings.mcp_detail.as_mut() else {
            return;
        };
        let k = cx.new(|cx| InputState::new(window, cx).placeholder("KEY"));
        let v = cx.new(|cx| InputState::new(window, cx).placeholder("VALUE"));
        detail.form_env.push((k, v));
        cx.notify();
    }

    /// 移除一组环境变量键值输入
    pub fn remove_mcp_env(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(detail) = self.settings.mcp_detail.as_mut() else {
            return;
        };
        if ix < detail.form_env.len() {
            detail.form_env.remove(ix);
            cx.notify();
        }
    }

    /// 切换传输形态(stdio ↔ streamable-http;字段集随形态显隐)
    pub fn toggle_mcp_transport(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.settings.mcp_detail.as_mut() else {
            return;
        };
        detail.form_http = !detail.form_http;
        cx.notify();
    }

    /// 添加一组 http 请求头键值输入
    pub fn add_mcp_header(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(detail) = self.settings.mcp_detail.as_mut() else {
            return;
        };
        let k = cx.new(|cx| InputState::new(window, cx).placeholder(t!("settings.mcp_header_key")));
        let v = cx.new(|cx| InputState::new(window, cx).placeholder("VALUE"));
        detail.form_headers.push((k, v));
        cx.notify();
    }

    /// 移除一组 http 请求头键值输入
    pub fn remove_mcp_header(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(detail) = self.settings.mcp_detail.as_mut() else {
            return;
        };
        if ix < detail.form_headers.len() {
            detail.form_headers.remove(ix);
            cx.notify();
        }
    }

    /// 翻转详情页启用开关
    pub fn toggle_mcp_form_enabled(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.settings.mcp_detail.as_mut() else {
            return;
        };
        detail.form_enabled = !detail.form_enabled;
        cx.notify();
    }

    /// 切换详情页页签(表单 ↔ JSON;切到 JSON 时懒建粘贴区)
    pub fn switch_mcp_mode(
        &mut self,
        mode: McpDetailMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(detail) = self.settings.mcp_detail.as_mut() else {
            return;
        };
        detail.mode = mode;
        let prefill = mode == McpDetailMode::Json && detail.json_input.is_none();
        let prefill_draft = if prefill {
            detail.json_draft.clone()
        } else {
            None
        };
        if mode == McpDetailMode::Json && detail.json_input.is_none() {
            // 文档标准用法:创建时 default_value 预填(编辑模式 = 当前
            // 配置);新增模式无草稿 → placeholder 显示示例
            let draft = detail.json_draft.clone();
            let input = cx.new(|cx| {
                let state = EditorState::new(window, cx).language("json");
                match draft {
                    Some(text) => state.default_value(text),
                    None => state.placeholder(
                        "{\n  \"mcpServers\": {\n    \"filesystem\": {\n      \"command\": \"npx\",\n      \"args\": [\"-y\", \"@modelcontextprotocol/server-filesystem\", \"~/dir\"]\n    },\n    \"remote\": {\n      \"transport\": \"http\",\n      \"url\": \"https://host/mcp\",\n      \"headers\": { \"Authorization\": \"Bearer <token>\" }\n    }\n  }\n}",
                    ),
                }
            });
            // 行号条/滚动条轨道条带占位(空集合即保留条带,文本不抖动);
            // 错误标记由 validate_mcp_json 整批 set
            let (gutter, ruler) = input.update(cx, |state, cx| {
                (
                    state.create_gutter_decorations_collection(Vec::new(), cx),
                    state.create_overview_ruler_decorations_collection(Vec::new(), cx),
                )
            });
            detail.json_gutter = Some(gutter);
            detail.json_ruler = Some(ruler);
            cx.subscribe(&input, |this, _input, event: &InputEditsEvent, cx| {
                // 校验取事件携带的编辑后文档(批量语义:一次 IME 提交/
                // 粘贴 = 一批 edits = 一次校验),预览与装饰从同一份快照
                // 推导,不再回读输入态
                let text = event
                    .edits()
                    .last()
                    .map(|(_, doc)| doc.to_string())
                    .unwrap_or_default();
                this.validate_mcp_json(&text, cx);
            })
            .detach();
            detail.json_input = Some(input);
        }
        if mode == McpDetailMode::Form {
            detail.json_input = None;
            detail.json_preview = None;
            detail.json_gutter = None;
            detail.json_ruler = None;
        }
        // 预填草稿即时校验(编辑模式带出的当前配置可能本身已失效);
        // 新增占位态不预校验(空文本不报缺 mcpServers)
        if prefill && let Some(text) = prefill_draft {
            self.validate_mcp_json(&text, cx);
        }
        cx.notify();
    }

    /// MCP JSON 校验收口:解析 + 预览 + 行号条/轨道装饰整批重置。
    /// 错误行(1-based)换算成 UTF-8 字节半开区间(整行),行号条与
    /// 轨道同源同色;成功或未解析则清空标记
    pub fn validate_mcp_json(&mut self, text: &str, cx: &mut Context<Self>) {
        let preview = if text.is_empty() {
            None
        } else {
            Some(liuma_core::settings::parse_mcp_servers_json(text))
        };
        let Some(detail) = self.settings.mcp_detail.as_mut() else {
            return;
        };
        detail.json_preview = preview;
        let danger = theme::danger(cx);
        let mut marks: Vec<std::ops::Range<usize>> = Vec::new();
        if let Some(Err(e)) = &detail.json_preview
            && let Some(line) = e.line
        {
            let mut start = 0usize;
            for (i, l) in text.lines().enumerate() {
                if i + 1 == line {
                    marks.push(start..start + l.len());
                    break;
                }
                start += l.len() + 1;
            }
        }
        let gutters: Vec<GutterDecoration> = marks
            .iter()
            .map(|r| GutterDecoration::new(r.clone()).with_color(danger.into()))
            .collect();
        let rulers: Vec<OverviewRulerDecoration> = marks
            .iter()
            .map(|r| {
                OverviewRulerDecoration::new(r.clone())
                    .with_lane(OverviewRulerLane::Right)
                    .with_color(danger.into())
            })
            .collect();
        if let Some(g) = &detail.json_gutter {
            g.set(gutters, cx);
        }
        if let Some(r) = &detail.json_ruler {
            r.set(rulers, cx);
        }
    }

    /// 导入 JSON(逐条 upsert;任一非法整体拒绝,错误进页内通告)
    pub fn import_mcp_json(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.settings.mcp_detail.as_ref() else {
            return;
        };
        let Some(input) = &detail.json_input else {
            return;
        };
        let text = input.read(cx).value().to_string();
        match self.bridge.host().import_mcp_servers_json(&text) {
            Ok(n) => {
                self.settings.mcp_detail = None;
                self.settings.settings_notice =
                    Some((true, t!("settings.mcp_imported", n = n).into_owned()));
                self.settings_refresh(cx);
            }
            Err(e) => {
                self.settings.settings_notice = Some((false, e.message));
                cx.notify();
            }
        }
    }

    /// 统一保存:表单态提交字段,JSON 态解析导入(同一个保存动作)
    pub fn save_mcp_detail(&mut self, cx: &mut Context<Self>) {
        let mode = self
            .settings
            .mcp_detail
            .as_ref()
            .map(|d| d.mode)
            .unwrap_or(McpDetailMode::Form);
        match mode {
            McpDetailMode::Form => self.submit_mcp_server(cx),
            McpDetailMode::Json => self.import_mcp_json(cx),
        }
    }

    /// 编辑态卸载:删条目并返回列表
    pub fn uninstall_mcp_detail(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self
            .settings
            .mcp_detail
            .as_ref()
            .and_then(|d| d.editing.clone())
        else {
            return;
        };
        if self.bridge.host().remove_mcp_server(&id).is_ok() {
            self.settings.mcp_detail = None;
            self.settings_refresh(cx);
        }
        cx.notify();
    }

    /// 提交 MCP server(新增 = 新 id upsert;编辑 = 同 id 覆盖)。
    /// http 形态:url 必填 + headers 键值对(键空跳过);stdio 形态:
    /// command 必填 + args/env;超时两态共用(空 = 60000)
    pub fn submit_mcp_server(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.settings.mcp_detail.as_ref() else {
            return;
        };
        let id = match &detail.editing {
            Some(id) => id.clone(),
            None => detail
                .form_id
                .as_ref()
                .map(|i| i.read(cx).value().trim().to_string())
                .unwrap_or_default(),
        };
        if id.is_empty() {
            self.push_mcp_form_notice(t!("settings.mcp_id_empty"), cx);
            return;
        }
        let timeout = match detail
            .form_timeout
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
        {
            Some(t) if t.is_empty() => None,
            Some(t) => match t.parse::<u64>() {
                Ok(ms) => Some(ms),
                Err(_) => {
                    self.push_mcp_form_notice(t!("settings.mcp_timeout_invalid"), cx);
                    return;
                }
            },
            None => None,
        };
        let (command, args, env, cwd, url, headers) = if detail.form_http {
            let url = detail
                .form_url
                .as_ref()
                .map(|i| i.read(cx).value().trim().to_string())
                .unwrap_or_default();
            if url.is_empty() {
                self.push_mcp_form_notice(t!("settings.mcp_need_url"), cx);
                return;
            }
            let mut header_map = std::collections::BTreeMap::new();
            for (k, v) in &detail.form_headers {
                let key = k.read(cx).value().trim().to_string();
                if key.is_empty() {
                    continue;
                }
                header_map.insert(key, v.read(cx).value().to_string());
            }
            (
                String::new(),
                Vec::new(),
                std::collections::BTreeMap::new(),
                None,
                Some(url),
                header_map,
            )
        } else {
            let Some(cmd_in) = &detail.form_command else {
                return;
            };
            let command = cmd_in.read(cx).value().trim().to_string();
            if command.is_empty() {
                self.push_mcp_form_notice(t!("settings.mcp_need_command"), cx);
                return;
            }
            let args: Vec<String> = detail
                .form_args
                .iter()
                .map(|i| i.read(cx).value().trim().to_string())
                .filter(|v| !v.is_empty())
                .collect();
            let mut env = std::collections::BTreeMap::new();
            for (k, v) in &detail.form_env {
                let key = k.read(cx).value().trim().to_string();
                if key.is_empty() {
                    continue;
                }
                env.insert(key, v.read(cx).value().to_string());
            }
            let cwd = detail
                .form_cwd
                .as_ref()
                .map(|i| i.read(cx).value().trim().to_string())
                .filter(|c| !c.is_empty());
            (
                command,
                args,
                env,
                cwd,
                None,
                std::collections::BTreeMap::new(),
            )
        };
        let entry = liuma_core::settings::McpServerEntry {
            id,
            enabled: detail.form_enabled,
            command,
            args,
            env,
            cwd,
            tool_call_timeout_ms: timeout,
            url,
            headers,
        };
        match self.bridge.host().upsert_mcp_server(entry) {
            Ok(()) => {
                self.settings.mcp_detail = None;
                self.settings_refresh(cx);
            }
            Err(e) => {
                self.settings.settings_notice = Some((false, e.message));
                cx.notify();
            }
        }
    }

    pub(crate) fn push_mcp_form_notice(
        &mut self,
        msg: impl Into<gpui_kit::SharedString>,
        cx: &mut Context<Self>,
    ) {
        let msg: gpui_kit::SharedString = msg.into();
        if let Some(detail) = self.settings.mcp_detail.as_mut() {
            detail.json_preview = Some(Err(liuma_core::settings::McpJsonError {
                message: msg.to_string(),
                line: None,
            }));
        }
        cx.notify();
    }

    /// 启停 MCP server(enabled 翻转,upsert 落盘)
    pub fn toggle_mcp_server(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(mut entry) = self.settings.settings_snapshot["mcpServers"]
            .as_array()
            .and_then(|list| list.iter().find(|e| e["id"] == *id).cloned())
            .and_then(|v| serde_json::from_value::<liuma_core::settings::McpServerEntry>(v).ok())
        else {
            return;
        };
        entry.enabled = !entry.enabled;
        if self.bridge.host().upsert_mcp_server(entry).is_ok() {
            self.settings_refresh(cx);
        }
        cx.notify();
    }

    /// 卸载 MCP server(删除注册条目;端口池同步停机,工具面即时收敛)
    pub fn remove_mcp_server(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.bridge.host().remove_mcp_server(id).is_ok() {
            self.settings_refresh(cx);
        }
        cx.notify();
    }
}

/// MCP 页:未打开详情 = 列表页;已打开 = 详情页(表单 / JSON 两页签,
/// 保存是同一个动作)
pub(crate) fn mcp_section(store: &Entity<AppStore>, cx: &App) -> impl IntoElement {
    let Some(detail) = store.read(cx).settings.mcp_detail.clone() else {
        return list::mcp_list(store, cx);
    };
    detail::mcp_detail(store, &detail, cx)
}

/// MCP 连接状态着色(ready 绿 / connecting 中性 / failed 红 / 其余灰)
pub(crate) fn status_color_of(status: &(String, String), cx: &App) -> gpui_kit::Rgba {
    match status.0.as_str() {
        "ready" => theme::success(cx),
        "connecting" => theme::label_2(cx),
        "failed" => theme::danger(cx),
        _ => theme::caption(cx),
    }
}
