//! Compiled rule matchers.

use super::{MatchSpec, OneOrMany, PolicyError};
use crate::event::Source;
use crate::paths::normalize_path;
use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};
use serde_json::Value;

/// One call to evaluate.
#[derive(Debug, Clone, Copy)]
pub struct Call<'a> {
    pub source: Source,
    /// MCP server name (`--name` of `agentgate run`). `None` for built-ins.
    pub server: Option<&'a str>,
    pub tool: &'a str,
    pub args: &'a Value,
}

#[derive(Debug, Clone)]
pub struct CompiledMatch {
    source: Option<Source>,
    server: Option<GlobSet>,
    tool: Option<GlobSet>,
    args: Vec<(Vec<String>, GlobSet)>,
    args_any: Option<GlobSet>,
}

impl CompiledMatch {
    pub fn compile(spec: &MatchSpec, rule_id: &str) -> Result<Self, PolicyError> {
        let set = |field: &str, v: &OneOrMany| build_set(v.as_slice(), rule_id, field);
        Ok(Self {
            source: spec.source,
            server: spec.server.as_ref().map(|v| set("server", v)).transpose()?,
            tool: spec.tool.as_ref().map(|v| set("tool", v)).transpose()?,
            args: spec
                .args
                .iter()
                .map(|(path, globs)| {
                    let parts = path.split('.').map(str::to_owned).collect();
                    Ok((parts, set(&format!("args.{path}"), globs)?))
                })
                .collect::<Result<_, PolicyError>>()?,
            args_any: spec
                .args_any
                .as_ref()
                .map(|v| set("args_any", v))
                .transpose()?,
        })
    }

    pub fn matches(&self, call: &Call<'_>) -> bool {
        if let Some(src) = self.source {
            if src != call.source {
                return false;
            }
        }
        if let Some(servers) = &self.server {
            // A rule that names servers never matches built-in tools.
            match call.server {
                Some(s) if servers.is_match(s) => {}
                _ => return false,
            }
        }
        if let Some(tools) = &self.tool {
            if !tools.is_match(call.tool) {
                return false;
            }
        }
        for (path, globs) in &self.args {
            let Some(value) = lookup(call.args, path) else {
                return false;
            };
            if !any_string(value, &mut |s| globs.is_match(normalize_path(s))) {
                return false;
            }
        }
        if let Some(globs) = &self.args_any {
            if !any_string(call.args, &mut |s| globs.is_match(normalize_path(s))) {
                return false;
            }
        }
        true
    }
}

fn build_set(patterns: &[String], rule_id: &str, field: &str) -> Result<GlobSet, PolicyError> {
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        b.add(compile_glob(p).map_err(|e| PolicyError::BadGlob {
            rule: rule_id.to_owned(),
            field: field.to_owned(),
            pattern: p.clone(),
            message: e.to_string(),
        })?);
    }
    b.build().map_err(|e| PolicyError::BadGlob {
        rule: rule_id.to_owned(),
        field: field.to_owned(),
        pattern: patterns.join(", "),
        message: e.to_string(),
    })
}

/// `*` matches across `/` (so `*rm -rf*` matches whole commands), patterns
/// starting with `~/` expand to the user's home, and matching is
/// case-insensitive on Windows.
pub fn compile_glob(pattern: &str) -> Result<Glob, globset::Error> {
    let mut p = normalize_path(pattern);
    if let Some(rest) = p.strip_prefix("~/") {
        let home = normalize_path(&crate::paths::user_home().to_string_lossy());
        p = format!("{}/{}", escape_glob(home.trim_end_matches('/')), rest);
    }
    GlobBuilder::new(&p)
        .literal_separator(false)
        .case_insensitive(cfg!(windows))
        .backslash_escape(false)
        .build()
}

/// Escape glob metacharacters so `s` matches only itself.
pub fn escape_glob(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '*' | '?' | '[' | ']' | '{' | '}' => {
                out.push('[');
                out.push(c);
                out.push(']');
            }
            _ => out.push(c),
        }
    }
    out
}

fn lookup<'v>(value: &'v Value, path: &[String]) -> Option<&'v Value> {
    let mut cur = value;
    for key in path {
        cur = match cur {
            Value::Object(map) => map.get(key)?,
            Value::Array(items) => items.get(key.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// Does `f` return true for any scalar found in `value` (recursively)?
/// Numbers and booleans are matched by their JSON text.
fn any_string(value: &Value, f: &mut dyn FnMut(&str) -> bool) -> bool {
    match value {
        Value::String(s) => f(s),
        Value::Number(n) => f(&n.to_string()),
        Value::Bool(b) => f(if *b { "true" } else { "false" }),
        Value::Array(items) => items.iter().any(|v| any_string(v, f)),
        Value::Object(map) => map.values().any(|v| any_string(v, f)),
        Value::Null => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn star_crosses_slashes() {
        let g = compile_glob("*rm -rf*").unwrap().compile_matcher();
        assert!(g.is_match("cd /tmp && rm -rf /var/x"));
        let g = compile_glob("**/.ssh/**").unwrap().compile_matcher();
        assert!(g.is_match("/home/me/.ssh/id_rsa"));
        assert!(g.is_match("C:/Users/me/.ssh/config"));
        assert!(!g.is_match("/home/me/ssh/id_rsa"));
    }

    #[test]
    fn escaped_globs_match_literally() {
        let g = compile_glob(&escape_glob("ls [a]*{x}?"))
            .unwrap()
            .compile_matcher();
        assert!(g.is_match("ls [a]*{x}?"));
        assert!(!g.is_match("ls a"));
    }
}
