//! Prime's MCP endpoint: the project, role, worktree and run tools of `POST /mcp/{project}`.

use super::*;

pub(crate) async fn mcp_post(State(s): State<AppState>, Path(project): Path<String>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(r) = rpc::refuse_proxied(&headers) {
        return r;
    }
    let token = bearer_token(&headers);
    if s.engine.projects().get(&project).is_none() || !s.chat.verify_token(&project, token) {
        return (StatusCode::UNAUTHORIZED, "invalid MCP token").into_response();
    }
    rpc::serve(&Ctx { s, project }, &body, BatchMode::Array).await
}

pub(crate) struct Ctx {
    pub(crate) s: AppState,
    pub(crate) project: String,
}

impl rpc::ToolHost for Ctx {
    fn server_name(&self) -> &'static str {
        "forge"
    }

    fn instructions(&self) -> &'static str {
        "Claude Forge: design, save and run pipelines for this project; inspect runs; manage roles."
    }

    fn tools(&self) -> Vec<Value> {
        super::defs::prime_surface_with(self.s.opts.self_deploy, self.s.grant_helper.paired()).defs()
    }

    async fn call(&self, name: &str, args: &Value) -> ToolOut {
        Ctx::call(self, name, args).await
    }
}

impl Ctx {
    pub(crate) async fn call(&self, name: &str, a: &Value) -> ToolOut {
        match name {
            "list_pipelines" => self.list_pipelines(a),
            "publish_pipeline" => self.publish_pipeline(a),
            "get_usage_hold" => Ok(crate::usage_api::view_json(&self.s)),
            "get_toolchain" => self.s.engine.toolchain_info(&self.project).map(|i| serde_json::to_value(i).unwrap_or_default()).map_err(|e| e.to_string()),
            "delete_shared_pipeline" => self.delete_shared_pipeline(a),
            "get_pipeline" => self.get_pipeline(req_str(a, "name")?),
            "validate_pipeline" => self.validate(req_str(a, "yaml")?),
            "save_pipeline" => self.save_pipeline(opt_str(a, "name"), req_str(a, "yaml")?),
            "delete_pipeline" => self.delete_pipeline(req_str(a, "name")?),
            "list_roles" => self.list_roles(),
            "delete_role" => self.delete_role(req_str(a, "name")?),
            "update_project" => self.update_project(a),
            "set_review_policy" => self.set_review_policy(a).await,
            "deploy_forge" => self.deploy_forge(a).await,
            "define_role" => self.define_role(a),
            "label_worker" => self.label_worker(a),
            "reset_role" => self.reset_role(req_str(a, "name")?, a.get("worktree")),
            "allow_role_tool" => crate::projects_api::allow_role_tool(&self.s, "Prime", &self.project, req_str(a, "name")?, req_str(a, "rule")?, opt_str(a, "retry_run")).map_err(|(_, e)| e.into()),
            "create_worktree" => self.create_worktree(a).await,
            "list_worktrees" => self.list_worktrees(opt_str(a, "role")).await,
            "merge_worktree" => self.merge_worktree(req_str(a, "id")?, a.get("keep").and_then(Value::as_bool).unwrap_or(false)).await,
            "remove_worktree" | "abandon_worktree" => {
                self.remove_worktree(
                    req_str(a, "id")?,
                    a.get("delete_branch").and_then(Value::as_bool).unwrap_or(true),
                    a.get("force").and_then(Value::as_bool).unwrap_or(false),
                )
                .await
            }
            "start_run" => self.start_run(a),
            "run_worker" => self.run_worker(a),
            "consolidate_now" => self.consolidate_now(a),
            "list_runs" => self.list_runs(
                a.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize,
                a.get("top_level").and_then(Value::as_bool).unwrap_or(true),
            ),
            "get_run" => self.get_run(req_str(a, "run_id")?),
            "wait_for_run" => self.wait_for_run(req_str(a, "run_id")?, a.get("timeout_secs").and_then(Value::as_u64).unwrap_or(120)).await,
            "get_logs" => self.get_logs(req_str(a, "run_id")?, req_str(a, "node_id")?, a.get("tail").and_then(Value::as_u64).unwrap_or(60) as usize),
            "cancel_run" => self.cancel_run(req_str(a, "run_id")?),
            "send_to_agent" => self.send_to_agent(req_str(a, "run_id")?, req_str(a, "node_id")?, req_str(a, "text")?),
            "ask_human" => ask_human(&self.s, Asking::Prime(&self.project), a).await,
            "end_turn" => end_turn_prime(&self.s, &self.project, a),
            "cancel_question" => cancel_question(&self.s, Asking::Prime(&self.project), req_str(a, "qid")?),
            "set_status" => self.set_status(a),
            "list_sessions" => crate::sessions_api::list_sessions_call(&self.s, a).await,
            "list_events" => self.list_events(a),
            "emit_event" => self.emit_event(a),
            "fire_trigger" => crate::triggers_api::mcp_fire(&self.s, &self.project, a).await,
            other if (crate::knowledge_api::KnowledgeTools { writer: false }).handles(other) => {
                crate::knowledge_api::mcp_call(&self.s, Some(&self.project), crate::knowledge_api::Who::Prime, other, a).await.unwrap_or_else(|| Err(format!("unknown tool `{other}`")))
            }
            other if other.starts_with("app_") => crate::app_api::mcp_call(&self.s, crate::app_api::Who::Prime(&self.project), other, a).await.unwrap_or_else(|| Err(format!("unknown tool `{other}`"))),
            other if other == "screenshot" => crate::screenshot_api::mcp_call(&self.s, crate::screenshot_api::Who::Prime(&self.project), other, a).await.unwrap_or_else(|| Err(format!("unknown tool `{other}`"))),
            other if crate::grants_api::handles(other) => crate::grants_api::mcp_call(&self.s, forge_engine::GrantAsker::Prime(&self.project), other, a).await.unwrap_or_else(|| Err(format!("unknown tool `{other}`"))),
            other if crate::pins_api::mcp_handles(other) => crate::pins_api::mcp_call(&self.s, crate::pins_api::Who::Prime(&self.project), other, a).await.unwrap_or_else(|| Err(format!("unknown tool `{other}`"))),
            other if (crate::backlog_tools::BacklogTools { overseer: false }).handles(other) => {
                crate::backlog_tools::mcp_call(&self.s, crate::backlog_tools::Who::Prime(&self.project), other, a).await.unwrap_or_else(|| Err(format!("unknown tool `{other}`")))
            }
            other => pages_api::call(&self.s, &self.project, "prime", other, a)
                .or_else(|| crate::triggers_api::mcp_call(&self.s, &self.project, other, a))
                .or_else(|| crate::insights_api::read_call(&self.s, Some(&self.project), other, a))
                .unwrap_or_else(|| Err(format!("unknown tool `{other}`"))),
        }
    }

    fn run(&self, run_id: &str) -> Result<Run, String> {
        let run = self.s.engine.get_run(run_id).map_err(|e| e.to_string())?;
        if run.project_id.as_deref() != Some(&self.project) {
            return Err(format!("run `{run_id}` does not belong to this project"));
        }
        Ok(run)
    }

    fn list_pipelines(&self, a: &Value) -> ToolOut {
        crate::library_api::list(&self.s, Some(&self.project), opt_str(a, "scope"), opt_str(a, "kind"))
    }

    fn get_pipeline(&self, name: &str) -> ToolOut {
        crate::library_api::get_one(&self.s, Some(&self.project), name)
    }

    fn library_actor(&self) -> forge_engine::shared_library::LibraryActor {
        forge_engine::shared_library::LibraryActor::Prime { project: self.project.clone() }
    }

    fn publish_pipeline(&self, a: &Value) -> ToolOut {
        if a.get("shadow").is_some() || a.get("owner").is_some() {
            return Err("`shadow` and `owner` are for admins and the overseer; ask the overseer if a built-in needs replacing".into());
        }
        crate::library_api::publish(&self.s, self.library_actor(), a)
    }

    fn delete_shared_pipeline(&self, a: &Value) -> ToolOut {
        let version = a.get("version").and_then(Value::as_u64).filter(|v| *v >= 1 && *v <= u32::MAX as u64).ok_or("missing `version` (a number from 1)")? as u32;
        crate::library_api::delete(&self.s, self.library_actor(), req_str(a, "name")?, Some(version), Default::default())
    }

    fn validate(&self, yaml: &str) -> ToolOut {
        let v = self.s.engine.validate_in_project(Some(&self.project), yaml);
        if let Some(e) = v.error {
            return Err(format!("parse error: {e}"));
        }
        let blocking = v.diagnostics.iter().any(is_blocking);
        let out = json!({"valid": !blocking, "diagnostics": v.diagnostics});
        if blocking {
            Err(serde_json::to_string_pretty(&out).unwrap_or_default())
        } else {
            Ok(out)
        }
    }

    fn save_pipeline(&self, name: Option<&str>, yaml: &str) -> ToolOut {
        let (name, warnings) = self.s.engine.save_project_pipeline(&self.project, name, yaml)?;
        self.s.chat.notice(&self.project, format!("Prime saved pipeline `{name}`"), "info", None);
        Ok(json!({"saved": name, "warnings": warnings}))
    }

    fn delete_pipeline(&self, name: &str) -> ToolOut {
        match self.s.engine.projects().delete_pipeline(&self.project, name) {
            Ok(true) => Ok(json!({"deleted": name})),
            Ok(false) => Err(format!("pipeline `{name}` not found in this project")),
            Err(e) => Err(format!("{e:#}")),
        }
    }

    fn list_roles(&self) -> ToolOut {
        let p = self.s.engine.projects().get(&self.project).ok_or("project not found")?;
        let workers: Vec<Value> = p
            .workers
            .values()
            .map(|w| worker_json(w, &p))
            .collect();
        Ok(json!({"roles": workers}))
    }

    fn define_role(&self, a: &Value) -> ToolOut {
        let name = req_str(a, "name")?;
        let list = |k: &str| -> Vec<String> {
            a.get(k).and_then(Value::as_array).map(|v| v.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
        };
        if a.get("labels").is_some() {
            return Err("define_role takes no `labels`: labels belong to workers (a role in one place). Use label_worker(role, labels, worktree?) or create_worktree(..., labels)".into());
        }
        // `kind` and `type` distinguish "omitted" from "" (none / detach).
        let given = |k: &str| match a.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.trim().to_string())),
            Some(_) => Err(format!("`{k}` must be a string")),
        };
        let kind = given("kind")?;
        let wtype = given("type")?;
        if let Some(k) = &kind {
            forge_engine::projects::normalize_kind(Some(k))?;
        }
        let role = opt_str(a, "role").unwrap_or("").to_string();
        let projects = self.s.engine.projects();
        let before = projects.get(&self.project).and_then(|p| p.workers.get(name).cloned());
        let typed_after = match wtype.as_deref() {
            Some("") => false,
            Some(_) => true,
            None => before.as_ref().is_some_and(|w| w.worker_type.is_some()),
        };
        if !typed_after && role.trim().is_empty() {
            return Err("`role` is required for a role without a type (give `type` to use a built-in type; then `role` is optional extra instructions)".into());
        }
        let def = WorkerDefaults {
            role,
            kind,
            worker_type: wtype,
            model: opt_str(a, "model").map(String::from),
            effort: opt_str(a, "effort").map(String::from),
            permission_mode: opt_str(a, "permission_mode").map(String::from),
            allowed_tools: list("allowed_tools"),
            disallowed_tools: list("disallowed_tools"),
        };
        let kind_given = def.kind.is_some();
        let w = projects.define_worker(&self.project, def, name).map_err(|e| format!("{e:#}"))?;
        let mut out = json!({"role": w.name, "type": w.worker_type, "kind": w.kind, "has_memory": w.has_memory()});
        let mut text = format!("Prime defined role `{name}`");
        if let Some(t) = &w.worker_type {
            text.push_str(&format!(" (type `{t}`)"));
        }
        // Linking a custom investigator to another type without `kind` clears the kind
        // (docs/design/builtin-workers.md 3.3): say so.
        let lost = !kind_given && before.as_ref().is_some_and(|b| b.kind.as_deref() == Some(forge_engine::knowledge::KIND_INVESTIGATOR)) && w.kind.is_none();
        if lost {
            let warn = format!(
                "`{name}` was an investigator and is no longer one: its kind was cleared because `kind` was not given and the type `{}` has none. Pass kind: \"investigator\" to keep it (investigate/consolidate need an investigator).",
                w.worker_type.as_deref().unwrap_or("")
            );
            out["warning"] = json!(warn);
            self.s.chat.notice(&self.project, format!("{text}. Warning: {warn}"), "warning", None);
        } else {
            self.s.chat.notice(&self.project, text, "info", None);
        }
        Ok(out)
    }

    /// Set the labels of one worker (a role in one place: a worktree, or the main workspace).
    fn label_worker(&self, a: &Value) -> ToolOut {
        let name = req_str(a, "role")?;
        let labels = strict_string_list(a.get("labels").ok_or("missing labels (an array of strings; [] clears them)")?)?;
        let wt = instance_id(opt_str(a, "worktree"));
        let projects = self.s.engine.projects();
        let p = projects.get(&self.project).ok_or("project not found")?;
        if !p.workers.contains_key(name) {
            return Err(format!("role `{name}` not found"));
        }
        if !wt.is_empty() && !p.worktrees.contains_key(&wt) {
            return Err(format!("worktree `{wt}` not found"));
        }
        let w = projects.set_instance_labels(&self.project, name, &wt, &labels).map_err(|e| format!("{e:#}"))?;
        Ok(json!({"role": w.name, "worktree": if wt.is_empty() { "main" } else { wt.as_str() }, "labels": w.instances.get(&wt).map(|i| i.labels.clone()).unwrap_or_default()}))
    }

    /// Same rules as the REST delete: refused while a worker of the role is busy or the role owns worktrees.
    fn delete_role(&self, name: &str) -> ToolOut {
        self.s.engine.projects().remove_worker(&self.project, name).map_err(|e| format!("{e:#}"))?;
        self.s.chat.notice(&self.project, format!("Prime deleted role `{name}`"), "info", None);
        Ok(json!({"deleted": name}))
    }

    /// Same fields and validation as PATCH /api/projects/{id} (the ones Prime may touch).
    fn update_project(&self, a: &Value) -> ToolOut {
        let model = match a.get("prime_model") {
            None | Some(Value::Null) => None,
            Some(Value::String(m)) => Some(m.trim().to_string()),
            Some(_) => return Err("`prime_model` must be a string (empty = default model)".into()),
        };
        let effort = match a.get("prime_effort") {
            None | Some(Value::Null) => None,
            Some(Value::String(m)) => Some(m.trim().to_string()),
            Some(_) => return Err("`prime_effort` must be a string (empty = default effort)".into()),
        };
        let models = match a.get("models") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.clone()),
        };
        let description = match a.get("description") {
            None | Some(Value::Null) => None,
            Some(Value::String(d)) => Some(d.clone()),
            Some(_) => return Err("`description` must be a string".into()),
        };
        let env = match a.get("worktree_env") {
            None | Some(Value::Null) => None,
            Some(Value::Object(o)) => {
                let mut map = indexmap::IndexMap::new();
                for (k, v) in o {
                    map.insert(k.clone(), v.as_str().ok_or_else(|| format!("worktree_env value for `{k}` must be a string"))?.to_string());
                }
                Some(map)
            }
            Some(_) => return Err("`worktree_env` must be an object of strings (replaces the whole map; {} clears it)".into()),
        };
        let cleanup = match a.get("worktree_cleanup") {
            None | Some(Value::Null) => None,
            Some(Value::Array(list)) => {
                let mut v = Vec::new();
                for t in list {
                    v.push(t.as_str().ok_or("worktree_cleanup entries must be strings (path templates)")?.to_string());
                }
                Some(v)
            }
            Some(_) => return Err("`worktree_cleanup` must be an array of path templates ([] turns the default off)".into()),
        };
        let seed = match a.get("worktree_seed") {
            None | Some(Value::Null) => None,
            Some(v @ Value::Array(_)) => Some(
                serde_json::from_value::<Vec<forge_engine::projects::WorktreeSeed>>(v.clone())
                    .map_err(|e| format!("`worktree_seed` must be an array of {{from, to?}} objects with string values: {e}"))?,
            ),
            Some(_) => return Err("`worktree_seed` must be an array of {from, to?} objects ([] turns seeding off)".into()),
        };
        let pin_roots = match a.get("pin_roots") {
            None | Some(Value::Null) => None,
            Some(Value::Array(list)) => {
                let mut v = Vec::new();
                for t in list {
                    v.push(t.as_str().ok_or("pin_roots entries must be strings (absolute folders)")?.to_string());
                }
                Some(v)
            }
            Some(_) => return Err("`pin_roots` must be an array of absolute folders ([] clears it)".into()),
        };
        let worktrees_dir = match a.get("worktrees_dir") {
            None | Some(Value::Null) => None,
            Some(Value::String(d)) => Some(d.clone()),
            Some(_) => return Err("`worktrees_dir` must be a string (absolute folder; empty = default under the data folder)".into()),
        };
        let git_identity = match a.get("git_identity") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.clone()),
        };
        let knowledge = match a.get("knowledge") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.clone()),
        };
        let worker_context = match a.get("worker_context") {
            None | Some(Value::Null) => None,
            Some(Value::String(c)) => Some(c.clone()),
            Some(_) => return Err("`worker_context` must be a string".into()),
        };
        let library = match a.get("library") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.clone()),
        };
        let toolchain = match a.get("toolchain") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.clone()),
        };
        let toolchain_changed = toolchain.is_some();
        let app = match a.get("app") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.clone()),
        };
        let human_review = match a.get("human_review") {
            None | Some(Value::Null) => None,
            Some(Value::String(c)) => Some(c.clone()),
            Some(_) => return Err("`human_review` must be a string (always, until_waived, never; \"\" clears it)".into()),
        };
        if model.is_none() && effort.is_none() && models.is_none() && description.is_none() && env.is_none() && cleanup.is_none() && seed.is_none() && pin_roots.is_none() && worktrees_dir.is_none() && git_identity.is_none() && knowledge.is_none() && worker_context.is_none() && library.is_none() && toolchain.is_none() && app.is_none() && human_review.is_none() {
            return Err("give at least one of prime_model, prime_effort, models, worktree_env, worktree_cleanup, worktree_seed, pin_roots, worktrees_dir, description, git_identity, knowledge, worker_context, library, toolchain, app, human_review".into());
        }
        let patch = forge_engine::projects::ProjectPatch {
            description,
            prime_model: model,
            prime_effort: effort,
            models,
            worktree_env: env,
            worktree_cleanup: cleanup,
            worktree_seed: seed,
            pin_roots,
            worktrees_dir,
            git_identity,
            knowledge,
            worker_context,
            library,
            toolchain,
            app,
            human_review,
            ..Default::default()
        };
        let project = self.s.engine.patch_project(&self.project, patch, false).map_err(|e| e.message().to_string())?;
        self.s.chat.notice(&self.project, "Prime updated the project settings", "info", None);
        let mut out = json!({"prime_model": project.prime.model, "prime_effort": project.prime.effort, "models": project.models, "description": project.description, "worktree_env": project.worktree_env, "worktree_cleanup": forge_engine::worktree_cleanup::effective_templates(&project), "worktree_seed": project.worktree_seed, "pin_roots": project.pin_roots, "worktrees_dir": project.worktrees_dir, "git_identity": project.git_identity, "worker_context": project.worker_context, "human_review": project.human_review, "library": project.library, "toolchain": project.toolchain, "app": project.app});
        if toolchain_changed {
            // The commands runs in the main workspace now get.
            if let Ok(info) = self.s.engine.toolchain_info(&self.project) {
                out["effective_toolchain"] = serde_json::to_value(info.effective).unwrap_or_default();
            }
        }
        Ok(out)
    }

    /// `set_review_policy`: a run family's, a backlog's or the project's human review policy.
    async fn set_review_policy(&self, a: &Value) -> ToolOut {
        use forge_engine::types::review::ReviewPolicy;
        let policy_text = req_str(a, "policy")?;
        let policy = ReviewPolicy::parse(policy_text)?;
        let label = policy.map(|p| p.as_str()).unwrap_or("inherit");
        match req_str(a, "scope")? {
            "run" => {
                let id = opt_str(a, "id").ok_or("`id` (the run id) is required for scope run")?;
                let run = self.run(id)?;
                let summary = self.s.engine.set_run_review_policy(&run.id, policy, "Prime").map_err(|e| e.to_string())?;
                self.s.chat.notice(&self.project, format!("Prime set the human review policy of run {} to `{label}`", summary.id), "info", Some(summary.id.clone()));
                Ok(json!({"scope": "run", "id": summary.id, "policy": policy, "resolved": self.s.engine.review_policy(&summary.id).map_err(|e| e.to_string())?}))
            }
            "backlog" => {
                let id = opt_str(a, "id").unwrap_or("main");
                let settings = json!({"human_review": policy.map(|p| p.as_str())});
                let op = forge_engine::backlog::Op::Update(forge_engine::backlog::BacklogPatch { settings: Some(settings), ..Default::default() });
                let out = self.s.backlogs.mutate(&self.project, id, op, None, "Prime").await.map_err(|e| e.to_string())?;
                Ok(json!({"scope": "backlog", "id": id, "policy": policy, "rev": out.rev}))
            }
            "project" => {
                let patch = forge_engine::projects::ProjectPatch { human_review: Some(policy_text.to_string()), ..Default::default() };
                let project = self.s.engine.patch_project(&self.project, patch, false).map_err(|e| e.message().to_string())?;
                self.s.chat.notice(&self.project, format!("Prime set the project's human review policy to `{label}`"), "info", None);
                Ok(json!({"scope": "project", "id": project.id, "policy": project.human_review}))
            }
            other => Err(format!("unknown scope `{other}` (run, backlog or project)")),
        }
    }

    /// Build the requested ref in a clean checkout, stage it and trigger the privileged
    /// apply task (see docs/self-deploy.md). The run is cut off by the restart.
    async fn deploy_forge(&self, a: &Value) -> ToolOut {
        if !self.s.opts.self_deploy {
            return Err("self-deploy is not enabled on this server (it must run with --self-deploy; see docs/self-deploy.md)".into());
        }
        let git_ref = opt_str(a, "ref").unwrap_or("main");
        if !crate::deploy::valid_ref(git_ref) {
            return Err(format!("`{git_ref}` is not a valid git ref"));
        }
        let force = a.get("force").and_then(Value::as_bool).unwrap_or(false);
        let projects = self.s.engine.projects().list();
        let primes: Vec<(String, bool)> =
            projects.iter().filter(|p| p.archived_at.is_none()).map(|p| (p.id.clone(), self.s.chat.status(&p.id).busy)).collect();
        crate::deploy::check_allowed(&self.s.engine.list_runs(), &primes, &self.project, force, &crate::backlog_api::active_backlogs(&self.s))?;
        let project = projects.iter().find(|p| p.id == self.project).ok_or("project not found")?;
        let data_dir = self.s.engine.config().data_dir.clone();
        let src = crate::deploy::deploy_dir(&data_dir).join("src");
        let staging = crate::deploy::staging_dir(&data_dir, self.s.opts.staging_dir.as_deref());
        let forge_exe = std::env::current_exe().map_err(|e| format!("cannot locate forge.exe: {e}"))?;
        let mut arguments = Map::new();
        for (k, v) in [
            ("ref", git_ref.to_string()),
            ("repo", crate::deploy::safe_path_arg(std::path::Path::new(&project.workspace))?),
            ("src", crate::deploy::safe_path_arg(&src)?),
            ("forge_exe", crate::deploy::safe_path_arg(&forge_exe)?),
            ("staging", crate::deploy::safe_path_arg(&staging)?),
            ("project", self.project.clone()),
            ("target_dir", crate::deploy::safe_path_arg(&crate::deploy::deploy_target_dir(self.s.opts.deploy_target_dir.as_deref()))?),
        ] {
            arguments.insert(k.into(), Value::String(v));
        }
        let req = StartRunRequest {
            pipeline: None,
            yaml: Some(crate::deploy::DEPLOY_PIPELINE.to_string()),
            arguments,
            workspace: None,
            label: Some(format!("deploy Forge ({git_ref})")),
            project: Some(self.project.clone()),
            worktree: None,
            created_by: Some("Prime".into()),
            origin: Some("prime".into()),
            trigger: self.s.triggers.prime_cause(&self.project),
            insights_all: false,
            resolved: None,
            resolved_source: None,
            parent: None,
            backlog_item: None,
        };
        let run = self.s.engine.start_run(req).map_err(|e| e.to_string())?;
        self.s.chat.log_run_started(&self.project, &run.id, &run.pipeline_name, run.label.clone());
        let parked = crate::deploy::parked_note(&self.s.engine.list_runs()).map(|n| format!(" ({n})")).unwrap_or_default();
        self.s.chat.notice(&self.project, format!("Prime started a Forge deploy of `{git_ref}`; Forge will restart when the build is done{parked}"), "warning", Some(run.id.clone()));
        tracing::warn!("Prime ({}) started a Forge deploy of {git_ref} (run {}, force={force})", self.project, run.id);
        Ok(json!({
            "run_id": run.id,
            "ref": git_ref,
            "status": "running",
            "note": "Building (several minutes), then staging; the server restarts ~10 s after the build finishes and this run is cut off by that. After the restart you get a [forge] message with the outcome (deployed / rolled back / failed). Tell the user now that Forge is about to restart.",
        }))
    }

    /// `worktree` absent: forget all the role's workers' sessions; a worktree id or `"main"`: just that one.
    fn reset_role(&self, name: &str, worktree: Option<&Value>) -> ToolOut {
        let instance = match worktree {
            None | Some(Value::Null) => None,
            Some(Value::String(w)) => Some(if w == "main" { "" } else { w.as_str() }),
            Some(_) => return Err("`worktree` must be a worktree id or \"main\"".into()),
        };
        self.s.engine.projects().reset_worker(&self.project, name, instance).map_err(crate::support::ToolErr::from)?;
        self.s.chat.notice(&self.project, format!("Prime reset role `{name}`"), "info", None);
        Ok(json!({"reset": name, "worktree": instance.map(|i| if i.is_empty() { "main" } else { i })}))
    }

    async fn blocking<T: Send + 'static>(&self, f: impl FnOnce(forge_engine::Engine) -> T + Send + 'static) -> Result<T, String> {
        let e = self.s.engine.clone();
        tokio::task::spawn_blocking(move || f(e)).await.map_err(|e| e.to_string())
    }

    async fn create_worktree(&self, a: &Value) -> ToolOut {
        let (worker, name) = (req_str(a, "role")?.to_string(), req_str(a, "name")?.to_string());
        let base = opt_str(a, "base").map(String::from);
        let project = self.project.clone();
        let labels = a.get("labels").map(strict_string_list).transpose()?.unwrap_or_default();
        let info = self.blocking(move |e| e.create_worktree_labeled(&project, &worker, &name, base.as_deref(), &labels)).await?.map_err(|e| e.to_string())?;
        self.s.chat.notice(&self.project, format!("Prime created worktree `{}` (branch `{}` from `{}`)", info.id, info.branch, info.base), "info", None);
        Ok(serde_json::to_value(info).unwrap_or_default())
    }

    async fn list_worktrees(&self, worker: Option<&str>) -> ToolOut {
        let (project, worker) = (self.project.clone(), worker.map(String::from));
        let list = self.blocking(move |e| e.list_worktrees(&project, worker.as_deref())).await?.map_err(|e| e.to_string())?;
        Ok(json!({"worktrees": list}))
    }

    async fn merge_worktree(&self, id: &str, keep: bool) -> ToolOut {
        let (project, wid) = (self.project.clone(), id.to_string());
        let rep = self.blocking(move |e| e.merge_worktree(&project, &wid, keep)).await?.map_err(|e| e.to_string())?;
        self.s.chat.notice(
            &self.project,
            format!("Prime merged worktree `{}` into `{}` ({} commit(s)){}", rep.id, rep.base, rep.commits, if rep.kept { "" } else { "; worktree and branch removed" }) + &crate::projects_api::note(rep.removed.cleanup_note()),
            "info",
            None,
        );
        Ok(serde_json::to_value(rep).unwrap_or_default())
    }

    async fn remove_worktree(&self, id: &str, delete_branch: bool, force: bool) -> ToolOut {
        let (project, wid) = (self.project.clone(), id.to_string());
        let rem = self.blocking(move |e| e.remove_worktree(&project, &wid, delete_branch, force)).await?.map_err(|e| e.to_string())?;
        self.s.chat.notice(&self.project, format!("Prime removed worktree `{id}`{}", crate::projects_api::note(rem.cleanup_note())), "info", None);
        Ok(serde_json::to_value(rem).unwrap_or_default())
    }

    fn start_run(&self, a: &Value) -> ToolOut {
        let arguments: Map<String, Value> = a.get("arguments").and_then(Value::as_object).cloned().unwrap_or_default();
        let req = StartRunRequest {
            pipeline: opt_str(a, "pipeline").map(String::from),
            yaml: opt_str(a, "yaml").map(String::from),
            arguments,
            workspace: None,
            label: opt_str(a, "label").map(String::from),
            project: Some(self.project.clone()),
            worktree: opt_str(a, "worktree").map(String::from),
            created_by: Some("Prime".into()),
            origin: Some("prime".into()),
            trigger: self.s.triggers.prime_cause(&self.project),
            insights_all: false,
            resolved: None,
            resolved_source: None,
            parent: None,
            backlog_item: None,
        };
        let run = self.s.engine.start_run(req).map_err(|e| match e {
            forge_engine::EngineError::Invalid { message, diagnostics } if !diagnostics.is_empty() => format!(
                "{message}:\n{}",
                diagnostics.iter().map(|d| format!("- {}: {}", d.path, d.message)).collect::<Vec<_>>().join("\n")
            ),
            other => other.to_string(),
        })?;
        self.s.chat.log_run_started(&self.project, &run.id, &run.pipeline_name, run.label.clone());
        tracing::info!("Prime ({}) started run {} ({})", self.project, run.id, run.pipeline_name);
        Ok(json!({
            "run_id": run.id,
            "pipeline": run.pipeline_name,
            "status": "running",
            "note": "Progress is posted to the chat; you'll get a [forge] message when it finishes.",
        }))
    }

    /// `run_worker`: a one-node run of a role's worker with `prompt` (see
    /// `worker_runs::start_worker_run_with_outputs`). A busy worker's run waits for it.
    fn run_worker(&self, a: &Value) -> ToolOut {
        let (worker, prompt) = (req_str(a, "role")?.trim(), req_str(a, "prompt")?);
        if prompt.trim().is_empty() {
            return Err("`prompt` is empty".into());
        }
        let worktree = match opt_str(a, "worktree") {
            None | Some("") | Some("main") => None,
            Some(w) => Some(w),
        };
        let outputs: Vec<forge_pipeline::OutputSpec> = match a.get("outputs") {
            None | Some(Value::Null) => Vec::new(),
            Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("`outputs` must be a list of {{name, type, description?, optional?}}: {e}"))?,
        };
        let busy = self.s.engine.projects().is_instance_busy(&self.project, worker, worktree.unwrap_or(""));
        let label = format!("worker {worker}: {}", prompt.trim().lines().next().unwrap_or("").chars().take(60).collect::<String>());
        let spec = forge_engine::worker_runs::WorkerRunSpec {
            project: &self.project,
            worker,
            worktree,
            prompt: prompt.to_string(),
            label: Some(label),
            cause: None,
            created_by: Some("Prime".into()),
            outputs,
            origin: Some(forge_engine::RunOrigin::Prime),
            create_from_type: true,
        };
        let run = forge_engine::worker_runs::start_worker_run_with_outputs(&self.s.engine, spec, &self.s.chat.run_logger(&self.project)).map_err(|e| format!("{e:#}"))?;
        tracing::info!("Prime ({}) started worker run {} ({worker})", self.project, run.id);
        Ok(json!({
            "run_id": run.id,
            "role": worker,
            "worktree": worktree,
            "status": if busy { "queued" } else { "running" },
            "note": if busy {
                "This worker is busy in another run: this one waits for it and starts when it is free. You'll get a [forge] message when it finishes."
            } else {
                "You'll get a [forge] message when it finishes; get_run shows the worker's result and outputs."
            },
        }))
    }

    /// `consolidate_now`: start the embedded `consolidate` pipeline.
    fn consolidate_now(&self, a: &Value) -> ToolOut {
        let scope = match opt_str(a, "scope") {
            None | Some("project") => "project",
            Some("global") => "global",
            Some(_) => return Err("`scope` must be project or global".into()),
        };
        let mut arguments = Map::new();
        arguments.insert("scope".into(), json!(scope));
        if let Some(w) = opt_str(a, "role") {
            arguments.insert("worker".into(), json!(w));
        }
        self.start_run(&json!({"pipeline": forge_engine::knowledge::CONSOLIDATE_PIPELINE_NAME, "arguments": arguments, "label": format!("consolidate knowledge ({scope})")}))
    }

    /// `top_level` (the default) hides sub-runs; a run with sub-runs says how many.
    fn list_runs(&self, limit: usize, top_level: bool) -> ToolOut {
        let runs: Vec<Value> = self
            .s
            .engine
            .list_runs()
            .into_iter()
            .filter(|r| r.project_id.as_deref() == Some(&self.project) && (!top_level || r.parent.is_none()))
            .take(limit.clamp(1, 100))
            .map(|r| {
                let mut v = json!({"run_id": r.id, "pipeline": r.pipeline_name, "label": r.label, "status": r.status, "worktree": r.worktree,
                       "origin": r.origin, "created_at": r.created_at, "ended_at": r.ended_at, "error": r.error});
                if let Some(p) = &r.parent {
                    v["parent"] = json!({"run_id": p.run_id, "node": p.exec_id});
                }
                let n = self.s.engine.child_runs(&r.id).len();
                if n > 0 {
                    v["sub_runs"] = json!(format!("{n} sub-run{}", if n == 1 { "" } else { "s" }));
                }
                v
            })
            .collect();
        Ok(json!({"runs": runs}))
    }

    fn list_events(&self, a: &Value) -> ToolOut {
        let limit = a.get("limit").and_then(Value::as_u64).unwrap_or(20).clamp(1, 100) as usize;
        let filter = forge_engine::events::EventFilter { type_prefix: opt_str(a, "type_prefix").map(String::from), source: None };
        let events = self.s.engine.events().recent(&self.project, limit, &filter);
        Ok(json!({"events": events}))
    }

    fn emit_event(&self, a: &Value) -> ToolOut {
        use forge_engine::events::{Actor, ActorKind, EventSource, EventSourceKind, ForgeEvent, Target};
        let ty = req_str(a, "type")?;
        let targets: Vec<Target> = match a.get("targets") {
            None | Some(Value::Null) => vec![],
            Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("invalid `targets`: {e}"))?,
        };
        let data = a.get("data").cloned().unwrap_or(Value::Null);
        let ev = ForgeEvent::new(&self.project, EventSource::new(EventSourceKind::Manual, None), ty, data)
            .with_actor(Actor::new(ActorKind::Agent, "prime"))
            .with_cause(self.s.triggers.prime_cause(&self.project))
            .with_targets(targets);
        let stored = self.s.engine.events().publish(ev).map_err(|e| format!("{e:#}"))?;
        Ok(json!({"event": stored}))
    }

    fn get_run(&self, run_id: &str) -> ToolOut {
        let run = self.run(run_id)?;
        Ok(run_report(&run, &self.s.engine.child_runs(run_id)))
    }

    async fn wait_for_run(&self, run_id: &str, timeout_secs: u64) -> ToolOut {
        let deadline = Instant::now() + Duration::from_secs(timeout_secs.clamp(1, 600));
        loop {
            let run = self.run(run_id)?;
            if run.status != RunStatus::Running || Instant::now() >= deadline {
                let mut report = run_report(&run, &self.s.engine.child_runs(run_id));
                if run.status == RunStatus::Running {
                    report["note"] = json!("still running (wait timed out)");
                }
                return Ok(report);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    fn get_logs(&self, run_id: &str, node_id: &str, tail: usize) -> ToolOut {
        let run = self.run(run_id)?;
        if !run.executions.contains_key(node_id) {
            let ids: Vec<&String> = run.executions.keys().collect();
            return Err(format!("no node `{node_id}` in run `{run_id}`; nodes: {ids:?}"));
        }
        let entries = self.s.engine.read_log(run_id, node_id).map_err(|e| e.to_string())?;
        let lines: Vec<String> = entries.iter().filter_map(|e| log_line(&e.body)).collect();
        let start = lines.len().saturating_sub(tail.clamp(1, 500));
        Ok(Value::String(if lines.is_empty() { "(no log entries)".into() } else { lines[start..].join("\n") }))
    }

    fn cancel_run(&self, run_id: &str) -> ToolOut {
        self.run(run_id)?;
        let s = self.s.engine.cancel_run(run_id, "Prime").map_err(|e| e.to_string())?;
        Ok(json!({"run_id": run_id, "status": s.status}))
    }

    fn set_status(&self, a: &Value) -> ToolOut {
        let text = a.get("text").and_then(Value::as_str).ok_or("missing `text`")?;
        let p = self.s.engine.projects().set_status(&self.project, text).map_err(|e| format!("{e:#}"))?;
        Ok(json!({"status": p.status}))
    }

    fn send_to_agent(&self, run_id: &str, node_id: &str, text: &str) -> ToolOut {
        self.run(run_id)?;
        self.s.engine.send_message(run_id, node_id, text.to_string(), "Prime").map_err(|e| e.to_string())?;
        Ok(json!({"sent": true}))
    }
}

#[cfg(test)]
mod label_tests {
    use super::*;

    #[test]
    fn define_worker_and_label_worker_tools_document_labels() {
        let defs = tool_list(false);
        let find = |n: &str| defs.iter().find(|t| t["name"] == n).unwrap_or_else(|| panic!("tool {n}")).clone();
        assert!(find("define_role")["inputSchema"]["properties"].get("labels").is_none());
        assert_eq!(find("label_worker")["inputSchema"]["required"], json!(["role", "labels"]));
        assert!(find("label_worker")["inputSchema"]["properties"].get("worktree").is_some());
        assert!(find("create_worktree")["inputSchema"]["properties"].get("labels").is_some());
    }

    #[test]
    fn instance_ids() {
        assert_eq!(instance_id(None), "");
        assert_eq!(instance_id(Some("main")), "");
        assert_eq!(instance_id(Some(" ")), "");
        assert_eq!(instance_id(Some("coder/x")), "coder/x");
    }

    #[test]
    fn labels_must_be_an_array_of_strings() {
        assert_eq!(strict_string_list(&json!(["a", "b"])).unwrap(), ["a", "b"]);
        assert!(strict_string_list(&json!([])).unwrap().is_empty());
        for bad in [json!("ui"), json!(null), json!({"a": 1}), json!(["ok", 3]), json!([["x"]])] {
            assert!(strict_string_list(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn worktree_tools_are_listed() {
        let defs = tool_list(false);
        for n in ["create_worktree", "list_worktrees", "merge_worktree", "remove_worktree", "abandon_worktree"] {
            assert!(defs.iter().any(|t| t["name"] == n), "{n}");
        }
        let start = defs.iter().find(|t| t["name"] == "start_run").unwrap();
        assert!(start["inputSchema"]["properties"].get("worktree").is_some());
    }

    #[test]
    fn list_roles_shape_includes_labels() {
        let dir = std::env::temp_dir().join(format!("forge-mcp-labels-{}", rand::random::<u32>()));
        let store = forge_engine::projects::ProjectStore::open(&dir).unwrap();
        store.create("Demo", None, &dir, None).unwrap();
        let def = forge_engine::projects::WorkerDefaults { role: "r".into(), ..Default::default() };
        store.define_worker("demo", def, "coder").unwrap();
        let w = store.set_instance_labels("demo", "coder", "", &["ui".to_string(), "UI".to_string()]).unwrap();
        let p = store.get("demo").unwrap();
        let j = worker_json(&w, &p);
        assert!(j.get("labels").is_none());
        assert_eq!(j["workers"][0]["labels"], json!(["ui"]));
        assert_eq!(j["workers"][0]["worktree"], "main");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod prime_tools_tests {
    use super::*;
    use forge_engine::{Engine, EngineConfig};

    fn ctx(self_deploy: bool) -> (Ctx, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("forge-mcp-deploy-{}", rand::random::<u32>()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Engine::new(EngineConfig {
            data_dir: dir.join("data"),
            pipeline_dirs: vec![],
            component_dirs: vec![],
            claude_bin: None,
            max_parallel_agents: 1,
            max_parallel_tasks: 2,
            strip_api_key: true,
            default_workspace: dir.clone(),
        })
        .unwrap();
        engine.projects().create("Demo", None, &dir, None).unwrap();
        let opts = crate::ServerOptions { self_deploy, staging_dir: Some(dir.join("staging")), ..Default::default() };
        let chat = forge_engine::chat::ChatManager::new(engine.clone());
        let s = AppState::new(engine, crate::auth::Auth::new(&dir.join("data"), false, false), opts, chat);
        (Ctx { s, project: "demo".into() }, dir)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn embedded_deploy_pipeline_is_valid_in_a_project() {
        let (c, dir) = ctx(true);
        let v = c.s.engine.validate_in_project(Some("demo"), crate::deploy::DEPLOY_PIPELINE);
        assert!(v.error.is_none(), "{:?}", v.error);
        assert!(!v.diagnostics.iter().any(is_blocking), "{:?}", v.diagnostics);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_worker_starts_a_one_node_run_of_the_worker() {
        let (c, dir) = ctx(false);
        assert!(tool_list(false).iter().any(|t| t["name"] == "run_worker"));
        c.call("define_role", &json!({"name": "scout", "role": "r"})).await.unwrap();
        let out = c
            .call("run_worker", &json!({"role": "scout", "prompt": "look at {{ inputs.x }} please", "outputs": [{"name": "files", "type": "array"}]}))
            .await
            .unwrap();
        let run = c.s.engine.get_run(out["run_id"].as_str().unwrap()).unwrap();
        assert_eq!(out["role"], "scout");
        assert_eq!(run.project_id.as_deref(), Some("demo"));
        assert_eq!(run.origin, Some(forge_engine::RunOrigin::Prime));
        let node = &run.spec.body.nodes["turn"];
        assert_eq!(node.agent.as_ref().unwrap().worker.as_deref(), Some("scout"));
        // The prompt travels as an input (never parsed as a template) and the outputs are declared.
        assert_eq!(run.arguments["message"], "look at {{ inputs.x }} please");
        assert_eq!(node.outputs.len(), 1);
        assert!(run.spec.body.output_values.contains_key("files"));
        let _ = c.call("cancel_run", &json!({"run_id": run.id})).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn run_worker_accepts_builtin_type_names_and_rejects_other_unknown_workers() {
        let (c, dir) = ctx(false);
        let e = c.call("run_worker", &json!({"role": "nobody", "prompt": "x"})).await.unwrap_err();
        assert!(e.contains("not found") && e.contains("built-in"), "{e}");
        assert!(c.call("run_worker", &json!({"role": "coder", "prompt": "  "})).await.is_err());
        assert!(c.call("run_worker", &json!({"role": "coder"})).await.is_err());
        assert!(c.call("run_worker", &json!({"role": "coder", "prompt": "x", "worktree": "coder/none"})).await.is_err());
        assert!(c.call("run_worker", &json!({"role": "coder", "prompt": "x", "outputs": "files"})).await.is_err());
        let out = c.call("run_worker", &json!({"role": "coder", "prompt": "x"})).await.unwrap();
        assert_eq!(out["status"], "running");
        let _ = c.call("cancel_run", &json!({"run_id": out["run_id"]})).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn instance_labels_via_mcp() {
        let (c, dir) = ctx(false);
        let git = |args: &[&str]| {
            let o = std::process::Command::new("git").arg("-C").arg(&dir).args(args).output().expect("git");
            assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "T"]);
        git(&["config", "user.email", "t@example.com"]);
        std::fs::write(dir.join("a.txt"), "1\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-q", "-m", "first"]);

        // define_worker no longer takes labels.
        let e = c.call("define_role", &json!({"name": "coder", "role": "r", "labels": ["x"]})).await.unwrap_err();
        assert!(e.contains("label_worker"), "{e}");
        c.call("define_role", &json!({"name": "coder", "role": "r"})).await.unwrap();

        // The main instance, without a session.
        let r = c.call("label_worker", &json!({"role": "coder", "labels": [" ui ", "UI", "docs"]})).await.unwrap();
        assert_eq!(r["worktree"], "main");
        assert_eq!(r["labels"], json!(["ui", "docs"]));
        let r = c.call("label_worker", &json!({"role": "coder", "labels": ["m"], "worktree": "main"})).await.unwrap();
        assert_eq!(r["labels"], json!(["m"]));
        // Unknown worktree / worker, bad labels.
        let e = c.call("label_worker", &json!({"role": "coder", "labels": ["x"], "worktree": "coder/nope"})).await.unwrap_err();
        assert!(e.contains("not found"), "{e}");
        assert!(c.call("label_worker", &json!({"role": "nobody", "labels": []})).await.is_err());
        assert!(c.call("label_worker", &json!({"role": "coder", "labels": "ui"})).await.is_err());

        // create_worktree sets the new instance's labels; label_worker changes them.
        let w = c.call("create_worktree", &json!({"role": "coder", "name": "triggers", "labels": ["trigger system"]})).await.unwrap();
        assert_eq!(w["labels"], json!(["trigger system"]));
        let l = c.call("list_worktrees", &json!({})).await.unwrap();
        assert_eq!(l["worktrees"][0]["labels"], json!(["trigger system"]));
        let r = c.call("label_worker", &json!({"role": "coder", "labels": ["scheduler", "ui"], "worktree": "coder/triggers"})).await.unwrap();
        assert_eq!(r["labels"], json!(["scheduler", "ui"]));
        let ws = c.call("list_roles", &json!({})).await.unwrap();
        let mem = ws["roles"][0]["workers"].as_array().unwrap().clone();
        let by = |wt: &str| mem.iter().find(|m| m["worktree"] == wt).unwrap()["labels"].clone();
        assert_eq!(by("main"), json!(["m"]));
        assert_eq!(by("coder/triggers"), json!(["scheduler", "ui"]));
        // Invalid labels on create: nothing is created.
        let e = c.call("create_worktree", &json!({"role": "coder", "name": "bad", "labels": ["x".repeat(41)]})).await.unwrap_err();
        assert!(e.contains("longer"), "{e}");
        assert!(c.s.engine.projects().get("demo").unwrap().worktrees.get("coder/bad").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deploy_tool_is_only_listed_with_self_deploy() {
        assert!(!tool_list(false).iter().any(|t| t["name"] == "deploy_forge"));
        let on = tool_list(true);
        let t = on.iter().find(|t| t["name"] == "deploy_forge").expect("listed");
        assert!(t["inputSchema"]["properties"].get("ref").is_some() && t["inputSchema"]["properties"].get("force").is_some());
        for n in ["delete_role", "update_project"] {
            assert!(tool_list(false).iter().any(|t| t["name"] == n), "{n}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn deploy_forge_refused_without_self_deploy() {
        let (c, dir) = ctx(false);
        let e = c.call("deploy_forge", &json!({})).await.unwrap_err();
        assert!(e.contains("--self-deploy"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn deploy_forge_refuses_while_other_runs_are_active_and_bad_refs() {
        let (c, dir) = ctx(true);
        let e = c.call("deploy_forge", &json!({"ref": "--upload-pack=x"})).await.unwrap_err();
        assert!(e.contains("not a valid git ref"), "{e}");
        let yaml = "name: slow\nnodes:\n  wait:\n    task:\n      command: [\"powershell\", \"-NoProfile\", \"-Command\", \"Start-Sleep -Seconds 30\"]\n";
        let run = c
            .s
            .engine
            .start_run(StartRunRequest { yaml: Some(yaml.into()), project: Some("demo".into()), ..Default::default() })
            .unwrap();
        let e = c.call("deploy_forge", &json!({})).await.unwrap_err();
        assert!(e.contains("interrupt") && e.contains(&run.id) && e.contains("force"), "{e}");
        let _ = c.s.engine.cancel_run(&run.id, "test");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn event_tools_emit_and_list() {
        let (c, dir) = ctx(false);
        assert!(tool_list(false).iter().any(|t| t["name"] == "list_events") && tool_list(false).iter().any(|t| t["name"] == "emit_event"));
        let mut rx = c.s.engine.events().subscribe();
        let out = c.call("emit_event", &json!({"type": "deploy.done", "data": {"ok": true}, "targets": ["worker:coder@coder/x", {"worker": "tester"}]})).await.unwrap();
        let ev = &out["event"];
        assert_eq!(ev["type"], "deploy.done");
        assert_eq!(ev["actor"], json!({"kind": "agent", "name": "prime"}));
        assert_eq!(ev["source"], json!({"kind": "manual"}));
        assert_eq!(ev["targets"], json!([{"worker": "coder", "worktree": "coder/x"}, {"worker": "tester"}]));
        assert_eq!(rx.try_recv().unwrap().id, ev["id"].as_str().unwrap());
        c.call("emit_event", &json!({"type": "other.thing"})).await.unwrap();
        let listed = c.call("list_events", &json!({})).await.unwrap();
        assert_eq!(listed["events"].as_array().unwrap().len(), 2);
        let listed = c.call("list_events", &json!({"type_prefix": "deploy."})).await.unwrap();
        assert_eq!(listed["events"].as_array().unwrap().len(), 1);
        assert!(c.call("emit_event", &json!({"type": "Bad"})).await.unwrap_err().contains("invalid event type"));
        assert!(c.call("emit_event", &json!({"type": "a.b", "targets": ["nobody"]})).await.unwrap_err().contains("invalid `targets`"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn trigger_tools_crud() {
        let (c, dir) = ctx(false);
        for n in ["create_trigger", "update_trigger", "delete_trigger", "list_triggers", "fire_trigger", "trigger_history"] {
            assert!(tool_list(false).iter().any(|t| t["name"] == n), "{n}");
        }
        let out = c
            .call("create_trigger", &json!({"name": "Nightly", "source": {"kind": "schedule", "cron": "0 3 * * *", "timezone": "UTC"}, "target": {"kind": "prime", "message": "Nightly check: run the tests"}}))
            .await
            .unwrap();
        assert_eq!(out["trigger"]["id"], "nightly");
        assert_eq!(out["trigger"]["created_by"], "Prime");
        let listed = c.call("list_triggers", &json!({})).await.unwrap();
        assert_eq!(listed["triggers"].as_array().unwrap().len(), 1);
        assert!(listed["triggers"][0]["next_fire"].is_string(), "{listed}");
        let hook = c.call("create_trigger", &json!({"name": "Hook", "source": {"kind": "webhook"}, "target": {"kind": "prime", "message": "{{ body.msg }}"}})).await.unwrap();
        let secret = hook["trigger"]["source"]["secret"].as_str().unwrap();
        assert!(secret.len() >= 64 && hook["note"].as_str().unwrap().contains("/hooks/demo/hook"));
        let listed = c.call("list_triggers", &json!({})).await.unwrap();
        assert!(!listed.to_string().contains(secret), "list masks secrets");
        let upd = c.call("update_trigger", &json!({"id": "nightly", "enabled": false})).await.unwrap();
        assert_eq!(upd["trigger"]["enabled"], false);
        assert!(c.call("update_trigger", &json!({"enabled": false})).await.unwrap_err().contains("missing `id`"));
        assert!(c.call("create_trigger", &json!({"name": "Bad", "source": {"kind": "schedule", "cron": "x"}, "target": {"kind": "prime", "message": "m"}})).await.unwrap_err().contains("invalid cron"));
        let fired = c.call("fire_trigger", &json!({"id": "nightly", "payload": {"a": 1}})).await.unwrap();
        assert_eq!(fired["outcome"]["status"], "delivered");
        let hist = c.call("trigger_history", &json!({"id": "nightly"})).await.unwrap();
        assert_eq!(hist["history"].as_array().unwrap().len(), 1);
        assert_eq!(hist["history"][0]["source"]["kind"], "manual");
        assert_eq!(c.call("delete_trigger", &json!({"id": "nightly"})).await.unwrap()["deleted"], "nightly");
        assert!(c.call("delete_trigger", &json!({"id": "nightly"})).await.unwrap_err().contains("not found"));
        assert!(c.call("no_such_tool", &json!({})).await.unwrap_err().contains("unknown tool"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn delete_worker_rules() {
        let (c, dir) = ctx(false);
        let def = || WorkerDefaults { role: "r".into(), ..Default::default() };
        c.s.engine.projects().define_worker("demo", def(), "tester").unwrap();
        let out = c.call("delete_role", &json!({"name": "tester"})).await.unwrap();
        assert_eq!(out["deleted"], "tester");
        assert!(c.call("delete_role", &json!({"name": "tester"})).await.unwrap_err().contains("not found"));
        assert!(c.call("delete_role", &json!({})).await.is_err());
        // busy workers can't be deleted
        c.s.engine.projects().define_worker("demo", def(), "coder").unwrap();
        c.s.engine.projects().set_worker_busy("demo", "coder", "", true);
        assert!(c.call("delete_role", &json!({"name": "coder"})).await.unwrap_err().contains("busy"));
        c.s.engine.projects().set_worker_busy("demo", "coder", "", false);
        assert!(c.call("delete_role", &json!({"name": "coder"})).await.is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn set_review_policy_sets_each_scope() {
        let (c, dir) = ctx(false);
        let out = c.call("set_review_policy", &json!({"scope": "project", "policy": "until_waived"})).await.unwrap();
        assert_eq!(out["policy"], "until_waived");
        assert_eq!(c.s.engine.projects().get("demo").unwrap().human_review, Some(forge_engine::types::review::ReviewPolicy::UntilWaived));
        c.call("update_project", &json!({"human_review": "inherit"})).await.unwrap();
        assert_eq!(c.s.engine.projects().get("demo").unwrap().human_review, None);
        assert!(c.call("set_review_policy", &json!({"scope": "project", "policy": "sometimes"})).await.unwrap_err().contains("unknown human review policy"));
        assert!(c.call("set_review_policy", &json!({"scope": "run", "policy": "never"})).await.unwrap_err().contains("`id`"));
        assert!(c.call("set_review_policy", &json!({"scope": "run", "id": "nope", "policy": "never"})).await.is_err());
        assert!(c.call("set_review_policy", &json!({"scope": "backlog", "id": "nope", "policy": "never"})).await.unwrap_err().contains("not found"));
        assert!(c.call("set_review_policy", &json!({"scope": "galaxy", "policy": "never"})).await.unwrap_err().contains("unknown scope"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn update_project_validates_like_patch() {
        let (c, dir) = ctx(false);
        let out = c
            .call("update_project", &json!({"prime_model": "opus", "description": "A demo", "worktree_env": {"PORT": "{{ worktree.slug }}"}}))
            .await
            .unwrap();
        assert_eq!(out["prime_model"], "opus");
        let p = c.s.engine.projects().get("demo").unwrap();
        assert_eq!(p.prime.model.as_deref(), Some("opus"));
        assert_eq!(p.description.as_deref(), Some("A demo"));
        assert_eq!(p.worktree_env.get("PORT").map(String::as_str), Some("{{ worktree.slug }}"));
        // absent fields are kept; empty model = default, {} clears the env
        c.call("update_project", &json!({"prime_model": "", "worktree_env": {}})).await.unwrap();
        let p = c.s.engine.projects().get("demo").unwrap();
        assert!(p.prime.model.is_none() && p.worktree_env.is_empty());
        assert_eq!(p.description.as_deref(), Some("A demo"));
        // validation
        assert!(c.call("update_project", &json!({})).await.is_err());
        assert!(c.call("update_project", &json!({"worktree_env": {"BAD NAME": "x"}})).await.is_err());
        assert!(c.call("update_project", &json!({"worktree_env": {"A": 1}})).await.is_err());
        // worktree_cleanup: validated, replaces the list, reported with the implicit default
        assert!(c.call("update_project", &json!({"worktree_cleanup": ["no-slug"]})).await.is_err());
        assert!(c.call("update_project", &json!({"worktree_cleanup": [1]})).await.is_err());
        let tpl = format!("{}/c-{{{{ worktree.slug }}}}", std::env::temp_dir().display()).replace('\\', "/");
        let out = c.call("update_project", &json!({"worktree_cleanup": [tpl.clone()]})).await.unwrap();
        assert_eq!(out["worktree_cleanup"], json!([tpl]));
        let out = c.call("update_project", &json!({"worktree_cleanup": []})).await.unwrap();
        assert_eq!(out["worktree_cleanup"], json!([]));
        assert!(c.call("update_project", &json!({"prime_model": 3})).await.is_err());
        // worktree_seed: same validation as REST, replaces the list, [] = off
        let base = std::env::temp_dir().display().to_string().replace('\\', "/");
        assert!(c.call("update_project", &json!({"worktree_seed": "x"})).await.is_err());
        assert!(c.call("update_project", &json!({"worktree_seed": [{"from": 1}]})).await.is_err());
        assert!(c.call("update_project", &json!({"worktree_seed": [{"from": "relative/dir"}]})).await.is_err());
        // an empty `to` needs a CARGO_TARGET_DIR template in worktree_env
        assert!(c.call("update_project", &json!({"worktree_seed": [{"from": format!("{base}/tpl")}]})).await.is_err());
        let to = format!("{base}/s-{{{{ worktree.slug }}}}");
        let out = c.call("update_project", &json!({"worktree_seed": [{"from": format!("{base}/tpl"), "to": to}]})).await.unwrap();
        assert_eq!(out["worktree_seed"], json!([{"from": format!("{base}/tpl"), "to": to}]));
        assert_eq!(c.s.engine.projects().get("demo").unwrap().worktree_seed.len(), 1);
        let out = c.call("update_project", &json!({"worktree_seed": []})).await.unwrap();
        assert_eq!(out["worktree_seed"], json!([]));
        assert!(c.s.engine.projects().get("demo").unwrap().worktree_seed.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
