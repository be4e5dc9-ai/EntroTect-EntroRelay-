use super::*;
impl Library {
    fn view(&self, db: &Catalog, s: &Settings, p: &Value) -> Result<Value> {
        let kind = field(p, "kind")?;
        let project = text(&p["project"]);
        let mut views = vec![];
        let mut natives = vec![];
        let mut scanned = Vec::new();
        for h in Harness::ALL {
            let list = discover::scan(s, h, project, kind);
            for row in &list {
                if row.error.is_empty() {
                    natives.push(json!({"harness":h,"name":row.name,"source":row.origin,"disabled":row.disabled,"description":row.desc}));
                }
            }
            scanned.push((h, list));
        }
        let states = self.state.lock().unwrap().clone();
        for e in db.entries.iter().filter(|e| e.kind == kind) {
            let config = if kind == "mcp" {
                unseal(&e.secret)?
            } else {
                Value::Null
            };
            let mut cells = json!({});
            let mut updates = Vec::new();
            for (h, list) in &scanned {
                let native = list.iter().rev().find(|r| r.same_name(e) && !r.disabled);
                let mut cell = json!({"enabled":e.active(*h,project),"override":e.overrides.get(&key(project,*h)),"default":e.enabled.contains(h),
                "available":launch::compatible(kind,&e.name,text(&config["transport"]),*h),"native":native.is_some(),"state":states.get(&key(project,*h))});
                if let Some(row) = native.filter(|row| row.hash != e.hash && e.active(*h, project))
                {
                    let delta = if kind == "skill" {
                        skills::changes(&e.directory(&self.root)?, &row.path).unwrap_or_default()
                    } else {
                        mcp::changes(&config, &row.config)
                    };
                    cell["conflict"] = json!({"source":row.origin,"description":row.desc,"choice":e.choice(*h,project,row),"version":e.version(row),"config":mcp::masked(&row.config),"changes":delta});
                }
                cells[h.id()] = cell;
                for r in list {
                    if let Some(old) = e.sources.get(&r.source()) {
                        if old != &r.hash && !updates.contains(h) {
                            updates.push(*h)
                        }
                    }
                }
            }
            let mut missing = false;
            for src in e.sources.keys().filter(|k| !k.starts_with("github:")) {
                let path = src.split('#').next().unwrap_or_default();
                let dir = Path::new(path);
                if !dir.is_absolute() {
                    continue;
                }
                if !dir.exists() {
                    missing = true;
                    continue;
                }
                if kind == "mcp"
                    && !scanned
                        .iter()
                        .any(|(_, items)| items.iter().any(|row| row.source() == *src))
                {
                    // A project's original config may not be in this view's scan.
                    missing |= !discover::read(dir)
                        .is_ok_and(|list| list.iter().any(|row| row.source() == *src));
                }
                if kind == "skill" && dir.is_dir() {
                    missing |= !dir.join("SKILL.md").is_file();
                }
            }
            views.push(json!({"id":e.id,"name":e.name,"description":e.desc,"sources":e.sources.keys().collect::<Vec<_>>(),
            "cells":cells,"updates":updates,"missing":missing,"config":mcp::masked(&config)}));
        }
        Ok(json!({"entries":views,"native":natives,"revision":db.rev,"repos":db.repos}))
    }
    fn update(&self, p: &Value, s: &Settings) -> Result<Value> {
        let revision = p["revision"].as_u64().context("Missing revision")?;
        self.change(revision, |db| {
            let action = field(p, "op")?;
            if action == "repo" {
                let repo = skills::repo_name(field(p, "repo")?)?;
                db.repos.retain(|r| r != &repo);
                if p["remove"] != true {
                    db.repos.push(repo)
                }
                return Ok(json!(true));
            }
            let id = field(p, "id")?;
            let idx = db
                .entries
                .iter()
                .position(|e| e.id == id)
                .context("Unknown extension")?;
            if action == "delete" {
                db.entries.remove(idx);
                return Ok(json!(true));
            }
            let e = &mut db.entries[idx];
            let h = Harness::parse(&p["harness"])?;
            let project = text(&p["project"]);
            let k = key(project, h);
            if action == "choice" {
                let native = discover::scan(s, h, project, &e.kind)
                    .into_iter()
                    .rev()
                    .find(|r| r.same_name(e) && !r.disabled)
                    .context("Source unavailable")?;
                let version = e.version(&native);
                ensure!(
                    p["version"] == version,
                    "Configuration changed. Refresh and try again."
                );
                e.choices.insert(
                    k,
                    Choice {
                        version,
                        native: p["native"].as_bool().context("Select source")?,
                    },
                );
            } else if project.is_empty() {
                e.enabled.retain(|v| *v != h);
                if p["enabled"] == true {
                    e.enabled.push(h);
                }
            } else if let Some(v) = p["enabled"].as_bool() {
                e.overrides.insert(k, v);
            } else {
                e.overrides.remove(&k);
            }
            Ok(json!(true))
        })
    }
    fn preview(
        &self,
        s: &Settings,
        db: &Catalog,
        p: &Value,
        staging: &Path,
    ) -> Result<Vec<Candidate>> {
        let kind = field(p, "kind")?;
        let source = text(&p["source"]);
        if source == "native" {
            let mut out = vec![];
            for h in Harness::ALL {
                if nonempty(&p["harness"]).is_some_and(|v| v != h.id()) {
                    continue;
                }
                out.extend(discover::scan(s, h, text(&p["project"]), kind));
            }
            return Ok(out);
        }
        if kind == "mcp" {
            let mut value = mcp::parse(field(p, "body")?)?;
            if let Some(id) = nonempty(&p["edit"]) {
                let entry = db
                    .entries
                    .iter()
                    .find(|e| e.id == id && e.kind == "mcp")
                    .context("Unknown extension")?;
                let original = unseal(&entry.secret)?;
                ensure!(
                    value["command"] == original["command"]
                        || !value.to_string().contains("••••••"),
                    "Re-enter private values after changing the executable"
                );
                if value["oauth"] == "••••••" {
                    value["oauth"] = original["oauth"].clone();
                }
                if value["url"] == mcp::masked(&original)["url"] && original["url"].is_string() {
                    value["url"] = original["url"].clone();
                }
                ensure!(
                    value["url"] == original["url"] || !value.to_string().contains("••••••"),
                    "Re-enter private values after changing the endpoint"
                );
                for k in ["env", "headers"] {
                    if let Some(m) = value.get_mut(k).and_then(Value::as_object_mut) {
                        for (field, v) in m {
                            if *v == "••••••" {
                                *v = original[k][&*field].clone();
                            }
                        }
                    }
                }
                if let Some(args) = value.get_mut("args").and_then(Value::as_array_mut) {
                    for (i, v) in args.iter_mut().enumerate() {
                        if *v == "••••••" {
                            *v = original["args"][i].clone()
                        }
                    }
                }
            }
            ensure!(
                !value.to_string().contains("••••••"),
                "Missing private value"
            );
            return Ok(mcp::candidates(&value, text(&p["name"]), ""));
        }
        if source == "local" {
            let path = PathBuf::from(field(p, "path")?);
            ensure!(path.is_absolute(), "Choose an absolute path");
            if path.is_file() {
                ensure!(
                    fs::metadata(&path)?.len() <= 48 * 1024 * 1024,
                    "ZIP too large"
                );
                return skills::archive(staging, fs::read(&path)?, file_path(&path));
            }
            return skills::folders(&path, 5)
                .iter()
                .map(|src| Candidate::skill(staging, Some(src), None, file_path(src).into()))
                .collect();
        }
        let edit = db
            .entries
            .iter()
            .find(|e| e.id == p["edit"] && e.kind == "skill")
            .map(|e| e.directory(&self.root))
            .transpose()?;
        Ok(vec![Candidate::skill(
            staging,
            edit.as_deref(),
            Some(field(p, "body")?),
            "".into(),
        )?])
    }
    pub(in crate::engine) async fn action(&self, s: Settings, p: &Value) -> Result<Value> {
        let db = self.load()?;
        match field(p, "op")? {
            "list" => self.view(&db, &s, p),
            "retry" => Ok(json!(true)),
            "discard" => {
                let mut pending = self.pending.lock().unwrap();
                for token in rows(&p["tokens"]).iter().filter_map(nonempty) {
                    pending.remove(token);
                }
                Ok(json!(true))
            }
            "preview" => {
                let tmp = Arc::new(
                    tempfile::Builder::new()
                        .prefix("entrotect-preview-")
                        .tempdir()?,
                );
                let mut items = if p["source"] == "github" {
                    let mut matches =
                        skills::repository(tmp.path().to_owned(), field(p, "repo")?).await?;
                    if let Some(wanted) = nonempty(&p["skill"]) {
                        if matches.iter().any(|v| v.name == wanted) {
                            matches.retain(|v| v.name == wanted);
                        }
                    }
                    matches
                } else {
                    self.preview(&s, &db, p, tmp.path())?
                };
                for item in &mut items {
                    if item.path.starts_with(tmp.path()) {
                        item.staging = Some(tmp.clone());
                    }
                }
                self.stage(&db, items, text(&p["edit"]))
            }
            "commit" => self.commit(p),
            "delete" | "toggle" | "choice" | "repo" => self.update(p, &s),
            "search" => skills::search(field(p, "query")?).await,
            "read" | "test" => {
                let e = db
                    .entries
                    .iter()
                    .find(|v| v.id == p["id"])
                    .context("Unknown extension")?;
                if e.kind == "skill" {
                    let path = e.directory(&self.root)?;
                    return Ok(
                        json!({"body":fs::read_to_string(path.join("SKILL.md"))?,"files":skills::inspect(&path)?.2}),
                    );
                }
                if p["op"] == "test" {
                    probe::test(unseal(&e.secret)?).await
                } else {
                    Ok(json!({"config":mcp::masked(&unseal(&e.secret)?)}))
                }
            }
            _ => bail!("Unsupported action"),
        }
    }
}
impl Engine {
    pub(in crate::engine) async fn extension_action(self: &Arc<Self>, p: Value) -> Result<Value> {
        let settings = self.runtime().preferences();
        let lib = self.runtime().extensions.clone();
        let change = matches!(
            text(&p["op"]),
            "commit" | "delete" | "toggle" | "choice" | "retry"
        );
        let result = if p["op"] == "test" || p["op"] == "search" || p["source"] == "github" {
            lib.action(settings, &p).await?
        } else {
            let handle = tokio::runtime::Handle::current();
            tokio::task::spawn_blocking(move || handle.block_on(lib.action(settings, &p))).await??
        };
        if change {
            let revision = self.runtime().extensions.load()?.rev;
            self.catalog.lock().unwrap().clear();
            let engine = self.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                if engine
                    .runtime()
                    .extensions
                    .load()
                    .is_ok_and(|db| db.rev == revision)
                {
                    engine.refresh_extensions().await;
                }
            });
        }
        Ok(result)
    }
    async fn refresh_extensions(self: &Arc<Self>) {
        // Parked SDKs have no active turn and may still host old MCP processes.
        let _ = self.drain_standby().await;
        let current = self
            .residents
            .lock()
            .await
            .iter()
            .map(|(id, r)| (id.clone(), r.clone()))
            .collect::<Vec<_>>();
        let mut tasks = tokio::task::JoinSet::new();
        for (id, r) in current {
            let engine = self.clone();
            tasks.spawn(async move {
                engine.refresh_one(id, r).await;
            });
        }
        while tasks.join_next().await.is_some() {}
    }
    async fn refresh_one(self: &Arc<Self>, id: String, r: Arc<super::super::Resident>) {
        let workspace = text(&r.chat["workspace"]);
        let lib = &self.runtime().extensions;
        let state_key = key(workspace, r.engine);
        let next = lib.effective(&self.runtime().preferences(), r.engine, workspace);
        if !r.cancel.is_cancelled() && next.as_ref().is_ok_and(|v| r.key[4] == v.stamp) {
            lib.state.lock().unwrap().remove(&state_key);
            return;
        }
        let work = {
            let state = self.operations.lock().unwrap();
            if state.closing {
                return;
            }
            match state.work.get(&id) {
                Some(super::super::Work::Turn(t)) => Some(t.done.subscribe()),
                _ => None,
            }
        };
        if let Some(mut work) = work {
            lib.state
                .lock()
                .unwrap()
                .insert(state_key.clone(), "pending".into());
            if !*work.borrow() {
                let _ = work.changed().await;
            }
        }
        let Ok(_guard) = self.reservation(&id, super::super::Work::Edit) else {
            return;
        };
        if !self
            .residents
            .lock()
            .await
            .get(&id)
            .is_some_and(|v| Arc::ptr_eq(v, &r))
        {
            return;
        }
        let mut chat = r.chat.clone();
        if let Ok(latest) = self.store().get(&id) {
            if latest["harness"] != r.engine.id() {
                return;
            }
            chat = latest;
        }
        let result = self.resident(&chat, r.engine, true).await;
        if result.is_err() {
            // Keep the inactive slot as the retry target, never reuse a stale connection.
            r.cancel.cancel();
            if let Some(conn) = r.connection.get() {
                let _ = conn.rpc.close().await;
            }
            self.residents.lock().await.entry(id).or_insert(r);
        }
        lib.state.lock().unwrap().insert(
            state_key,
            if result.is_ok() {
                "refreshed"
            } else {
                "failed"
            }
            .into(),
        );
    }
}
