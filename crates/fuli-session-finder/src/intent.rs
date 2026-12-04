//! Detects "where did I work on X" questions and strips the question words, leaving the
//! topic to search for.
//!
//! A bare "在哪" is not enough ("配置文件在哪" asks for a file); it must come with a sign of
//! past work ("之前", "做的", "开发", ...) or name sessions/clients directly ("哪个会话").

/// Phrases that on their own mean "find the session".
const STRONG: &[&str] = &[
    "哪个会话",
    "哪个对话",
    "哪个窗口",
    "哪个客户端",
    "哪个工具里",
    "哪个 agent",
    "在哪个会话",
    "找一下之前的会话",
    "where did i",
    "which session",
    "which chat",
    "where was i working",
    "find the session",
    "find my session",
];

const WHERE: [&str; 3] = ["在哪", "哪里", "哪儿"];

const PAST_WORK: [&str; 16] = [
    "之前",
    "以前",
    "上次",
    "前几天",
    "昨天",
    "上周",
    "做过",
    "开发",
    "做的",
    "写的",
    "弄的",
    "改的",
    "聊的",
    "讨论",
    "搞的",
    "干的",
];

/// Words removed from the query before searching (longest first so "之前在哪" goes whole).
const STRIP: &[&str] = &[
    "是在哪个会话里",
    "在哪个会话里",
    "在哪个会话",
    "里做的",
    "之前我在哪里",
    "之前我在哪",
    "之前在哪里",
    "之前在哪",
    "我之前在哪",
    "我在哪里",
    "我在哪",
    "哪个客户端",
    "哪个会话",
    "哪个对话",
    "哪个窗口",
    "哪个工具里",
    "在哪里",
    "在哪个",
    "在哪",
    "哪里",
    "哪儿",
    "开发的",
    "做过的",
    "做的",
    "写的",
    "弄的",
    "改的",
    "搞的",
    "干的",
    "相关的",
    "相关",
    "之前",
    "以前",
    "上次",
    "的会话",
    "帮我找",
    "找一下",
    "where did i",
    "which session",
    "which chat",
    "work on",
    "worked on",
    "where was i working on",
    "?",
];

/// `Some(topic)` when `text` asks where earlier work happened; the topic has the question
/// words removed (it may be empty: "我之前在哪个会话？").
pub fn detect_find_intent(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let strong = STRONG.iter().any(|p| lower.contains(p));
    let wherey =
        WHERE.iter().any(|p| lower.contains(p)) && PAST_WORK.iter().any(|p| lower.contains(p));
    if !strong && !wherey {
        return None;
    }
    let mut topic = lower;
    for w in STRIP {
        topic = topic.replace(w, " ");
    }
    let topic = topic
        .split(|c: char| c.is_whitespace() || "？?，,。.！!：:".contains(c))
        .filter(|s| !s.is_empty() && !["我", "的", "了", "吗", "呢", "i", "the"].contains(s))
        .collect::<Vec<_>>()
        .join(" ");
    Some(topic)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_find_questions_and_extracts_topic() {
        assert_eq!(
            detect_find_intent("之前我在哪开发的 GPUI 标题栏相关的？").as_deref(),
            Some("gpui 标题栏")
        );
        assert_eq!(
            detect_find_intent("圆桌超时是在哪个会话里做的").as_deref(),
            Some("圆桌超时")
        );
        assert_eq!(
            detect_find_intent("Where did I work on the session finder?").as_deref(),
            Some("session finder")
        );
        assert_eq!(
            detect_find_intent("我上次在哪里改的登录页").as_deref(),
            Some("登录页")
        );
    }

    #[test]
    fn ignores_ordinary_where_questions() {
        assert_eq!(detect_find_intent("配置文件在哪"), None);
        assert_eq!(detect_find_intent("帮我修一下登录页"), None);
        assert_eq!(detect_find_intent("where is the config file"), None);
    }
}
