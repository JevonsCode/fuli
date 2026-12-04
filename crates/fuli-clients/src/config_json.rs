//! Reading and writing JSON config files that belong to the person: FULI only adds or removes
//! its own keys and entries and leaves everything else as it was.
//!
//! Note: `serde_json` here keeps object keys sorted, so a rewritten file may list keys in a
//! different order than before (values are unchanged).

use std::path::Path;

use serde_json::{Map, Value};

use crate::ClientError;
use crate::setup_plan::{SetupPlan, read_optional};

/// The file's root object; an empty or missing file is an empty object.
pub(crate) fn parse_object(
    path: &Path,
    raw: Option<&str>,
) -> Result<Map<String, Value>, ClientError> {
    let raw = raw.unwrap_or("");
    if raw.trim().is_empty() {
        return Ok(Map::new());
    }
    let v: Value = serde_json::from_str(raw).map_err(|e| ClientError::InvalidConfig {
        path: path.to_path_buf(),
        reason: e.to_string(),
    })?;
    match v {
        Value::Object(m) => Ok(m),
        _ => Err(ClientError::InvalidConfig {
            path: path.to_path_buf(),
            reason: "root is not a JSON object".into(),
        }),
    }
}

/// The new content, or the old content unchanged when the object did not change (so a file
/// FULI does not need to touch keeps its exact bytes).
pub(crate) fn render(
    raw: Option<&str>,
    original: &Map<String, Value>,
    updated: Map<String, Value>,
) -> Option<String> {
    if raw.is_some() && original == &updated {
        return raw.map(str::to_string);
    }
    let pretty = serde_json::to_string_pretty(&Value::Object(updated)).unwrap_or_default();
    Some(format!("{pretty}\n"))
}

/// Plans one edit of a JSON config file; `only_if_present` skips a missing file (removal never
/// creates a file).
pub(crate) fn plan_edit(
    plan: &mut SetupPlan,
    path: &Path,
    only_if_present: bool,
    change: impl FnOnce(&Path, &mut Map<String, Value>) -> Result<(), ClientError>,
) -> Result<(), ClientError> {
    let raw = read_optional(path)?;
    if only_if_present && raw.is_none() {
        return Ok(());
    }
    let root = parse_object(path, raw.as_deref())?;
    let mut updated = root.clone();
    change(path, &mut updated)?;
    let after = render(raw.as_deref(), &root, updated);
    plan.change_file(path.to_path_buf(), raw, after);
    Ok(())
}

/// `root[key]` as an object, created when missing.
pub(crate) fn object_entry<'a>(
    path: &Path,
    root: &'a mut Map<String, Value>,
    key: &str,
) -> Result<&'a mut Map<String, Value>, ClientError> {
    root.entry(key)
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| ClientError::InvalidConfig {
            path: path.to_path_buf(),
            reason: format!("{key} is not a JSON object"),
        })
}

/// `map[key]` as a list, created when missing.
pub(crate) fn array_entry<'a>(
    path: &Path,
    map: &'a mut Map<String, Value>,
    key: &str,
) -> Result<&'a mut Vec<Value>, ClientError> {
    map.entry(key)
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| ClientError::InvalidConfig {
            path: path.to_path_buf(),
            reason: format!("{key} is not a list"),
        })
}

/// Makes `entries` hold exactly one of FULI's entries, equal to `desired`, keeping its place
/// and every entry FULI did not add.
pub(crate) fn upsert_own_entry(
    entries: &mut Vec<Value>,
    is_ours: impl Fn(&Value) -> bool,
    desired: Value,
) {
    match entries.iter().position(&is_ours) {
        Some(at) => {
            entries[at] = desired;
            let mut i = 0;
            entries.retain(|e| {
                let keep = i == at || !is_ours(e);
                i += 1;
                keep
            });
        }
        None => entries.push(desired),
    }
}

/// Removes FULI's entries; returns whether any were removed.
pub(crate) fn remove_own_entries(
    entries: &mut Vec<Value>,
    is_ours: impl Fn(&Value) -> bool,
) -> bool {
    let before = entries.len();
    entries.retain(|e| !is_ours(e));
    entries.len() != before
}

/// Sets `section[name] = spec` (the section is created when missing).
pub(crate) fn upsert_server(
    path: &Path,
    root: &mut Map<String, Value>,
    section: &str,
    name: &str,
    spec: Value,
) -> Result<(), ClientError> {
    object_entry(path, root, section)?.insert(name.into(), spec);
    Ok(())
}

/// Removes `section[name]`; drops the section too when that left it empty.
pub(crate) fn remove_server(root: &mut Map<String, Value>, section: &str, name: &str) {
    let emptied = match root.get_mut(section).and_then(Value::as_object_mut) {
        Some(sec) => sec.remove(name).is_some() && sec.is_empty(),
        None => false,
    };
    if emptied {
        root.remove(section);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn own_entry_is_replaced_in_place_and_duplicates_dropped() {
        let ours = |v: &Value| v["own"] == true;
        let mut entries = vec![
            json!({"own": true, "v": 1}),
            json!({"own": false}),
            json!({"own": true, "v": 2}),
        ];
        upsert_own_entry(&mut entries, ours, json!({"own": true, "v": 3}));
        assert_eq!(
            entries,
            vec![json!({"own": true, "v": 3}), json!({"own": false})]
        );
        assert!(remove_own_entries(&mut entries, ours));
        assert_eq!(entries, vec![json!({"own": false})]);
        assert!(!remove_own_entries(&mut entries, ours));
    }

    #[test]
    fn unchanged_objects_keep_their_exact_bytes() {
        let raw = "{ \"b\": 1,   \"a\": 2 }";
        let m = parse_object(Path::new("x"), Some(raw)).unwrap();
        assert_eq!(render(Some(raw), &m, m.clone()).as_deref(), Some(raw));
        assert!(parse_object(Path::new("x"), Some("[1]")).is_err());
        assert!(parse_object(Path::new("x"), Some("{oops")).is_err());
        assert!(parse_object(Path::new("x"), None).unwrap().is_empty());
    }
}
