//! Argument checking that mirrors obsidian-mcp's zod schemas (strict objects,
//! defaults, limits), with the same message format for the common cases:
//! `Input validation error: Invalid arguments for tool <name>: <field>: <message>`.

use crate::error::{CallError, ToolResult};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub struct Args<'a> {
    pub tool: &'a str,
    map: Map<String, Value>,
}

fn is_etag(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

const ETAG_MSG: &str =
    "Revision etag must be the 64-character lowercase SHA-256 value returned by a read.";

impl<'a> Args<'a> {
    pub fn new(tool: &'a str, value: &Value, allowed: &[&str]) -> ToolResult<Self> {
        let map = match value {
            Value::Object(m) => m.clone(),
            Value::Null => Map::new(),
            _ => return Err(invalid(tool, "Expected an object of arguments.")),
        };
        if let Some(k) = map.keys().find(|k| !allowed.contains(&k.as_str())) {
            return Err(invalid(tool, &format!("Unrecognized key: \"{k}\"")));
        }
        Ok(Self { tool, map })
    }

    pub fn fail(&self, field: &str, message: &str) -> CallError {
        invalid(self.tool, &format!("{field}: {message}"))
    }

    fn get(&self, key: &str) -> Option<&Value> {
        self.map.get(key).filter(|v| !v.is_null())
    }

    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// A required string with length limits (counted in UTF-16 units, like JavaScript).
    pub fn string(&self, key: &str, missing: &str, min: usize, max: usize) -> ToolResult<String> {
        match self.get(key) {
            None => Err(self.fail(key, missing)),
            Some(Value::String(s)) => {
                let len = s.encode_utf16().count();
                if len < min {
                    Err(self.fail(key, &format!("{key} cannot be empty.")))
                } else if len > max {
                    Err(self.fail(key, &format!("{key} must be at most {max} characters.")))
                } else {
                    Ok(s.clone())
                }
            }
            Some(_) => Err(self.fail(key, &format!("{key} must be a string."))),
        }
    }

    pub fn opt_string(&self, key: &str, max: usize) -> ToolResult<Option<String>> {
        match self.get(key) {
            None => Ok(None),
            Some(_) => self.string(key, "", 0, max).map(Some),
        }
    }

    pub fn vault(&self) -> ToolResult<String> {
        match self.get("vault") {
            None => Err(self.fail(
                "vault",
                "Vault id is required; call obsidian_list_vaults to discover valid ids.",
            )),
            Some(Value::String(s)) if s.is_empty() => Err(self.fail(
                "vault",
                "Vault id cannot be empty; call obsidian_list_vaults to discover valid ids.",
            )),
            Some(Value::String(s)) if s.chars().count() > 64 => {
                Err(self.fail("vault", "Vault id must be at most 64 characters."))
            }
            Some(Value::String(s)) => Ok(s.clone()),
            Some(_) => Err(self.fail(
                "vault",
                "Vault id must be a string returned by obsidian_list_vaults.",
            )),
        }
    }

    /// A vault-relative path field (`relativePathSchema`).
    pub fn path(&self, key: &str) -> ToolResult<String> {
        match self.get(key) {
            None => Err(self.fail(
                key,
                "Path is required and must be relative to the vault root.",
            )),
            Some(Value::String(s)) if s.is_empty() => Err(self.fail(key, "Path cannot be empty.")),
            Some(Value::String(s)) if s.encode_utf16().count() > 4096 => {
                Err(self.fail(key, "Path must be at most 4096 characters."))
            }
            Some(Value::String(s)) => Ok(s.clone()),
            Some(_) => Err(self.fail(key, "Path must be a string relative to the vault root.")),
        }
    }

    pub fn opt_path(&self, key: &str) -> ToolResult<Option<String>> {
        if self.has(key) {
            self.path(key).map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn bool_or(&self, key: &str, default: bool) -> ToolResult<bool> {
        match self.get(key) {
            None => Ok(default),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(self.fail(key, &format!("{key} must be true or false."))),
        }
    }

    pub fn int_or(&self, key: &str, default: u64, min: u64, max: u64) -> ToolResult<u64> {
        match self.get(key) {
            None => Ok(default),
            Some(v) => {
                let n = v
                    .as_f64()
                    .ok_or_else(|| self.fail(key, &format!("{key} must be an integer.")))?;
                if n.fract() != 0.0 {
                    return Err(self.fail(key, &format!("{key} must be a whole number.")));
                }
                if n < min as f64 {
                    return Err(self.fail(key, &format!("{key} must be at least {min}.")));
                }
                if n > max as f64 {
                    return Err(self.fail(key, &format!("{key} cannot exceed {max}.")));
                }
                Ok(n as u64)
            }
        }
    }

    /// One of `allowed`, or `default` when absent (`None` default means required).
    pub fn choice(&self, key: &str, allowed: &[&str], default: Option<&str>) -> ToolResult<String> {
        let names = allowed
            .iter()
            .map(|a| format!("'{a}'"))
            .collect::<Vec<_>>()
            .join(", ");
        match self.get(key) {
            None => default
                .map(str::to_string)
                .ok_or_else(|| self.fail(key, &format!("{key} must be one of {names}."))),
            Some(Value::String(s)) if allowed.contains(&s.as_str()) => Ok(s.clone()),
            Some(_) => Err(self.fail(key, &format!("{key} must be one of {names}."))),
        }
    }

    pub fn opt_etag(&self, key: &str) -> ToolResult<Option<String>> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::String(s)) if is_etag(s) => Ok(Some(s.clone())),
            Some(_) => Err(self.fail(key, ETAG_MSG)),
        }
    }

    pub fn etag_map(&self, key: &str) -> ToolResult<Option<BTreeMap<String, String>>> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Object(m)) => {
                let mut out = BTreeMap::new();
                for (k, v) in m {
                    match v.as_str() {
                        Some(s) if is_etag(s) => {
                            out.insert(k.clone(), s.to_string());
                        }
                        _ => return Err(self.fail(&format!("{key}.{k}"), ETAG_MSG)),
                    }
                }
                Ok(Some(out))
            }
            Some(_) => Err(self.fail(key, &format!("{key} must be an object of path to etag."))),
        }
    }

    /// A list of strings with per-item and total limits.
    pub fn strings(
        &self,
        key: &str,
        max_items: usize,
        item_max: usize,
    ) -> ToolResult<Option<Vec<String>>> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::Array(items)) => {
                if items.len() > max_items {
                    return Err(
                        self.fail(key, &format!("At most {max_items} {key} may be supplied."))
                    );
                }
                let mut out = Vec::with_capacity(items.len());
                for (i, item) in items.iter().enumerate() {
                    match item.as_str() {
                        Some(s) if !s.is_empty() && s.encode_utf16().count() <= item_max => {
                            out.push(s.to_string())
                        }
                        Some(_) => {
                            return Err(self.fail(
                                &format!("{key}.{i}"),
                                &format!("Each entry in {key} must be 1-{item_max} characters."),
                            ));
                        }
                        None => {
                            return Err(self.fail(
                                &format!("{key}.{i}"),
                                &format!("Each entry in {key} must be a string."),
                            ));
                        }
                    }
                }
                Ok(Some(out))
            }
            Some(_) => Err(self.fail(key, &format!("{key} must be an array of strings."))),
        }
    }
}

pub fn invalid(tool: &str, detail: &str) -> CallError {
    CallError::Invalid(format!(
        "Input validation error: Invalid arguments for tool {tool}: {detail}"
    ))
}
