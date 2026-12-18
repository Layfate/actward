//! Policy files, merging and evaluation.
//!
//! Three layers are loaded and merged:
//!
//! 1. **user**: `~/.actward/policy.yaml`
//! 2. **project**: `<project>/.actward/policy.yaml`
//! 3. **grants**: `~/.actward/grants/<project-hash>.yaml`, written when you
//!    click "Always allow" in the dashboard
//!
//! Rules from every layer are concatenated and **the most restrictive
//! matching decision wins** (`deny` > `ask` > `allow`). Grants never override
//! a `deny`; they only answer an `ask`. Project settings can only tighten the
//! user's settings, because a cloned repository is untrusted input.

mod matcher;

pub use matcher::{Call, CompiledMatch, compile_glob, escape_glob};

use crate::event::{Decision, Source};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

#[derive(Debug, thiserror::Error)]
pub enum PolicyError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid policy {path}: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("rule `{rule}`: invalid glob in `{field}` ({pattern}): {message}")]
    BadGlob {
        rule: String,
        field: String,
        pattern: String,
        message: String,
    },
    #[error("{path}: duplicate rule id `{rule}`")]
    DuplicateId { path: PathBuf, rule: String },
    #[error("{path}: unsupported policy version {version} (expected 1)")]
    Version { path: PathBuf, version: u32 },
}

// ---------------------------------------------------------------------------
// File format
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyFile {
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub settings: SettingsFile,
    #[serde(default)]
    pub rules: Vec<RuleSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<GrantSpec>,
}

fn one() -> u32 {
    1
}

impl Default for PolicyFile {
    fn default() -> Self {
        Self {
            version: 1,
            settings: SettingsFile::default(),
            rules: Vec::new(),
            grants: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Decision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ask_timeout_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Fallback>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redact_results: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_tool_change: Option<ToolChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub builtin_ask: Option<BuiltinAsk>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub builtin_allow_skips_prompt: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retention_days: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon_port: Option<u16>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSpec {
    pub id: String,
    pub decision: Decision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(rename = "match")]
    pub matcher: MatchSpec,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GrantSpec {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(rename = "match")]
    pub matcher: MatchSpec,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MatchSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<OneOrMany>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<OneOrMany>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, OneOrMany>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_any: Option<OneOrMany>,
}

/// A YAML field that accepts either `"x"` or `["x", "y"]`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    pub fn as_slice(&self) -> &[String] {
        match self {
            OneOrMany::One(s) => std::slice::from_ref(s),
            OneOrMany::Many(v) => v,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Fallback {
    Allow,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolChange {
    Warn,
    Ask,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BuiltinAsk {
    /// Return `ask` to Claude Code and let it show its own prompt.
    Claude,
    /// Hold the call until it is approved in the Actward dashboard.
    Dashboard,
}

// ---------------------------------------------------------------------------
// Effective settings
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Settings {
    pub default: Decision,
    pub ask_timeout_secs: u64,
    pub fallback: Fallback,
    pub redact_results: bool,
    pub on_tool_change: ToolChange,
    pub builtin_ask: BuiltinAsk,
    pub builtin_allow_skips_prompt: bool,
    pub retention_days: u32,
    pub daemon_port: u16,
}

pub const DEFAULT_PORT: u16 = 7878;

impl Default for Settings {
    fn default() -> Self {
        Self {
            default: Decision::Allow,
            ask_timeout_secs: 120,
            fallback: Fallback::Deny,
            redact_results: true,
            on_tool_change: ToolChange::Warn,
            builtin_ask: BuiltinAsk::Claude,
            builtin_allow_skips_prompt: false,
            retention_days: 30,
            daemon_port: DEFAULT_PORT,
        }
    }
}

impl Settings {
    /// Apply the user's file: any value set wins.
    fn apply_user(&mut self, f: &SettingsFile) {
        if let Some(v) = f.default {
            self.default = v;
        }
        if let Some(v) = f.ask_timeout_secs {
            self.ask_timeout_secs = v;
        }
        if let Some(v) = f.fallback {
            self.fallback = v;
        }
        if let Some(v) = f.redact_results {
            self.redact_results = v;
        }
        if let Some(v) = f.on_tool_change {
            self.on_tool_change = v;
        }
        if let Some(v) = f.builtin_ask {
            self.builtin_ask = v;
        }
        if let Some(v) = f.builtin_allow_skips_prompt {
            self.builtin_allow_skips_prompt = v;
        }
        if let Some(v) = f.retention_days {
            self.retention_days = v;
        }
        if let Some(v) = f.daemon_port {
            self.daemon_port = v;
        }
    }

    /// Apply a project file: it may only make things stricter. Values that
    /// would loosen the user's settings are ignored and reported.
    fn apply_project(&mut self, f: &SettingsFile, ignored: &mut Vec<String>) {
        if let Some(v) = f.default {
            if v >= self.default {
                self.default = v;
            } else {
                ignored.push(format!("default: {v} (looser than {})", self.default));
            }
        }
        if let Some(v) = f.ask_timeout_secs {
            self.ask_timeout_secs = self.ask_timeout_secs.min(v);
        }
        if let Some(v) = f.fallback {
            if v >= self.fallback {
                self.fallback = v;
            } else {
                ignored.push("fallback: allow (looser than deny)".into());
            }
        }
        if let Some(v) = f.redact_results {
            if v || !self.redact_results {
                self.redact_results = v;
            } else {
                ignored.push("redact_results: false".into());
            }
        }
        if let Some(v) = f.on_tool_change {
            if v >= self.on_tool_change {
                self.on_tool_change = v;
            } else {
                ignored.push("on_tool_change (looser than user setting)".into());
            }
        }
        if let Some(v) = f.builtin_ask {
            self.builtin_ask = v;
        }
        if f.builtin_allow_skips_prompt == Some(true) {
            ignored.push("builtin_allow_skips_prompt (user policy only)".into());
        }
        if f.retention_days.is_some() {
            ignored.push("retention_days (user policy only)".into());
        }
        if f.daemon_port.is_some() {
            ignored.push("daemon_port (user policy only)".into());
        }
    }
}

// ---------------------------------------------------------------------------
// Loaded policy
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Layer {
    User,
    Project,
    Grants,
}

#[derive(Debug, Clone)]
pub struct Rule {
    pub id: String,
    pub decision: Decision,
    pub reason: Option<String>,
    pub layer: Layer,
    pub spec: MatchSpec,
    matcher: CompiledMatch,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileInfo {
    pub layer: Layer,
    pub path: PathBuf,
    pub exists: bool,
}

/// The result of evaluating one call.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Evaluation {
    pub decision: Decision,
    /// Ids of every rule that matched (not only the winning one).
    pub rule_ids: Vec<String>,
    /// Reason from the winning rule, if it has one.
    pub reason: Option<String>,
    /// True when no rule matched and `settings.default` was used.
    pub defaulted: bool,
    /// Grant that turned an `ask` into `allow`.
    pub granted_by: Option<String>,
}

impl Evaluation {
    /// The id of the rule that decided the outcome (first of the most
    /// restrictive matches), or `default`.
    pub fn deciding_rule(&self) -> &str {
        if self.defaulted {
            "default"
        } else {
            self.rule_ids
                .first()
                .map(String::as_str)
                .unwrap_or("default")
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Policy {
    pub settings: Settings,
    pub rules: Vec<Rule>,
    pub grants: Vec<Rule>,
    pub files: Vec<FileInfo>,
    /// Project settings that were ignored because they would loosen policy.
    pub ignored_settings: Vec<String>,
}

impl Policy {
    pub fn evaluate(&self, call: &Call<'_>) -> Evaluation {
        let matched: Vec<&Rule> = self
            .rules
            .iter()
            .filter(|r| r.matcher.matches(call))
            .collect();
        let Some(decision) = matched.iter().map(|r| r.decision).max() else {
            return self.apply_grants(
                Evaluation {
                    decision: self.settings.default,
                    rule_ids: Vec::new(),
                    reason: None,
                    defaulted: true,
                    granted_by: None,
                },
                call,
            );
        };
        // Winning rules first so `deciding_rule()` names the one that decided.
        let mut ordered: Vec<&Rule> = matched
            .iter()
            .copied()
            .filter(|r| r.decision == decision)
            .collect();
        ordered.extend(matched.iter().copied().filter(|r| r.decision != decision));
        let reason = ordered.first().and_then(|r| r.reason.clone());
        self.apply_grants(
            Evaluation {
                decision,
                rule_ids: ordered.iter().map(|r| r.id.clone()).collect(),
                reason,
                defaulted: false,
                granted_by: None,
            },
            call,
        )
    }

    fn apply_grants(&self, mut eval: Evaluation, call: &Call<'_>) -> Evaluation {
        if eval.decision == Decision::Ask {
            if let Some(g) = self.grants.iter().find(|g| g.matcher.matches(call)) {
                eval.decision = Decision::Allow;
                eval.granted_by = Some(g.id.clone());
            }
        }
        eval
    }

    /// Parse and compile policy text (used by tests and `policy check`).
    pub fn from_yaml_layers(layers: &[(Layer, &Path, &str)]) -> Result<Self, PolicyError> {
        let mut policy = Policy::default();
        for (layer, path, text) in layers {
            let file = parse_file(path, text)?;
            policy.add_file(*layer, path, file)?;
            policy.files.push(FileInfo {
                layer: *layer,
                path: path.to_path_buf(),
                exists: true,
            });
        }
        Ok(policy)
    }

    fn add_file(&mut self, layer: Layer, path: &Path, file: PolicyFile) -> Result<(), PolicyError> {
        if file.version != 1 {
            return Err(PolicyError::Version {
                path: path.to_path_buf(),
                version: file.version,
            });
        }
        match layer {
            Layer::User => self.settings.apply_user(&file.settings),
            Layer::Project => self
                .settings
                .apply_project(&file.settings, &mut self.ignored_settings),
            Layer::Grants => {}
        }
        let mut seen = std::collections::HashSet::new();
        for spec in file.rules {
            if !seen.insert(spec.id.clone()) {
                return Err(PolicyError::DuplicateId {
                    path: path.to_path_buf(),
                    rule: spec.id,
                });
            }
            if layer == Layer::Grants {
                // A grants file only grants; rules there are ignored.
                continue;
            }
            let matcher = CompiledMatch::compile(&spec.matcher, &spec.id)?;
            self.rules.push(Rule {
                id: spec.id,
                decision: spec.decision,
                reason: spec.reason,
                layer,
                spec: spec.matcher,
                matcher,
            });
        }
        if layer == Layer::Grants {
            for g in file.grants {
                let matcher = CompiledMatch::compile(&g.matcher, &g.id)?;
                self.grants.push(Rule {
                    id: g.id,
                    decision: Decision::Allow,
                    reason: None,
                    layer,
                    spec: g.matcher,
                    matcher,
                });
            }
        }
        Ok(())
    }
}

pub fn parse_file(path: &Path, text: &str) -> Result<PolicyFile, PolicyError> {
    if text.trim().is_empty() {
        return Ok(PolicyFile {
            version: 1,
            ..Default::default()
        });
    }
    serde_yaml_ng::from_str(text).map_err(|e| PolicyError::Parse {
        path: path.to_path_buf(),
        message: e.to_string(),
    })
}

// ---------------------------------------------------------------------------
// Loading from disk with change detection
// ---------------------------------------------------------------------------

/// The policy files that apply to one working directory.
#[derive(Debug, Clone)]
pub struct PolicySources {
    pub user: PathBuf,
    pub project: PathBuf,
    pub grants: PathBuf,
    pub project_root: PathBuf,
}

impl PolicySources {
    pub fn for_cwd(cwd: &Path) -> Self {
        let root = crate::paths::project_root(cwd);
        Self {
            user: crate::paths::user_policy_path(),
            project: crate::paths::project_policy_path(&root),
            grants: crate::paths::grants_path(&root),
            project_root: root,
        }
    }

    fn layers(&self) -> [(Layer, &Path); 3] {
        [
            (Layer::User, &self.user),
            (Layer::Project, &self.project),
            (Layer::Grants, &self.grants),
        ]
    }

    pub fn load(&self) -> Result<Policy, PolicyError> {
        let mut policy = Policy::default();
        for (layer, path) in self.layers() {
            let text = match std::fs::read_to_string(path) {
                Ok(t) => t,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    policy.files.push(FileInfo {
                        layer,
                        path: path.to_path_buf(),
                        exists: false,
                    });
                    continue;
                }
                Err(e) => {
                    return Err(PolicyError::Io {
                        path: path.to_path_buf(),
                        source: e,
                    });
                }
            };
            let file = parse_file(path, &text)?;
            policy.add_file(layer, path, file)?;
            policy.files.push(FileInfo {
                layer,
                path: path.to_path_buf(),
                exists: true,
            });
        }
        Ok(policy)
    }

    fn mtimes(&self) -> Vec<Option<SystemTime>> {
        self.layers()
            .iter()
            .map(|(_, p)| std::fs::metadata(p).and_then(|m| m.modified()).ok())
            .collect()
    }
}

/// Reloads the policy when any of its files changes on disk, so edits take
/// effect without restarting the agent.
#[derive(Debug)]
pub struct PolicyLoader {
    sources: PolicySources,
    mtimes: Vec<Option<SystemTime>>,
    current: Arc<Policy>,
    /// When mtimes were last compared; `None` forces a check on next `get`.
    checked: Option<std::time::Instant>,
}

/// How often the loader looks at file modification times.
const RECHECK: std::time::Duration = std::time::Duration::from_millis(250);

impl PolicyLoader {
    pub fn new(sources: PolicySources) -> Result<Self, PolicyError> {
        let mtimes = sources.mtimes();
        let current = Arc::new(sources.load()?);
        Ok(Self {
            sources,
            mtimes,
            current,
            checked: Some(std::time::Instant::now()),
        })
    }

    pub fn sources(&self) -> &PolicySources {
        &self.sources
    }

    /// The current policy, reloaded if a file changed. If the new version is
    /// invalid the error is returned and the previous policy stays in effect.
    pub fn get(&mut self) -> (Arc<Policy>, Option<PolicyError>) {
        if self.checked.is_some_and(|t| t.elapsed() < RECHECK) {
            return (self.current.clone(), None);
        }
        self.checked = Some(std::time::Instant::now());
        let now = self.sources.mtimes();
        if now != self.mtimes {
            self.mtimes = now;
            match self.sources.load() {
                Ok(p) => self.current = Arc::new(p),
                Err(e) => return (self.current.clone(), Some(e)),
            }
        }
        (self.current.clone(), None)
    }

    /// Look at the files again on the next `get`, skipping the throttle. Used
    /// after an approval, which may have just written a grant: the agent's
    /// next call must see it even if it arrives within milliseconds.
    pub fn invalidate(&mut self) {
        self.checked = None;
    }
}

/// Build a grant that matches exactly this call (used by "Always allow").
pub fn grant_for_call(id: String, created_at: String, call: &Call<'_>) -> GrantSpec {
    let mut matcher = MatchSpec {
        source: Some(call.source),
        tool: Some(OneOrMany::One(escape_glob(call.tool))),
        ..Default::default()
    };
    if let Some(server) = call.server {
        matcher.server = Some(OneOrMany::One(escape_glob(server)));
    }
    // For shell commands, pin the exact command. Other tools are granted
    // for any arguments: re-approving every file path would be useless.
    if call.source == Source::Builtin && call.tool == "Bash" {
        if let Some(cmd) = call.args.get("command").and_then(|v| v.as_str()) {
            matcher.args.insert(
                "command".into(),
                OneOrMany::One(escape_glob(&crate::paths::normalize_path(cmd))),
            );
        }
    }
    GrantSpec {
        id,
        created_at: Some(created_at),
        matcher,
    }
}

fn read_grants_file(path: &Path) -> Result<PolicyFile, PolicyError> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_file(path, &text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(PolicyFile {
            version: 1,
            ..Default::default()
        }),
        Err(e) => Err(PolicyError::Io {
            path: path.to_path_buf(),
            source: e,
        }),
    }
}

fn write_grants_file(path: &Path, file: &PolicyFile) -> Result<(), PolicyError> {
    let yaml = serde_yaml_ng::to_string(file).map_err(|e| PolicyError::Parse {
        path: path.to_path_buf(),
        message: e.to_string(),
    })?;
    let header = "# Remembered approvals written by Actward (\"Always allow\").\n\
                  # Grants answer `ask` decisions only; they never override `deny`.\n\
                  # Remove one with `actward grants --revoke <id>`.\n";
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| PolicyError::Io {
            path: dir.to_path_buf(),
            source: e,
        })?;
    }
    std::fs::write(path, format!("{header}{yaml}")).map_err(|e| PolicyError::Io {
        path: path.to_path_buf(),
        source: e,
    })
}

/// The grants in a grants file; empty when the file does not exist.
pub fn read_grants(path: &Path) -> Result<Vec<GrantSpec>, PolicyError> {
    Ok(read_grants_file(path)?.grants)
}

/// Append a grant to a grants file, creating it if needed.
pub fn append_grant(path: &Path, grant: GrantSpec) -> Result<(), PolicyError> {
    let mut file = read_grants_file(path)?;
    file.grants.retain(|g| g.id != grant.id);
    file.grants.push(grant);
    write_grants_file(path, &file)
}

/// Remove the grant `id` from a grants file, deleting the file when no
/// grants are left. Returns whether a grant was removed. Running agents pick
/// the change up within 250 ms, like any other policy edit.
pub fn remove_grant(path: &Path, id: &str) -> Result<bool, PolicyError> {
    let mut file = read_grants_file(path)?;
    let before = file.grants.len();
    file.grants.retain(|g| g.id != id);
    if file.grants.len() == before {
        return Ok(false);
    }
    if file.grants.is_empty() {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(PolicyError::Io {
                    path: path.to_path_buf(),
                    source: e,
                });
            }
        }
        return Ok(true);
    }
    write_grants_file(path, &file)?;
    Ok(true)
}

#[cfg(test)]
mod tests;
