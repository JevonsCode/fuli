//! Turn a search/fetch tool result into hits without hard-coding one vendor's schema.
//!
//! Both Feishu (`{"data":{"items":[{"title","url","summary","update_time","owner_name"}]}}`)
//! and Notion (`{"results":[{"title","url","highlight","timestamp"}]}`) return JSON text;
//! anything with a web link and a title becomes a hit. Markdown links are the fallback.

use serde_json::Value;

use crate::mcp::client::tool_text;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RawHit {
    pub uri: String,
    pub title: String,
    pub snippet: String,
    pub updated_at: String,
    pub author: String,
}

const URL_KEYS: [&str; 4] = ["url", "uri", "link", "href"];
const TITLE_KEYS: [&str; 3] = ["title", "name", "page_title"];
const SNIPPET_KEYS: [&str; 6] = [
    "summary",
    "highlight",
    "snippet",
    "description",
    "preview",
    "text",
];
const UPDATED_KEYS: [&str; 5] = [
    "update_time",
    "last_edited_time",
    "updated_at",
    "timestamp",
    "edit_time",
];
const AUTHOR_KEYS: [&str; 4] = ["owner_name", "author", "creator", "created_by"];

fn first_str(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn walk(v: &Value, out: &mut Vec<RawHit>) {
    match v {
        Value::Object(obj) => {
            let uri = first_str(obj, &URL_KEYS);
            let title = first_str(obj, &TITLE_KEYS);
            if uri.starts_with("http") && !title.is_empty() {
                if !out.iter().any(|h| h.uri == uri) {
                    out.push(RawHit {
                        uri,
                        title,
                        snippet: first_str(obj, &SNIPPET_KEYS),
                        updated_at: first_str(obj, &UPDATED_KEYS),
                        author: first_str(obj, &AUTHOR_KEYS),
                    });
                }
                return;
            }
            for child in obj.values() {
                walk(child, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|i| walk(i, out)),
        Value::String(s) => {
            // JSON returned as a string inside JSON.
            let t = s.trim_start();
            if (t.starts_with('{') || t.starts_with('['))
                && let Ok(inner) = serde_json::from_str::<Value>(t)
            {
                walk(&inner, out);
            }
        }
        _ => {}
    }
}

fn markdown_links(text: &str, out: &mut Vec<RawHit>) {
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let Some(close) = after.find("](") else { break };
        let title = &after[..close];
        let tail = &after[close + 2..];
        let Some(end) = tail.find(')') else { break };
        let uri = &tail[..end];
        if uri.starts_with("http") && !title.trim().is_empty() && !out.iter().any(|h| h.uri == uri)
        {
            out.push(RawHit {
                uri: uri.to_string(),
                title: title.trim().to_string(),
                ..Default::default()
            });
        }
        rest = &tail[end..];
    }
}

pub fn extract_hits(result: &Value) -> Vec<RawHit> {
    let mut out = Vec::new();
    if let Some(sc) = result.get("structuredContent") {
        walk(sc, &mut out);
    }
    if out.is_empty() {
        let text = tool_text(result);
        match serde_json::from_str::<Value>(text.trim()) {
            Ok(v) => walk(&v, &mut out),
            Err(_) => markdown_links(&text, &mut out),
        }
    }
    out
}

/// Title + body of a fetched page. Prefers JSON fields, else the plain text.
pub fn extract_doc(result: &Value) -> (String, String) {
    let text = tool_text(result);
    if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(text.trim()) {
        let title = first_str(&obj, &TITLE_KEYS);
        let body = ["markdown", "content", "text", "body"]
            .iter()
            .find_map(|k| obj.get(*k).and_then(Value::as_str))
            .unwrap_or_default()
            .to_string();
        if !body.is_empty() {
            return (title, body);
        }
    }
    let title = text
        .lines()
        .map(|l| l.trim().trim_start_matches('#').trim())
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .to_string();
    (title, text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text_result(s: &str) -> Value {
        json!({ "content": [{ "type": "text", "text": s }] })
    }

    #[test]
    fn reads_feishu_search_doc_shape() {
        let feishu = json!({"code":0,"data":{"has_more":true,"items":[
            {"doc_type":"DOCX","id":"Am2","owner_name":"周光明","summary":"多集群自动发布模板",
             "title":"生产发布流程","update_time":"2025-08-28T14:42+08:00",
             "url":"https://x.larkenterprise.com/wiki/Am2"}]},"msg":"success"});
        let hits = extract_hits(&text_result(&feishu.to_string()));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "生产发布流程");
        assert_eq!(hits[0].author, "周光明");
        assert_eq!(hits[0].snippet, "多集群自动发布模板");
    }

    #[test]
    fn reads_notion_search_shape_structured_and_markdown_fallback() {
        let notion = json!({"results":[{"id":"1","title":"Q3 Roadmap","url":"https://www.notion.so/q3-1",
            "highlight":"ship search","timestamp":"2026-01-01"}],"type":"workspace_search"});
        let r = json!({ "structuredContent": notion, "content": [] });
        let hits = extract_hits(&r);
        assert_eq!(hits[0].uri, "https://www.notion.so/q3-1");
        assert_eq!(hits[0].snippet, "ship search");

        let md = text_result("Found:\n- [发版](https://a.b/c) and [x](not-a-url)\n");
        let hits = extract_hits(&md);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "发版");
    }

    #[test]
    fn doc_extraction_prefers_json_body() {
        let (t, b) = extract_doc(&text_result(r#"{"title":"T","markdown":"正文"}"#));
        assert_eq!((t.as_str(), b.as_str()), ("T", "正文"));
        let (t, b) = extract_doc(&text_result("# 标题\n内容"));
        assert_eq!(t, "标题");
        assert!(b.contains("内容"));
    }
}
