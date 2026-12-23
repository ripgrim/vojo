use crate::{
    files,
    kiln::{BuildError, Kiln},
    native::{Bridge, hash},
    reconcile,
};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    time::{Duration, Instant},
};
pub trait Native {
    fn call(&mut self, method: &str, args: Value) -> Result<Value>;
    fn compatibility(&self) -> Value {
        Value::Null
    }
}
impl Native for Bridge {
    fn compatibility(&self) -> Value {
        self.compatibility.clone()
    }
    fn call(&mut self, method: &str, args: Value) -> Result<Value> {
        Bridge::call(self, method, args)
    }
}
pub struct Engine {
    kiln: Option<Kiln>,
    pub root: PathBuf,
    pub bridge: Option<Box<dyn Native>>,
    pub pid: Option<u32>,
    pub watching: bool,
    base: BTreeMap<String, Value>,
    tokens: VecDeque<(String, Value)>,
    preview: Option<String>,
    stable: Option<String>,
    settled: Option<String>,
    pub last_error: Option<String>,
    output_error: Option<String>,
    delivered: u64,
    fallback: u64,
    retry_output: Option<Instant>,
    announced: BTreeSet<String>,
    undo: BTreeMap<String, (Value, String)>,
    sourcemap_at: Option<Instant>,
    sourcemap_off: bool,
}

pub fn string<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .ok_or_else(|| anyhow::anyhow!("{k} must be a string"))
}
fn id(v: &str) -> Result<()> {
    ensure!(
        v.bytes().all(|b| b.is_ascii_digit()) && v.parse::<u64>().is_ok_and(|n| n > 0),
        "Instance ID must be a nonzero decimal string"
    );
    Ok(())
}
impl Engine {
    pub fn new(root: PathBuf) -> Result<Self> {
        let file = root.join(".vojo/baseline.json");
        let base: BTreeMap<String, Value> = if file.exists() {
            serde_json::from_str(
                &files::read(&root, ".vojo/baseline.json", 128 * files::MAX_SOURCE)?.unwrap(),
            )?
        } else {
            BTreeMap::new()
        };
        for (path, record) in &base {
            files::native_path(path)?;
            ensure!(
                record["path"] == *path,
                "Baseline key and record path disagree"
            );
            files::source(string(record, "source")?)?;
            ensure!(
                ["Script", "LocalScript", "ModuleScript"].contains(&string(record, "class_name")?),
                "Invalid baseline script class"
            );
        }
        Ok(Self {
            kiln: Kiln::open(&root)?,
            root,
            bridge: None,
            pid: None,
            watching: false,
            base,
            tokens: VecDeque::new(),
            preview: None,
            stable: None,
            settled: None,
            last_error: None,
            output_error: None,
            delivered: 0,
            fallback: 0,
            retry_output: None,
            announced: BTreeSet::new(),
            undo: BTreeMap::new(),
            sourcemap_at: None,
            sourcemap_off: false,
        })
    }
    fn call(&mut self, m: &str, a: Value) -> Result<Value> {
        self.bridge
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("Connect to an explicit Studio PID first"))?
            .call(m, a)
    }
    pub fn event(&mut self, level: &str, text: &str) {
        let mut message = format!("[Vojo] {text}")
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>();
        while message.len() > 2000 {
            message.pop();
        }
        if self.retry_output.is_some_and(|t| Instant::now() < t) {
            self.fallback += 1;
            eprintln!("{message}");
            return;
        }
        match self.call("output", json!([level, message])) {
            Ok(_) => {
                self.delivered += 1;
                self.output_error = None;
                self.retry_output = None;
            }
            Err(e) => {
                self.fallback += 1;
                self.output_error = Some(e.to_string());
                self.retry_output = Some(Instant::now() + Duration::from_secs(30));
                eprintln!("{message} (Studio Output unavailable: {e})");
            }
        }
    }
    fn snapshot(&mut self) -> Result<Value> {
        let v = self.call("snapshot", json!([]))?;
        ensure!(v["scripts"].is_array(), "Malformed Studio snapshot");
        for r in v["scripts"].as_array().unwrap() {
            files::native_path(string(r, "path")?)?;
            files::source(string(r, "source")?)?;
        }
        Ok(v)
    }
    fn current_plan(&mut self) -> Result<Value> {
        let local = if let Some(kiln) = &mut self.kiln {
            kiln.snapshot()?.to_vec()
        } else {
            files::scan(&self.root)?
        };
        let remote = self.snapshot()?;
        let mut plan = reconcile::plan(
            &self.base,
            &local,
            remote["scripts"].as_array().unwrap(),
            self.kiln.is_some(),
        );
        plan["context"] = remote["context"].clone();
        plan["plan_id"] = json!(hash(plan.to_string()));
        Ok(plan)
    }
    fn persist(&self) -> Result<()> {
        self.save_baseline(&self.base)
    }
    fn save_baseline(&self, baseline: &BTreeMap<String, Value>) -> Result<()> {
        files::json_write(&self.root, ".vojo/baseline.json", &json!(baseline))
    }
    fn read(&mut self, script_id: &str) -> Result<Value> {
        id(script_id)?;
        let inventory = self.call("list", json!([]))?;
        let mut r = self.call("read", json!([script_id, inventory["context"]]))?;
        r["context"] = inventory["context"].clone();
        r["sha256"] = json!(hash(string(&r, "source")?));
        Ok(r)
    }
    fn apply_source(&mut self, before: &Value, source: &str, context: &Value) -> Result<Value> {
        files::source(source)?;
        let result = self.call(
            "apply",
            json!([
                before["id"],
                context,
                before["name"],
                before["source"],
                source,
                before["path"],
                before["class_name"]
            ]),
        )?;
        ensure!(
            result["source"] == source,
            "Studio readback differs from requested source"
        );
        Ok(result)
    }
    fn fresh_action(&mut self, item: &Value) -> Result<Value> {
        let plan = self.current_plan()?;
        let found = plan["actions"]
            .as_array()
            .unwrap()
            .iter()
            .chain(plan["conflicts"].as_array().unwrap())
            .find(|r| r["path"] == item["path"]);
        ensure!(
            found == Some(item),
            "Sources changed since review; preview again"
        );
        Ok(plan["context"].clone())
    }
    fn execute(&mut self, item: &Value, selected: Option<&str>) -> Result<Value> {
        let context = self.fresh_action(item)?;
        let path = string(item, "path")?;
        let l = &item["local"];
        let r = &item["remote"];
        if item["kind"] == "forget" {
            self.base.remove(path);
            self.persist()?;
            return Ok(json!({"path":path,"kind":"forget"}));
        }
        let chosen = if let Some(s) = selected {
            s
        } else if item["kind"] == "pull" || item["kind"] == "create_local" {
            string(r, "source")?
        } else {
            string(l, "source")?
        };
        ensure!(
            self.kiln.is_none() || l["source"] == chosen,
            "Kiln output is read-only"
        );
        let class = if !l.is_null() {
            string(l, "class_name")?
        } else {
            string(r, "class_name")?
        };
        let file = if !l.is_null() {
            string(l, "file")?.to_owned()
        } else {
            let snapshot = self.snapshot()?;
            let container = snapshot["scripts"].as_array().unwrap().iter().any(|s| {
                s["path"]
                    .as_str()
                    .is_some_and(|p| p.starts_with(&format!("{path}/")))
            });
            files::local_file(&self.root, path, class, container)?
        };
        let backup = if item["kind"] != "adopt" {
            Some(files::backup(
                &self.root,
                &json!({"operation":"sync","before":item,"source":chosen,"file":file}),
            )?)
        } else {
            None
        };
        let mut remote = r.clone();
        if r.is_null() {
            remote = self.call("create", json!([context, path, class, chosen]))?;
        } else if r["source"] != chosen {
            self.apply_source(r, chosen, &context)?;
            remote["source"] = json!(chosen);
        }
        // Hold exclusive access while checking and replacing the local contents.
        if l.is_null() || l["source"] != chosen {
            files::cas(&self.root, &file, l["source"].as_str(), chosen)?;
        }
        let check = self.snapshot()?;
        ensure!(
            check["scripts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["path"] == path
                    && s["id"] == remote["id"]
                    && s["source"] == chosen
                    && s["class_name"] == class),
            "Studio changed before baseline commit"
        );
        let unchanged = match &mut self.kiln {
            Some(kiln) => kiln.snapshot()?.contains(l),
            None => files::read(&self.root, &file, files::MAX_SOURCE)?.as_deref() == Some(chosen),
        };
        ensure!(unchanged, "Local file changed before baseline commit");
        self.base.insert(
            path.to_owned(),
            json!({"path":path,"class_name":class,"source":chosen}),
        );
        self.persist()?;
        if item["kind"] != "adopt" {
            self.event(
                "info",
                &format!("{} {path}", item["kind"].as_str().unwrap_or("resolved")),
            );
        }
        Ok(json!({"path":path,"kind":item["kind"],"backup":backup}))
    }
    // An empty project can import a whole reviewed snapshot without changing
    // Studio. Verify both sides together before committing a single baseline.
    fn import_snapshot(&mut self, plan: &Value) -> Result<Vec<Value>> {
        let actions = plan["actions"].as_array().unwrap();
        let mut parents = BTreeSet::new();
        for item in actions {
            let path = string(item, "path")?;
            for (i, _) in path.match_indices('/') {
                parents.insert(&path[..i]);
            }
        }
        let mut results = Vec::with_capacity(actions.len());
        for item in actions {
            let path = string(item, "path")?;
            let remote = &item["remote"];
            let source = string(remote, "source")?;
            let file = files::local_file(
                &self.root,
                path,
                string(remote, "class_name")?,
                parents.contains(path),
            )?;
            let backup = files::backup(
                &self.root,
                &json!({"operation":"sync","before":item,"source":source,"file":file}),
            )?;
            // Never replace a file that appeared after the preview.
            files::cas(&self.root, &file, None, source)?;
            results.push(json!({"path":path,"kind":"create_local","backup":backup}));
        }

        // Plans are sorted by canonical script path. An adopt proves local
        // class and source match. Also check Studio identities and context.
        let verified = self.current_plan()?;
        let after = verified["actions"].as_array().unwrap();
        ensure!(
            verified["context"] == plan["context"]
                && verified["conflicts"].as_array().unwrap().is_empty()
                && after.len() == actions.len()
                && after
                    .iter()
                    .zip(actions)
                    .all(|(now, original)| now["kind"] == "adopt"
                        && now["remote"] == original["remote"]),
            "Sources changed during import. Review the files and preview again."
        );
        let mut baseline = BTreeMap::new();
        for item in after {
            let local = &item["local"];
            let path = string(local, "path")?;
            baseline.insert(
                path.to_owned(),
                json!({
                    "path":path,"class_name":local["class_name"],"source":local["source"]
                }),
            );
        }
        self.save_baseline(&baseline)?;
        self.base = baseline;
        self.event("info", &format!("Imported {} scripts", results.len()));
        Ok(results)
    }
    fn apply_plan(&mut self, plan: Value) -> Result<Value> {
        let mut results = Vec::new();
        let mut errors = Vec::new();
        let actions = plan["actions"].as_array().unwrap();
        if self.kiln.is_none()
            && self.base.is_empty()
            && actions.len() > 1
            && plan["conflicts"].as_array().unwrap().is_empty()
            && actions.iter().all(|item| item["kind"] == "create_local")
        {
            match self.import_snapshot(&plan) {
                Ok(imported) => results = imported,
                Err(e) => {
                    self.watching = false;
                    self.last_error = Some(e.to_string());
                    return Err(e);
                }
            }
        } else {
            for item in actions {
                if item["kind"] == "adopt"
                    && item["base"]["source"] == item["local"]["source"]
                    && item["base"]["class_name"] == item["local"]["class_name"]
                {
                    continue;
                }
                match self.execute(item, None) {
                    Ok(v) => results.push(v),
                    Err(e) if e.is::<BuildError>() => return Err(e),
                    Err(e) => {
                        errors.push(json!({"path":item["path"],"error":e.to_string()}));
                        self.event("error", &format!("Sync failed for {}: {e}", item["path"]));
                    }
                }
            }
        }
        let conflicts = &plan["conflicts"];
        files::json_write(&self.root, ".vojo/conflicts.json", conflicts)?;
        let ids: BTreeSet<String> = conflicts
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["conflict_id"].as_str().unwrap().to_owned())
            .collect();
        for c in conflicts.as_array().unwrap() {
            if !self.announced.contains(c["conflict_id"].as_str().unwrap()) {
                self.event("warning", &format!("Conflict {}: {}", c["path"], c["kind"]));
            }
        }
        self.announced = ids;
        if !errors.is_empty() {
            self.watching = false;
            self.last_error = Some(json!(errors).to_string());
        }
        Ok(
            json!({"results":results,"conflicts":conflicts,"errors":errors,"watching":self.watching}),
        )
    }
    pub fn tick(&mut self) {
        if !self.watching {
            return;
        }
        let result = (|| -> Result<()> {
            let plan = self.current_plan()?;
            if self.kiln.is_some() && self.last_error.take().is_some() {
                self.event("info", "Kiln build recovered");
            }
            let key = string(&plan, "plan_id")?.to_owned();
            if self.stable.as_deref() == Some(&key) && self.settled.as_deref() != Some(&key) {
                self.apply_plan(plan)?;
                self.settled = Some(key.clone());
            }
            self.stable = Some(key);
            Ok(())
        })();
        if let Err(e) = result {
            if e.is::<BuildError>() {
                self.stable = None;
                let message = e.to_string();
                if self.last_error.as_ref() != Some(&message) {
                    self.event("error", &message);
                    self.last_error = Some(message);
                }
                return;
            }
            self.watching = false;
            self.last_error = Some(e.to_string());
            self.event("error", &format!("Sync stopped: {e}"));
            return;
        }
        self.refresh_sourcemap();
    }
    /// Keep `sourcemap.json` current for editor autocomplete. Best effort: a
    /// failure here never stops sync.
    fn refresh_sourcemap(&mut self) {
        // Kiln projects map their own sources (`sourcemap = true` in kiln.toml).
        if self.sourcemap_off
            || self.kiln.is_some()
            || self
                .sourcemap_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        self.sourcemap_at = Some(Instant::now());
        let Ok(tree) = self.call("instances", json!([])) else {
            return;
        };
        let Some(rows) = tree["instances"].as_array() else {
            return;
        };
        let map = crate::sourcemap::build(&self.root, rows);
        if let Err(e) = crate::sourcemap::write(&self.root, &map)
            && e.to_string().contains("not written by Vojo")
        {
            self.sourcemap_off = true;
            self.event(
                "info",
                "sourcemap.json comes from another tool, so Vojo leaves it alone",
            );
        }
    }
    fn remember(&mut self, mut r: Value) -> Result<Value> {
        ensure!(
            r["properties"].is_object() && r["context"].is_string(),
            "Incomplete native property result"
        );
        let token = hash(r.to_string());
        self.tokens.retain(|(t, _)| *t != token);
        self.tokens.push_back((token.clone(), r.clone()));
        while self.tokens.len() > 128 {
            self.tokens.pop_front();
        }
        r["sha256"] = json!(token);
        Ok(r)
    }
    fn reviewed(&mut self, id: &str, token: &str) -> Result<Value> {
        let r = self
            .tokens
            .iter()
            .find(|(t, r)| t == token && r["id"] == id)
            .map(|(_, r)| r.clone())
            .ok_or_else(|| {
                anyhow::anyhow!("Read the properties again; review token is missing or expired")
            })?;
        let names: Vec<_> = r["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let current = self.call("properties", json!([id, r["context"], names]))?;
        ensure!(
            current == r,
            "Studio properties or hierarchy changed since review"
        );
        Ok(r)
    }
    fn entry(&mut self, id: &str) -> Result<(Value, Value)> {
        crate::engine::id(id)?;
        let inventory = self.call("instances", json!([]))?;
        let entries: Vec<_> = inventory["instances"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("Invalid instance inventory"))?
            .iter()
            .filter(|r| r["id"] == id)
            .collect();
        ensure!(entries.len() == 1, "Instance missing or ambiguous");
        Ok((entries[0].clone(), inventory["context"].clone()))
    }
    pub fn dispatch(&mut self, method: &str, a: Value) -> Result<Value> {
        match method {
            "studio_processes" => Ok(crate::native::processes()),
            "studio_disconnect" => {
                self.watching = false;
                self.event("info", "Disconnected");
                self.bridge = None;
                self.pid = None;
                self.tokens.clear();
                self.preview = None;
                self.undo.clear();
                Ok(json!({"connected":false}))
            }
            "sync_status" => Ok(
                json!({"root":self.root,"pid":self.pid,"compatibility":self.bridge.as_ref().map(|b|b.compatibility()),"connected":self.bridge.is_some(),"watching":self.watching,"last_error":self.last_error,"conflict_count":self.announced.len(),"output":{"enabled":self.bridge.is_some(),"delivered":self.delivered,"fallback_events":self.fallback,"last_error":self.output_error}}),
            ),
            "studio_list_scripts" => self.call("list", json!([])),
            "studio_read_script" => self.read(string(&a, "script_id")?),
            "studio_write_script" => {
                let script_id = string(&a, "script_id")?;
                let before = self.read(script_id)?;
                ensure!(
                    before["sha256"] == a["expected_sha256"],
                    "Studio source changed since review"
                );
                let source = string(&a, "source")?;
                files::source(source)?;
                let backup = files::backup(
                    &self.root,
                    &json!({"operation":method,"before":before,"source":source}),
                )?;
                self.apply_source(&before, source, &before["context"])?;
                self.undo.insert(script_id.into(), (before, source.into()));
                let mut r = self.read(script_id)?;
                r["backup"] = json!(backup);
                self.event("info", &format!("Updated {}", r["path"]));
                Ok(r)
            }
            "studio_create_script" => {
                let path = string(&a, "path")?;
                files::native_path(path)?;
                let source = string(&a, "source")?;
                files::source(source)?;
                let context = self.call("list", json!([]))?["context"].clone();
                let backup = files::backup(&self.root, &json!({"operation":method,"requested":a}))?;
                let mut r = self.call("create", json!([context, path, a["class_name"], source]))?;
                r["backup"] = json!(backup);
                self.event("info", &format!("Created {path}"));
                Ok(r)
            }
            "studio_instance_schema" => self.call("schema", json!([])),
            "studio_list_instances" => self.call("instances", json!([])),
            "studio_read_properties" => {
                let id = string(&a, "instance_id")?;
                let (_, ctx) = self.entry(id)?;
                let r = self.call("properties", json!([id, ctx, a["properties"]]))?;
                self.remember(r)
            }
            "studio_set_properties" | "studio_reparent_instance" => {
                let id = string(&a, "instance_id")?;
                let expected = self.reviewed(id, string(&a, "expected_sha256")?)?;
                if method == "studio_set_properties" {
                    let updates = a["properties"]
                        .as_object()
                        .ok_or_else(|| anyhow::anyhow!("Properties must be an object"))?;
                    ensure!(
                        !updates.is_empty()
                            && updates
                                .keys()
                                .all(|k| expected["properties"].get(k).is_some()),
                        "Read every property before writing"
                    );
                }
                let backup = files::backup(
                    &self.root,
                    &json!({"operation":method,"before":expected,"requested":a}),
                )?;
                let args = if method == "studio_set_properties" {
                    json!([id, expected["context"], expected, a["properties"]])
                } else {
                    let (parent, ctx) = self.entry(string(&a, "parent_id")?)?;
                    ensure!(ctx == expected["context"], "Project changed");
                    json!([id, ctx, expected, a["parent_id"], parent])
                };
                self.tokens.retain(|(_, r)| r["id"] != id);
                let mut r = self.call(
                    if method == "studio_set_properties" {
                        "editProperties"
                    } else {
                        "reparentInstance"
                    },
                    args,
                )?;
                if r["instance"].is_object() {
                    r["instance"] = self.remember(r["instance"].clone())?;
                }
                r["backup"] = json!(backup);
                self.event(
                    if r["complete"] == true {
                        "info"
                    } else {
                        "warning"
                    },
                    &format!("{method} {id}: complete={}", r["complete"]),
                );
                Ok(r)
            }
            "studio_create_instance" => {
                let parent_id = string(&a, "parent_id")?;
                let (parent, ctx) = self.entry(parent_id)?;
                files::name(string(&a, "name")?)?;
                let backup = files::backup(&self.root, &json!({"operation":method,"requested":a}))?;
                let props = a
                    .get("properties")
                    .filter(|v| !v.is_null())
                    .cloned()
                    .unwrap_or(json!({}));
                let mut r = self.call(
                    "createInstance",
                    json!([ctx, parent_id, a["class_name"], a["name"], props, parent]),
                )?;
                if r["instance"].is_object() {
                    r["instance"] = self.remember(r["instance"].clone())?;
                }
                r["backup"] = json!(backup);
                self.event(
                    "info",
                    &format!("Created instance {}: complete={}", a["name"], r["complete"]),
                );
                Ok(r)
            }
            "two_way_preview" => {
                let p = self.current_plan()?;
                self.preview = Some(string(&p, "plan_id")?.to_owned());
                Ok(p)
            }
            "two_way_start" => {
                let p = self.current_plan()?;
                ensure!(
                    self.preview.as_deref() == Some(string(&a, "plan_id")?)
                        && p["plan_id"] == a["plan_id"],
                    "Preview is stale; preview again"
                );
                self.watching = a["watch"].as_bool().unwrap_or(true);
                self.last_error = None;
                self.preview = None;
                let r = self.apply_plan(p)?;
                self.event(
                    "info",
                    if self.kiln.is_some() {
                        "Kiln output synced"
                    } else if self.watching {
                        "Two-way sync watching"
                    } else {
                        "Two-way sync applied"
                    },
                );
                Ok(r)
            }
            "two_way_stop" => {
                self.watching = false;
                self.stable = None;
                self.settled = None;
                self.event("info", "Sync stopped");
                Ok(json!({"watching":false}))
            }
            "two_way_conflicts" => {
                let p = self.current_plan()?;
                let conflicts = p["conflicts"].clone();
                if let Some(path) = a["path"].as_str() {
                    Ok(conflicts
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|c| c["path"] == path)
                        .cloned()
                        .unwrap_or(Value::Null))
                } else {
                    Ok(conflicts)
                }
            }
            "two_way_resolve" => {
                let p = self.current_plan()?;
                let item = p["conflicts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|c| c["path"] == a["path"] && c["conflict_id"] == a["conflict_id"])
                    .ok_or_else(|| anyhow::anyhow!("Conflict changed; read it again"))?
                    .clone();
                ensure!(
                    [
                        "initial_conflict",
                        "both_changed",
                        "deletion_or_move",
                        "studio_edit"
                    ]
                    .contains(&item["kind"].as_str().unwrap_or("")),
                    "Fix the namespace or class conflict manually"
                );
                ensure!(
                    self.kiln.is_none() || a["choice"] == "local",
                    "Edit Kiln sources locally and choose local"
                );
                let selected = match string(&a, "choice")? {
                    "local" => string(&item["local"], "source")?,
                    "studio" => string(&item["remote"], "source")?,
                    "merged" => string(&a, "source")?,
                    _ => bail!("Choice must be local, studio or merged"),
                };
                files::source(selected)?;
                let r = self.execute(&item, Some(selected))?;
                self.event("info", &format!("Resolved {}", item["path"]));
                Ok(r)
            }
            "sync_undo" => {
                ensure!(!self.watching, "Stop sync before undo");
                let script_id = string(&a, "script_id")?;
                let (before, last) = self
                    .undo
                    .get(script_id)
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("No bridge undo available"))?;
                let current = self.read(script_id)?;
                ensure!(
                    current["source"] == last && current["path"] == before["path"],
                    "Studio changed since bridge write"
                );
                let source = string(&before, "source")?.to_owned();
                let r=self.dispatch("studio_write_script",json!({"script_id":script_id,"expected_sha256":current["sha256"],"source":source}))?;
                self.undo.remove(script_id);
                Ok(r)
            }
            _ => bail!("Unknown tool: {method}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};
    #[derive(Default)]
    struct Fake {
        scripts: Vec<Value>,
        snapshots: usize,
        edit_on_snapshot: Option<usize>,
        race: bool,
        fail: bool,
    }
    impl Native for Rc<RefCell<Fake>> {
        fn call(&mut self, m: &str, a: Value) -> Result<Value> {
            let mut f = self.borrow_mut();
            match m {
                "snapshot" | "list" => {
                    if m == "snapshot" {
                        f.snapshots += 1;
                        if f.edit_on_snapshot == Some(f.snapshots) {
                            f.scripts[0]["source"] = json!("concurrent");
                        }
                    }
                    Ok(json!({"context":"fixture","scripts":f.scripts}))
                }
                "output" => Ok(json!({"delivered":true})),
                "read" => {
                    let mut v = f.scripts.iter().find(|r| r["id"] == a[0]).unwrap().clone();
                    v["context"] = json!("fixture");
                    Ok(v)
                }
                "create" => {
                    ensure!(!f.fail, "Injected creation failure");
                    ensure!(
                        f.scripts.iter().all(|r| r["path"] != a[1]),
                        "Existing target"
                    );
                    let path = a[1].as_str().unwrap();
                    let row = json!({"id":(f.scripts.len()+1).to_string(),"path":path,"name":path.split('/').next_back().unwrap(),"class_name":a[2],"source":a[3]});
                    f.scripts.push(row.clone());
                    Ok(row)
                }
                "apply" => {
                    let race = f.race;
                    f.race = false;
                    let r = f.scripts.iter_mut().find(|r| r["id"] == a[0]).unwrap();
                    if race {
                        r["source"] = json!("concurrent");
                    }
                    ensure!(r["source"] == a[3], "Native CAS conflict");
                    r["source"] = a[4].clone();
                    Ok(json!({"source":r["source"],"changed":true}))
                }
                _ => bail!("Unexpected mock operation {m}"),
            }
        }
    }
    fn fixture() -> (tempfile::TempDir, Engine, Rc<RefCell<Fake>>) {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::new(dir.path().to_path_buf()).unwrap();
        let f = Rc::new(RefCell::new(Fake::default()));
        e.bridge = Some(Box::new(f.clone()));
        (dir, e, f)
    }
    fn sync(e: &mut Engine) -> Value {
        let p = e.dispatch("two_way_preview", json!({})).unwrap();
        e.dispatch(
            "two_way_start",
            json!({"plan_id":p["plan_id"],"watch":false}),
        )
        .unwrap()
    }
    fn add(f: &Rc<RefCell<Fake>>, path: &str, source: &str) {
        let mut f = f.borrow_mut();
        let id = (f.scripts.len() + 1).to_string();
        f.scripts.push(json!({"id":id,"path":path,"name":path.split('/').next_back().unwrap(),"class_name":"ModuleScript","source":source}));
    }
    #[test]
    #[ignore = "requires a built Kiln executable in KILN_TEST_BIN"]
    fn kiln_watch_recovers_and_never_overwrites_sources() {
        let (d, mut e, f) = fixture();
        let root = d.path();
        let exe = PathBuf::from(std::env::var_os("KILN_TEST_BIN").unwrap());
        std::fs::write(root.join("kiln.toml"), "name = 'Demo'").unwrap();
        std::fs::write(
            root.join("luaux.toml"),
            "[factory]\nbackend='table'\ncreate='make'",
        )
        .unwrap();
        let dir = root.join("src/ReplicatedStorage");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("A.luaux");
        std::fs::write(
            &file,
            "local make = require(script.Parent.B)\nreturn <Frame />",
        )
        .unwrap();
        std::fs::write(dir.join("B.luau"), "return 7").unwrap();
        e.kiln = Some(Kiln::spawn(root, &exe).unwrap());
        assert_eq!(sync(&mut e)["errors"], json!([]));
        assert_eq!(f.borrow().scripts.len(), 2);
        let original = f.borrow().scripts.clone();
        assert!(!original[0]["source"].as_str().unwrap().contains("<Frame"));
        e.watching = true;
        std::fs::write(&file, "return <Frame>").unwrap();
        e.tick();
        assert!(e.watching && e.last_error.as_ref().unwrap().contains("A.luaux"));
        assert_eq!(f.borrow().scripts, original);
        let updated = "local make = require(script.Parent.B)\nreturn <TextLabel />";
        std::fs::write(&file, updated).unwrap();
        e.tick();
        e.tick();
        assert!(e.watching && e.last_error.is_none());
        assert_ne!(f.borrow().scripts[0]["source"], original[0]["source"]);
        assert_eq!(f.borrow().scripts[1], original[1]);
        f.borrow_mut().scripts[0]["source"] = json!("studio edit");
        add(&f, "ReplicatedStorage/Extra", "extra");
        let conflicts = sync(&mut e)["conflicts"].clone();
        assert_eq!(conflicts[0]["kind"], "studio_edit");
        assert_eq!(conflicts[1]["kind"], "studio_only");
        let mut choice = conflicts[0].clone();
        choice["choice"] = json!("studio");
        assert!(e.dispatch("two_way_resolve", choice.clone()).is_err());
        choice["choice"] = json!("local");
        e.dispatch("two_way_resolve", choice).unwrap();
        assert_eq!(std::fs::read_to_string(file).unwrap(), updated);
        assert!(!root.join("ReplicatedStorage").exists());
    }
    #[test]
    fn initial_import_checks_the_whole_project_in_three_snapshots() {
        let (dir, mut engine, studio) = fixture();
        add(&studio, "ReplicatedStorage/Packages", "parent");
        for i in 1..72 {
            add(
                &studio,
                &format!("ReplicatedStorage/Packages/Chunk{i}"),
                "child",
            );
        }
        let original = studio.borrow().scripts.clone();
        let report = sync(&mut engine);
        assert_eq!(studio.borrow().snapshots, 3); // preview, confirm, verify
        assert_eq!(studio.borrow().scripts, original);
        assert_eq!(report["results"].as_array().unwrap().len(), 72);
        assert_eq!(report["errors"], json!([]));
        let root = dir.path();
        assert_eq!(
            files::read(root, "ReplicatedStorage/Packages/init.luau", 100)
                .unwrap()
                .as_deref(),
            Some("parent")
        );
        assert_eq!(
            files::read(root, "ReplicatedStorage/Packages/Chunk1.luau", 100)
                .unwrap()
                .as_deref(),
            Some("child")
        );
        for row in report["results"].as_array().unwrap() {
            assert!(root.join(row["backup"].as_str().unwrap()).exists());
        }
        let mut reloaded = Engine::new(root.to_owned()).unwrap();
        assert_eq!(reloaded.base.len(), 72);
        reloaded.bridge = Some(Box::new(studio.clone()));
        files::cas(
            root,
            "ReplicatedStorage/Packages/init.luau",
            Some("parent"),
            "new",
        )
        .unwrap();
        let report = sync(&mut reloaded);
        assert_eq!(report["results"][0]["kind"], "push");
        assert_eq!(studio.borrow().scripts[0]["source"], "new");
    }

    #[test]
    fn concurrent_studio_edit_aborts_import_without_accepting_a_baseline() {
        let (dir, mut engine, studio) = fixture();
        add(&studio, "ReplicatedStorage/A", "a");
        add(&studio, "ReplicatedStorage/B", "b");
        studio.borrow_mut().edit_on_snapshot = Some(3);
        let plan = engine.dispatch("two_way_preview", json!({})).unwrap();
        let err = engine
            .dispatch("two_way_start", json!({"plan_id":plan["plan_id"]}))
            .unwrap_err();
        assert!(err.to_string().contains("changed during import"));
        assert!(!engine.watching);
        assert!(engine.base.is_empty());
        assert!(!dir.path().join(".vojo/baseline.json").exists());
        assert_eq!(studio.borrow().scripts[0]["source"], "concurrent");
        let next = engine.dispatch("two_way_preview", json!({})).unwrap();
        assert_eq!(next["conflicts"][0]["kind"], "initial_conflict");
    }

    #[test]
    fn initial_import_preserves_a_file_created_after_preview() {
        let (dir, mut engine, studio) = fixture();
        add(&studio, "ReplicatedStorage/A", "a");
        add(&studio, "ReplicatedStorage/B", "b");
        let plan = engine.current_plan().unwrap();
        let file = "ReplicatedStorage/B.luau";
        files::cas(dir.path(), file, None, "local edit").unwrap();
        assert!(engine.apply_plan(plan).is_err());
        assert_eq!(
            files::read(dir.path(), file, 100).unwrap().as_deref(),
            Some("local edit")
        );
        assert!(engine.base.is_empty());
        assert_eq!(studio.borrow().scripts[1]["source"], "b");
    }

    #[test]
    fn creates_both_directions_and_restarts() {
        let (d, mut e, f) = fixture();
        files::cas(d.path(), "ReplicatedStorage/Local.luau", None, "local").unwrap();
        add(&f, "ReplicatedStorage/Remote", "remote");
        assert!(sync(&mut e)["errors"].as_array().unwrap().is_empty());
        assert_eq!(f.borrow().scripts.len(), 2);
        assert_eq!(
            files::read(d.path(), "ReplicatedStorage/Remote.luau", 100)
                .unwrap()
                .unwrap(),
            "remote"
        );
        let reloaded = Engine::new(d.path().to_path_buf()).unwrap();
        assert_eq!(reloaded.base.len(), 2);
    }
    #[test]
    fn stale_preview_never_writes() {
        let (d, mut e, f) = fixture();
        files::cas(d.path(), "ReplicatedStorage/A.luau", None, "a").unwrap();
        let p = e.dispatch("two_way_preview", json!({})).unwrap();
        files::cas(d.path(), "ReplicatedStorage/A.luau", Some("a"), "b").unwrap();
        assert!(
            e.dispatch("two_way_start", json!({"plan_id":p["plan_id"]}))
                .is_err()
        );
        assert!(f.borrow().scripts.is_empty());
    }
    #[test]
    fn conflict_resolution_is_reviewed_and_deletions_restore() {
        let (d, mut e, f) = fixture();
        files::cas(d.path(), "ReplicatedStorage/A.luau", None, "base").unwrap();
        sync(&mut e);
        files::cas(d.path(), "ReplicatedStorage/A.luau", Some("base"), "local").unwrap();
        f.borrow_mut().scripts[0]["source"] = json!("studio");
        let c = e.dispatch("two_way_conflicts", json!({})).unwrap()[0].clone();
        assert_eq!(c["kind"], "both_changed");
        f.borrow_mut().scripts[0]["source"] = json!("newer");
        assert!(
            e.dispatch(
                "two_way_resolve",
                json!({"path":c["path"],"conflict_id":c["conflict_id"],"choice":"local"})
            )
            .is_err()
        );
        let c = e.dispatch("two_way_conflicts", json!({})).unwrap()[0].clone();
        e.dispatch("two_way_resolve",json!({"path":c["path"],"conflict_id":c["conflict_id"],"choice":"merged","source":"merged"})).unwrap();
        assert_eq!(f.borrow().scripts[0]["source"], "merged");
        fs_remove(d.path().join("ReplicatedStorage/A.luau"));
        let c = e.dispatch("two_way_conflicts", json!({})).unwrap()[0].clone();
        assert_eq!(c["kind"], "deletion_or_move");
        e.dispatch(
            "two_way_resolve",
            json!({"path":c["path"],"conflict_id":c["conflict_id"],"choice":"studio"}),
        )
        .unwrap();
        assert_eq!(
            files::read(d.path(), "ReplicatedStorage/A.luau", 100)
                .unwrap()
                .unwrap(),
            "merged"
        );
    }
    fn fs_remove(p: std::path::PathBuf) {
        std::fs::remove_file(p).unwrap();
    }
    #[test]
    fn native_race_preserves_baseline_and_backup() {
        let (d, mut e, f) = fixture();
        files::cas(d.path(), "ReplicatedStorage/A.luau", None, "base").unwrap();
        sync(&mut e);
        files::cas(d.path(), "ReplicatedStorage/A.luau", Some("base"), "local").unwrap();
        f.borrow_mut().race = true;
        let r = sync(&mut e);
        assert_eq!(r["errors"].as_array().unwrap().len(), 1);
        assert_eq!(e.base["ReplicatedStorage/A"]["source"], "base");
        assert_eq!(f.borrow().scripts[0]["source"], "concurrent");
        assert!(d.path().join(".vojo/backups").is_dir());
    }
    #[test]
    fn conflicts_do_not_block_independent_scripts() {
        let (d, mut e, f) = fixture();
        files::cas(d.path(), "ReplicatedStorage/A.luau", None, "local").unwrap();
        files::cas(d.path(), "ReplicatedStorage/B.luau", None, "independent").unwrap();
        add(&f, "ReplicatedStorage/A", "studio");
        let r = sync(&mut e);
        assert_eq!(r["conflicts"].as_array().unwrap().len(), 1);
        assert!(
            f.borrow()
                .scripts
                .iter()
                .any(|r| r["path"] == "ReplicatedStorage/B")
        );
    }
    #[test]
    fn watcher_requires_stable_samples() {
        let (d, mut e, f) = fixture();
        e.watching = true;
        files::cas(d.path(), "ReplicatedStorage/A.luau", None, "one").unwrap();
        e.tick();
        assert!(f.borrow().scripts.is_empty());
        files::cas(d.path(), "ReplicatedStorage/A.luau", Some("one"), "two").unwrap();
        e.tick();
        assert!(f.borrow().scripts.is_empty());
        e.tick();
        assert_eq!(f.borrow().scripts[0]["source"], "two");
    }
    #[test]
    fn direct_script_write_rejects_stale_hash() {
        let (_, mut e, f) = fixture();
        add(&f, "ReplicatedStorage/A", "original");
        assert!(
            e.dispatch(
                "studio_write_script",
                json!({"script_id":"1","expected_sha256":"stale","source":"bad"})
            )
            .is_err()
        );
        assert_eq!(f.borrow().scripts[0]["source"], "original");
    }
}
