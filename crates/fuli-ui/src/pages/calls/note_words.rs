//! The service writes each call's one-line note in English ("row opened", "3 found,
//! partial"). The call log shows it in the person's language: the notes the service is
//! known to write are put into Chinese here, and one this table does not know is shown as
//! written rather than dropped.

use fuli_ui_kit::Locale;

/// English note → Chinese, with `{}` standing for a name, a number or one of [`WORDS`].
/// Listed with the more exact shapes first: the first one that fits is used.
const NOTES: &[(&str, &str)] = &[
    // prompts
    (
        "turn recorded, entry lines added",
        "记下这一轮，并带上了开场提示",
    ),
    ("turn recorded", "记下这一轮"),
    (
        "entry lines added, recording paused",
        "带上了开场提示，这段对话暂停记录",
    ),
    ("recording paused", "这段对话暂停记录"),
    // board
    ("row was already open", "这件事已经开着"),
    ("row opened", "开了一件事"),
    ("row is {}", "状态改成「{}」"),
    ("work done", "做完了"),
    ("checkpoint saved", "存了进度"),
    ("{} rows", "{} 件事"),
    // looking up and saving
    ("{} found, {}", "找到 {} 条，{}"),
    ("{} found", "找到 {} 条"),
    ("read one {}", "读了一条{}"),
    ("{} waits for the person", "{}等你点头"),
    ("{} in effect", "{}已生效"),
    ("note for {}", "给 {} 留了一条笔记"),
    // messages
    ("{} open, {} new", "{} 条没处理，其中 {} 条新的"),
    ("to {}", "发给 {}"),
    ("answered", "回复了"),
    ("started", "开始了"),
    // suggestions
    ("{} approved", "同意了：{}"),
    ("{} rejected", "不要：{}"),
    ("{} waits again", "重新等你点头：{}"),
    ("{} taken back", "撤销了：{}"),
    ("applied", "已生效"),
    // bots and projects
    ("bot {} made", "新建 Bot {}"),
    ("bot {} erased", "删掉 Bot {}"),
    ("bot updated", "改了 Bot"),
    ("bot retired", "Bot 停用"),
    ("bot brought back", "Bot 恢复"),
    ("session is now {}", "这段对话现在是 {}"),
    ("session is {}", "这段对话：{}"),
    ("project {} made", "新建项目 {}"),
    ("project {} erased", "删掉项目 {}"),
    ("project updated", "改了项目"),
    ("project put away", "项目收起来了"),
    ("project brought back", "项目恢复"),
    ("added to {}", "加进了 {}"),
    ("folder taken off", "移走了一个文件夹"),
    ("no bot on {}", "{} 里没有 Bot 接这段对话"),
    ("{} outside any project", "{}，不在任何项目里"),
    ("outside any project", "不在任何项目里"),
    ("{} on {}", "{} 在 {}"),
    ("{} off {}", "{} 离开 {}"),
    // memory
    ("knowledge corrected", "改了一条知识"),
    ("knowledge retired", "一条知识不再用"),
    ("knowledge restored", "一条知识恢复"),
    ("habit switched off", "一条习惯关掉"),
    ("habit switched on", "一条习惯打开"),
    ("workflow retired", "一个做事流程不再用"),
    ("workflow offered", "提了一个做事流程"),
    ("note erased", "删掉一条笔记"),
    ("{} erased, {} marked", "删掉 {} 条，{} 条标记待看"),
    ("{} changed", "改了设置 {}"),
];

/// The words the service puts inside a note.
const WORDS: &[(&str, &str)] = &[
    ("doing", "进行中"),
    ("waiting_you", "等你拍板"),
    ("paused", "暂停"),
    ("done", "已完成"),
    ("sufficient", "够用"),
    ("partial", "不全"),
    ("insufficient", "不够用"),
    ("conflicting", "互相矛盾"),
    ("knowledge", "知识"),
    ("habit", "习惯"),
    ("workflow", "做事流程"),
    ("note", "笔记"),
    ("add_knowledge", "记一条知识"),
    ("update_knowledge", "改一条知识"),
    ("retire_knowledge", "一条知识不再用"),
    ("add_habit", "记一条习惯"),
    ("promote_habit", "把习惯用到所有项目"),
    ("add_workflow", "记一个做事流程"),
    ("flag_conflict", "两条记忆对不上"),
    ("normal", "正常记录"),
    ("capture_paused", "暂停记录"),
    ("disabled", "不用 FULI"),
];

/// The note in the person's language.
pub fn in_words(note: &str, l: Locale) -> String {
    if l != Locale::ZhCn {
        return note.to_string();
    }
    NOTES
        .iter()
        .find_map(|(shape, said)| Some(fill(said, &fit(shape, note)?)))
        .unwrap_or_else(|| note.to_string())
}

/// What stands in the `{}` places of `shape` when `note` has that shape.
fn fit<'a>(shape: &str, note: &'a str) -> Option<Vec<&'a str>> {
    let mut fixed = shape.split("{}");
    let mut rest = note.strip_prefix(fixed.next()?)?;
    let mut held = Vec::new();
    let mut fixed = fixed.peekable();
    while let Some(part) = fixed.next() {
        let at = match (part.is_empty(), fixed.peek()) {
            // The last place takes everything that is left.
            (true, None) => rest.len(),
            (true, Some(_)) => return None,
            // The text after the last place must end the note.
            (false, None) => rest.strip_suffix(part).map(str::len)?,
            (false, Some(_)) => rest.find(part)?,
        };
        if at == 0 {
            return None;
        }
        held.push(&rest[..at]);
        rest = &rest[at + part.len()..];
    }
    rest.is_empty().then_some(held)
}

fn fill(said: &str, held: &[&str]) -> String {
    let mut held = held.iter();
    let mut out = String::new();
    for (i, part) in said.split("{}").enumerate() {
        if i > 0 {
            let value = held.next().copied().unwrap_or_default();
            out.push_str(word(value));
        }
        out.push_str(part);
    }
    out
}

fn word(value: &str) -> &str {
    WORDS
        .iter()
        .find(|(en, _)| *en == value)
        .map_or(value, |(_, zh)| zh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_notes_read_in_chinese_and_unknown_ones_stay_as_written() {
        let zh = |note| in_words(note, Locale::ZhCn);
        assert_eq!(zh("row opened"), "开了一件事");
        assert_eq!(zh("row is waiting_you"), "状态改成「等你拍板」");
        assert_eq!(zh("3 found, partial"), "找到 3 条，不全");
        assert_eq!(zh("2 found"), "找到 2 条");
        assert_eq!(zh("knowledge waits for the person"), "知识等你点头");
        assert_eq!(zh("add_knowledge approved"), "同意了：记一条知识");
        assert_eq!(zh("to Mira"), "发给 Mira");
        assert_eq!(zh("2 open, 1 new"), "2 条没处理，其中 1 条新的");
        assert_eq!(zh("Mira on 茶杯小店"), "Mira 在 茶杯小店");
        assert_eq!(zh("bot Mira made"), "新建 Bot Mira");
        assert_eq!(zh("tidy.auto changed"), "改了设置 tidy.auto");
        assert_eq!(
            zh("something new the table has not met"),
            "something new the table has not met"
        );
        assert_eq!(zh(""), "");
        assert_eq!(in_words("row opened", Locale::EnUs), "row opened");
    }

    #[test]
    fn a_shape_only_fits_a_whole_note() {
        assert_eq!(fit("row is {}", "row is done"), Some(vec!["done"]));
        assert_eq!(fit("row is {}", "row is "), None);
        assert_eq!(fit("{} found", "3 found, partial"), None);
        assert_eq!(fit("{} on {}", "A on B"), Some(vec!["A", "B"]));
        assert_eq!(fit("answered", "answered twice"), None);
    }
}
