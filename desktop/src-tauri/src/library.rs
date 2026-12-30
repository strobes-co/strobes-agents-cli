//! What a workspace and its organization keep beside tasks and findings:
//! shared tables, the HTTP history, learnings, attack paths, artifacts, skills,
//! workflows and settings.
//!
//! One entry, `Backend::library`, with the name of what is wanted. Each builds
//! its own request from checked parts: the page can't name a route.

use crate::backend::{text, uuid, Backend, Res};
use futures_util::{stream, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const PAGE: i64 = 200;
/// A table is saved whole, up to this many rows.
const MOST_ROWS: i64 = 100_000;
/// How many tasks, the newest first, are looked through for artifacts.
const ARTIFACT_TASKS: usize = 40;

#[derive(Deserialize)]
#[serde(tag = "what", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Ask {
    Tables { workspace_id: String },
    Rows { workspace_id: String, table_id: String, offset: i64, limit: i64 },
    SaveTable { workspace_id: String, table_id: String, name: String, format: Format },

    Learnings { workspace_id: String, query: String },
    AddLearning { workspace_id: String, title: String, content: String },
    DeleteLearning { workspace_id: String, id: String },

    AttackPaths { workspace_id: String },

    Artifacts { workspace_id: String },
    ReadArtifact { thread_id: String, path: String },
    SaveArtifact { thread_id: String, path: String },

    Skills { workspace_id: Option<String> },
    Skill { slug: String },
    CheckSkill { content: String },
    CreateSkill { slug: String, content: String },
    UpdateSkill { slug: String, content: String },
    DeleteSkill { slug: String },
    EnableSkill { workspace_id: String, slug: String, on: bool },

    Templates,
    Template { slug: String },
    SaveTemplate { spec: Value, overwrite: Option<String> },
    DeleteTemplate { slug: String },
    RunTemplate { workspace_id: String, slug: String, variables: Value },
    Agents,

    WorkspaceSettings { workspace_id: String },
    ChangeWorkspace { workspace_id: String, changes: Value },
    AiSettings,
    ChangeAi { changes: Value },
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Format {
    Csv,
    Json,
}

/// Names the server gives to skills and templates: safe in a path.
fn slug(s: &str) -> Res<&str> {
    let bare = s.strip_prefix("custom:").unwrap_or(s);
    let ok = !bare.is_empty() && bare.len() <= 200 && bare.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    ok.then_some(s).ok_or_else(|| "That isn't a valid name.".into())
}

fn query(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish()
}

/// A route this server doesn't have yet, said as such.
fn newer(e: String) -> String {
    match e.contains("404") && !e.to_lowercase().contains("not found\"") {
        true => "Your Strobes server needs an update for this.".into(),
        false => e,
    }
}

impl Backend {
    async fn cli(&self, method: &str, path: &str, body: Option<Value>) -> Res<Value> {
        self.api()?.cli_json(method, path, body).await.map_err(text)
    }

    async fn rows(&self, workspace: &str, table: &str, offset: i64, limit: i64) -> Res<Value> {
        const QUERY: &str = "query($w: UUID!, $t: UUID!, $l: Int, $o: Int) { workspaceTable(workspaceId: $w, tableId: $t, limit: $l, offset: $o) { rowCount rows { id data createdAt } } }";
        let vars = json!({"w": uuid(workspace)?, "t": uuid(table)?, "l": limit.clamp(1, 500), "o": offset.max(0)});
        Ok(self.graphql(QUERY, vars).await?["workspaceTable"].take())
    }

    pub async fn library(&self, ask: Ask) -> Res<Value> {
        match ask {
            Ask::Tables { workspace_id } => {
                const QUERY: &str = "query($w: UUID!) { workspaceTables(workspaceId: $w) { id name description columns rowCount updatedAt } }";
                Ok(self.graphql(QUERY, json!({"w": uuid(&workspace_id)?})).await?["workspaceTables"].take())
            }
            Ask::Rows { workspace_id, table_id, offset, limit } => self.rows(&workspace_id, &table_id, offset, limit).await,
            Ask::SaveTable { workspace_id, table_id, name, format } => {
                let mut all: Vec<Value> = Vec::new();
                loop {
                    let mut page = self.rows(&workspace_id, &table_id, all.len() as i64, PAGE).await?;
                    let Value::Array(rows) = page["rows"].take() else { break };
                    let count = rows.len() as i64;
                    all.extend(rows.into_iter().map(|mut r| r["data"].take()));
                    if count < PAGE || all.len() as i64 >= MOST_ROWS {
                        break;
                    }
                }
                // The newest come first; a file reads from the start.
                all.reverse();
                let (bytes, ext) = match format {
                    Format::Csv => (csv(&all).into_bytes(), "csv"),
                    Format::Json => (serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?, "json"),
                };
                saved(&format!("{name}.{ext}"), &bytes)
            }

            Ask::Learnings { workspace_id, query: q } => {
                let path = format!("/cli/workspaces/{}/learnings/?{}", uuid(&workspace_id)?, query(&[("q", q.trim()), ("limit", "200"), ("page_size", "200")]));
                Ok(self.cli("GET", &path, None).await?["learnings"].take())
            }
            Ask::AddLearning { workspace_id, title, content } => {
                self.cli("POST", &format!("/cli/workspaces/{}/learnings/", uuid(&workspace_id)?), Some(json!({"title": title, "content": content}))).await
            }
            Ask::DeleteLearning { workspace_id, id } => {
                self.cli("DELETE", &format!("/cli/workspaces/{}/learnings/{}/", uuid(&workspace_id)?, uuid(&id)?), None).await
            }

            Ask::AttackPaths { workspace_id } => self.cli("GET", &format!("/cli/workspaces/{}/attack-paths/", uuid(&workspace_id)?), None).await.map_err(newer),

            Ask::Artifacts { workspace_id } => self.artifacts(&uuid(&workspace_id)?).await,
            Ask::ReadArtifact { thread_id, path } => {
                let bytes = self.artifact(&thread_id, &path).await?;
                let is_text = bytes.len() <= 1024 * 1024 && !bytes.contains(&0);
                Ok(is_text.then(|| String::from_utf8(bytes).ok()).flatten().map_or(Value::Null, Value::String))
            }
            Ask::SaveArtifact { thread_id, path } => {
                let bytes = self.artifact(&thread_id, &path).await?;
                saved(path.rsplit('/').next().unwrap_or("artifact"), &bytes)
            }

            Ask::Skills { workspace_id } => {
                let path = match workspace_id {
                    Some(w) => format!("/cli/skills/?workspace_id={}", uuid(&w)?),
                    None => "/cli/skills/".into(),
                };
                Ok(self.cli("GET", &path, None).await?["skills"].take())
            }
            Ask::Skill { slug: s } => self.cli("GET", &format!("/cli/skills/{}/", slug(&s)?), None).await,
            Ask::CheckSkill { content } => self.cli("POST", "/cli/skills/validate/", Some(json!({"content": content}))).await,
            Ask::CreateSkill { slug: s, content } => {
                slug(&s)?;
                // Without the newer route, the same as a .zip, which every server takes.
                match self.cli("POST", "/cli/skills/", Some(json!({"slug": s, "content": content}))).await {
                    Err(e) if e.contains("405") || e.contains("not allowed") => {
                        let bytes = zipped(&s, &content)?;
                        self.api()?.cli_upload("/cli/skills/upload/", &[], &format!("{s}.zip"), bytes).await.map_err(text)
                    }
                    done => done,
                }
            }
            Ask::UpdateSkill { slug: s, content } => match self.cli("PUT", &format!("/cli/skills/{}/", slug(&s)?), Some(json!({"content": content}))).await {
                Err(e) if e.contains("405") || e.contains("not allowed") => Err("Your Strobes server needs an update to change skills here.".into()),
                done => done,
            },
            Ask::DeleteSkill { slug: s } => self.cli("DELETE", &format!("/cli/skills/{}/", slug(&s)?), None).await,
            Ask::EnableSkill { workspace_id, slug: s, on } => {
                self.cli("POST", &format!("/cli/workspaces/{}/skills/", uuid(&workspace_id)?), Some(json!({"slugs": [slug(&s)?], "enabled": on}))).await
            }

            Ask::Templates => {
                const QUERY: &str = "{ workflowTemplates { slug name description version phaseCount requiredVariables phases { key name order taskCount } } }";
                Ok(self.graphql(QUERY, json!({})).await?["workflowTemplates"].take())
            }
            Ask::Template { slug: s } => {
                let got = self.graphql("query($s: String!) { workflowTemplateExport(slug: $s) }", json!({"s": s})).await;
                Ok(got?["workflowTemplateExport"].take())
            }
            Ask::SaveTemplate { spec, overwrite } => self.save_template(spec, overwrite).await,
            Ask::DeleteTemplate { slug: s } => {
                let query = "mutation($s: String!) { deleteCustomWorkflowTemplate(templateSlug: $s) { success } }";
                self.graphql(query, json!({"s": slug(&s)?})).await
            }
            Ask::RunTemplate { workspace_id, slug: s, variables } => {
                // While a workspace is being set up, what is started in it only waits.
                // Starting something says that it is ready.
                let ready = "mutation($w: UUID!) { skipWorkspaceSetup(workspaceId: $w) { success } }";
                if let Err(e) = self.graphql(ready, json!({"w": uuid(&workspace_id)?})).await {
                    if !e.contains("not in initializing state") {
                        return Err(e);
                    }
                }
                let query = "mutation($w: UUID!, $s: String!, $v: GenericScalar!) { attachWorkflowTemplate(workspaceId: $w, templateSlug: $s, variables: $v) { workflow { workflowId status } } }";
                self.graphql(query, json!({"w": uuid(&workspace_id)?, "s": s, "v": variables})).await
            }
            Ask::Agents => Ok(self.cli("GET", "/cli/agents/", None).await?["agents"].take()),

            Ask::WorkspaceSettings { workspace_id } => self.cli("GET", &format!("/cli/workspaces/{}/settings/", uuid(&workspace_id)?), None).await.map_err(newer),
            Ask::ChangeWorkspace { workspace_id, changes } => self.cli("PATCH", &format!("/cli/workspaces/{}/settings/", uuid(&workspace_id)?), Some(changes)).await.map_err(newer),
            Ask::AiSettings => self.cli("GET", "/cli/ai/settings/", None).await.map_err(newer),
            Ask::ChangeAi { changes } => self.cli("PATCH", "/cli/ai/settings/", Some(changes)).await.map_err(newer),
        }
    }

    /// Checked by the server first: what it would drop or refuse is said, not lost.
    async fn save_template(&self, spec: Value, overwrite: Option<String>) -> Res<Value> {
        let checked = self.graphql("query($s: GenericScalar!) { validateWorkflowTemplateSpec(spec: $s) }", json!({"s": spec})).await?;
        let checked = &checked["validateWorkflowTemplateSpec"];
        let errors: Vec<String> = checked["issues"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|i| i["level"] == "error")
            .map(|i| format!("{}: {}", i["path"].as_str().unwrap_or("workflow"), i["message"].as_str().unwrap_or("isn't valid")))
            .take(6)
            .collect();
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        let mut whole = spec;
        for (k, v) in checked["spec"].as_object().into_iter().flatten() {
            whole[k] = v.clone();
        }
        let query = "mutation($n: String!, $p: GenericScalar!, $d: String, $i: String, $r: GenericScalar, $t: GenericScalar, $o: String) { importWorkflowTemplate(name: $n, phases: $p, description: $d, icon: $i, requiredVariables: $r, tableTemplates: $t, overwriteSlug: $o) { templateSlug } }";
        let vars = json!({
            "n": whole["name"], "p": whole["phases"], "d": whole["description"].as_str().unwrap_or(""), "i": whole["icon"].as_str().unwrap_or(""),
            "r": whole["required_variables"], "t": whole["table_templates"], "o": overwrite,
        });
        Ok(self.graphql(query, vars).await?["importWorkflowTemplate"]["templateSlug"].take())
    }

    /// The server keeps them by task; here they are all together.
    async fn artifacts(&self, workspace: &str) -> Res<Value> {
        let threads = self.cli("GET", &format!("/cli/threads/?workspace_id={workspace}"), None).await?;
        let threads: Vec<(String, String)> = threads
            .as_array()
            .into_iter()
            .flatten()
            .take(ARTIFACT_TASKS)
            .filter_map(|t| Some((t["id"].as_str()?.to_string(), t["title"].as_str().unwrap_or("").to_string())))
            .collect();
        let found: Vec<Res<Vec<Value>>> = stream::iter(threads)
            .map(|(id, title)| async move {
                let mut got = self.cli("GET", &format!("/cli/threads/{id}/artifacts/"), None).await?;
                let Value::Array(rows) = got["artifacts"].take() else { return Ok(Vec::new()) };
                Ok(rows
                    .into_iter()
                    .filter(|r| r["kind"] != "folder")
                    .map(|mut r| {
                        r["threadId"] = json!(id);
                        r["task"] = json!(title);
                        r
                    })
                    .collect())
            })
            .buffer_unordered(6)
            .collect()
            .await;
        // One task that can't be read must not hide the others.
        if let Some(e) = found.iter().find_map(|f| f.as_ref().err()).filter(|_| found.iter().all(|f| f.is_err())) {
            return Err(e.clone());
        }
        let mut all: Vec<Value> = found.into_iter().flatten().flatten().collect();
        all.sort_by(|a, b| b["modified"].as_str().cmp(&a["modified"].as_str()));
        Ok(Value::Array(all))
    }

    async fn artifact(&self, thread_id: &str, path: &str) -> Res<Vec<u8>> {
        let route = format!("/cli/threads/{}/artifacts/download/", uuid(thread_id)?);
        self.api()?.cli_bytes(&route, &[("path", path)]).await.map_err(text)
    }
}

/// One .zip with the skill's only file, as the web console's upload wants it.
fn zipped(slug: &str, content: &str) -> Res<Vec<u8>> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let done = zip
        .start_file(format!("{slug}/SKILL.md"), zip::write::SimpleFileOptions::default())
        .and_then(|_| zip.write_all(content.as_bytes()).map_err(Into::into))
        .and_then(|_| zip.finish());
    done.map(|c| c.into_inner()).map_err(|e| e.to_string())
}

/// Columns in the order they first appear. A cell that would start a formula in
/// a spreadsheet is only text: agents write down what targets send.
fn csv(rows: &[Value]) -> String {
    let mut columns: Vec<&str> = Vec::new();
    for row in rows {
        for key in row.as_object().into_iter().flat_map(|o| o.keys()) {
            if !columns.contains(&key.as_str()) {
                columns.push(key);
            }
        }
    }
    let cell = |v: &Value| {
        let mut s = match v {
            Value::Null => String::new(),
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        if v.is_string() && s.starts_with(['=', '+', '-', '@', '\t', '\r']) {
            s.insert(0, '\'');
        }
        match s.contains(['"', ',', '\n', '\r']) {
            true => format!("\"{}\"", s.replace('"', "\"\"")),
            false => s,
        }
    };
    let line = |cells: Vec<String>| cells.join(",") + "\r\n";
    let mut out = line(columns.iter().map(|c| cell(&json!(c))).collect());
    for row in rows {
        out += &line(columns.iter().map(|c| cell(&row[*c])).collect());
    }
    out
}

/// A name for `folder` that isn't taken, without parts that lead elsewhere.
fn free(folder: &Path, name: &str) -> PathBuf {
    let clean: String = name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let clean = clean.trim_matches(['.', ' ']).to_string();
    let clean = if clean.is_empty() { "download".to_string() } else { clean };
    let (stem, ext) = clean.rsplit_once('.').map_or((clean.as_str(), String::new()), |(s, e)| (s, format!(".{e}")));
    (1..)
        .map(|n| folder.join(if n == 1 { clean.clone() } else { format!("{stem} {n}{ext}") }))
        .find(|p| !p.exists())
        .expect("some number is free")
}

/// Puts it in Downloads, and says where.
fn saved(name: &str, bytes: &[u8]) -> Res<Value> {
    let folder = dirs::download_dir().or_else(dirs::home_dir).ok_or("There is no Downloads folder.")?;
    let path = free(&folder, name);
    std::fs::write(&path, bytes).map_err(|e| format!("It couldn't be saved: {e}"))?;
    Ok(json!(path.display().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_as_a_file() {
        let rows = [json!({"url": "https://a/?x=1,2", "status": 200}), json!({"url": "=cmd()", "note": "say \"hi\"", "status": -1})];
        // Keys of an object come sorted, new ones after them.
        assert_eq!(csv(&rows), "status,url,note\r\n200,\"https://a/?x=1,2\",\r\n-1,'=cmd(),\"say \"\"hi\"\"\"\r\n");
        assert_eq!(csv(&[]), "\r\n");
    }

    #[test]
    fn names_stay_in_their_folder() {
        let dir = std::env::temp_dir().join(format!("lib-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(free(&dir, "../../etc/passwd"), dir.join("_.._etc_passwd"));
        assert_eq!(free(&dir, ".."), dir.join("download"));
        std::fs::write(dir.join("a.csv"), "").unwrap();
        assert_eq!(free(&dir, "a.csv"), dir.join("a 2.csv"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_names_go_in_a_path() {
        assert!(slug("api-pentest").is_ok() && slug("custom:mine-2").is_ok());
        assert!(slug("../x").is_err() && slug("a/b").is_err() && slug("").is_err() && slug("custom:").is_err());
    }

    #[test]
    fn a_skill_as_the_upload_wants_it() {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zipped("mine", "# Hi").unwrap())).unwrap();
        assert_eq!(zip.by_name("mine/SKILL.md").unwrap().size(), 4);
    }

    #[test]
    fn asks_by_name() {
        let ask: Ask = serde_json::from_value(json!({"what": "saveTable", "workspaceId": "w", "tableId": "t", "name": "n", "format": "csv"})).unwrap();
        assert!(matches!(ask, Ask::SaveTable { format: Format::Csv, .. }));
        assert!(serde_json::from_value::<Ask>(json!({"what": "anythingElse"})).is_err());
    }
}
