use super::{common::*, rpc::OPEN_TIMEOUT, runtime::Mode, scratch, Engine, Work};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;
use uuid::Uuid;

pub fn selected(chat: &Value, engine: Harness) -> Option<&str> {
    nonempty(&chat["permissionByHarness"][engine.id()])
}

fn option(id: &str, label: &str, description: &str, full: bool) -> Value {
    json!({"id":id,"label":label,"description":description,"fullAccess":full})
}

fn fixed(engine: Harness) -> Option<Value> {
    let (current, options) = match engine {
        // These built-in modes are defined by the ZCode agent-server mode schema.
        Harness::Zcode => (
            "build",
            vec![
                option("build", "更改前询问", "编辑文件或运行命令前询问。", false),
                option(
                    "guarded",
                    "自主模式",
                    "由 ZCode 识别需要确认的风险操作。",
                    false,
                ),
                option("plan", "计划模式", "先检查项目并提交计划。", false),
                option(
                    "yolo",
                    "完全访问",
                    "自动放行文件修改、命令和网络操作。",
                    true,
                ),
            ],
        ),
        // The Codex app-server represents these as sandbox and reviewer settings.
        Harness::Codex => (
            "",
            vec![
                option("ask", "请求批准", "外部写入和网络访问由你审批。", false),
                option(
                    "review",
                    "自动审批",
                    "由 Codex 自动审查需要批准的操作。",
                    false,
                ),
                option(
                    "full",
                    "完全访问",
                    "以当前账户权限运行，逐项审批关闭。",
                    true,
                ),
            ],
        ),
        _ => return None,
    };
    Some(json!({"current":current,"options":options}))
}

pub fn codex_parameters(thread: &str, mode: &str) -> Option<Value> {
    let (policy, reviewer, sandbox) = match mode {
        "ask" => ("on-request", "user", "workspaceWrite"),
        "review" => ("on-request", "auto_review", "workspaceWrite"),
        "full" => ("never", "user", "dangerFullAccess"),
        _ => return None,
    };
    Some(
        json!({"threadId":thread,"approvalPolicy":policy,"approvalsReviewer":reviewer,"sandboxPolicy":{"type":sandbox}}),
    )
}

impl Engine {
    pub(super) async fn permission_options(&self, params: &Value) -> Result<Value> {
        let engine = Harness::parse(&params["harness"])?;
        if let Some(options) = fixed(engine) {
            return Ok(options);
        }
        let workspace = field(params, "workspace")?;
        let model = text(&params["modelId"]);
        let key = json!([
            "permissions",
            engine,
            entrotect_core::project_key(workspace),
            model
        ])
        .to_string();
        if let Some((when, data)) = self.catalog.lock().unwrap().get(&key) {
            if when.elapsed() < Duration::from_secs(120) {
                return Ok(data.clone());
            }
        }
        let result = self
            .read_permission_options(engine, workspace, model)
            .await?;
        self.catalog
            .lock()
            .unwrap()
            .insert(key, (Instant::now(), result.clone()));
        Ok(result)
    }

    async fn read_permission_options(
        &self,
        engine: Harness,
        workspace: &str,
        model: &str,
    ) -> Result<Value> {
        let directory = super::workspace_path(workspace, "请先选择有效的工作目录")?;
        if engine.agent() {
            let connection = self
                .runtime()
                .connect_agent(engine, &directory, true, model)
                .await?;
            let result = async {
                let agent = connection.agent.as_ref().unwrap();
                if !agent.can_probe() {
                    bail!("当前 Harness 无法清理权限探测会话");
                }
                let session = agent.open(workspace, None, None).await?;
                let options = agent.permission_modes(&session);
                agent.remove_probe(&session).await?;
                Ok(options)
            }
            .await;
            let closed = connection.rpc.close().await;
            return result.and_then(|value| closed.map(|_| value));
        }

        let chat = scratch(engine, workspace, model);
        let result = async {
            let (connection, _) = self
                .runtime()
                .launch(&chat, engine, Mode::Offline, None)
                .await?;
            let options = async {
                self.runtime()
                    .initialize_deepseek(&chat, &connection)
                    .await?;
                let id = Uuid::new_v4().to_string();
                connection
                    .rpc
                    .request(
                        "session/working-directory/get",
                        json!({"sessionId":id}),
                        OPEN_TIMEOUT,
                    )
                    .await?;
                connection
                    .rpc
                    .control("permissions", Some(&id), None, Duration::from_secs(8))
                    .await
            }
            .await;
            let closed = connection.rpc.close().await;
            options.and_then(|value| closed.map(|_| value))
        }
        .await;
        self.clean_scratch(field(&chat, "id")?);
        result
    }

    pub(super) async fn select_permission(
        self: &Arc<Self>,
        id: &str,
        engine: Harness,
        mode: &str,
    ) -> Result<Value> {
        let _reserved = self.reservation(id, Work::Edit)?;
        let mut chat = self.store().get(id)?;
        if chat["harness"] != engine.id() {
            bail!("Harness 已切换，请重新选择权限模式");
        }
        if selected(&chat, engine) == Some(mode) {
            return Ok(chat);
        }
        let catalog = self
            .permission_options(&json!({
                "harness":engine,"workspace":chat["workspace"],"modelId":chat["modelId"]
            }))
            .await?;
        if !rows(&catalog["options"])
            .iter()
            .any(|item| item["id"] == mode)
        {
            bail!("当前 Harness 没有提供此权限模式");
        }
        chat["permissionByHarness"][engine.id()] = json!(mode);
        // Keep the transcript and any previous turn error visible while editing the setting.
        self.store().save(chat.clone())?;
        self.emit(json!({"type":"conversation","conversation":chat}));
        Ok(chat)
    }
}
