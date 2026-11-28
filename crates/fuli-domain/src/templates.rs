//! Built-in FULI Bot starting points. A template only sets up structure: an empty
//! workbench (named slots to fill in) and, except for Blank, a reusable workflow.
//! It never contains real work. Copy is bilingual and picked by the Bot's `reply_lang`.

/// Copy for one language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TemplateCopy {
    pub name: &'static str,
    pub workbench_title: &'static str,
    pub slots: &'static [&'static str],
    pub workflow_title: &'static str,
    pub steps: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotTemplate {
    pub id: &'static str,
    pub zh: TemplateCopy,
    pub en: TemplateCopy,
}

pub const DEFAULT_TEMPLATE_ID: &str = "blank";

pub const BOT_TEMPLATES: &[BotTemplate] = &[
    BotTemplate {
        id: "coding",
        zh: TemplateCopy {
            name: "写代码",
            workbench_title: "写代码工作台",
            slots: &["当前分支", "待办", "测试结果"],
            workflow_title: "写代码流程",
            steps: &["读需求", "改代码", "跑测试", "提交"],
        },
        en: TemplateCopy {
            name: "Coding",
            workbench_title: "Coding workbench",
            slots: &["Current branch", "To-dos", "Test results"],
            workflow_title: "Coding workflow",
            steps: &[
                "Read the requirements",
                "Change the code",
                "Run the tests",
                "Commit",
            ],
        },
    },
    BotTemplate {
        id: "debugging",
        zh: TemplateCopy {
            name: "查问题",
            workbench_title: "查问题工作台",
            slots: &["现象", "复现步骤", "日志", "结论"],
            workflow_title: "查问题流程",
            steps: &["收集现象", "复现", "定位", "修复", "回归验证"],
        },
        en: TemplateCopy {
            name: "Debugging",
            workbench_title: "Debugging workbench",
            slots: &["Symptom", "Repro steps", "Logs", "Conclusion"],
            workflow_title: "Debugging workflow",
            steps: &["Collect", "Reproduce", "Locate", "Fix", "Regression check"],
        },
    },
    BotTemplate {
        id: "writing",
        zh: TemplateCopy {
            name: "写文档",
            workbench_title: "写文档工作台",
            slots: &["大纲", "参考资料", "待确认的问题"],
            workflow_title: "写文档流程",
            steps: &["列大纲", "写正文", "自己检查一遍", "发布"],
        },
        en: TemplateCopy {
            name: "Writing",
            workbench_title: "Writing workbench",
            slots: &["Outline", "References", "Open questions"],
            workflow_title: "Writing workflow",
            steps: &["Outline", "Write", "Self-review", "Publish"],
        },
    },
    BotTemplate {
        id: "research",
        zh: TemplateCopy {
            name: "调研",
            workbench_title: "调研工作台",
            slots: &["要回答的问题", "资料来源", "结论"],
            workflow_title: "调研流程",
            steps: &["提出问题", "收集资料", "对比", "下结论"],
        },
        en: TemplateCopy {
            name: "Research",
            workbench_title: "Research workbench",
            slots: &["Question", "Sources", "Conclusion"],
            workflow_title: "Research workflow",
            steps: &["Ask", "Gather", "Compare", "Conclude"],
        },
    },
    BotTemplate {
        id: "blank",
        zh: TemplateCopy {
            name: "空白",
            workbench_title: "待办",
            slots: &["待办"],
            workflow_title: "",
            steps: &[],
        },
        en: TemplateCopy {
            name: "Blank",
            workbench_title: "To-dos",
            slots: &["To-dos"],
            workflow_title: "",
            steps: &[],
        },
    },
];

pub fn find_template(id: &str) -> Option<&'static BotTemplate> {
    let id = id.trim();
    BOT_TEMPLATES.iter().find(|t| t.id.eq_ignore_ascii_case(id))
}

impl BotTemplate {
    /// English for `en*`, Chinese otherwise (same rule as the UI locale).
    pub fn copy(&self, lang: &str) -> &TemplateCopy {
        if lang.trim().to_ascii_lowercase().starts_with("en") {
            &self.en
        } else {
            &self.zh
        }
    }

    pub fn has_workflow(&self) -> bool {
        !self.zh.steps.is_empty()
    }

    /// Both languages' titles, so re-applying after a language switch finds the copy
    /// made earlier instead of adding a second one.
    pub fn workbench_titles(&self) -> [&'static str; 2] {
        [self.zh.workbench_title, self.en.workbench_title]
    }

    pub fn workflow_titles(&self) -> [&'static str; 2] {
        [self.zh.workflow_title, self.en.workflow_title]
    }
}

impl TemplateCopy {
    fn is_en(&self) -> bool {
        self.name.is_ascii()
    }

    /// Workbench body: one empty line per slot, e.g. `当前分支：（还没填）`.
    pub fn workbench_state(&self) -> String {
        let (sep, empty) = if self.is_en() {
            (": ", "(empty)")
        } else {
            ("：", "（还没填）")
        };
        self.slots
            .iter()
            .map(|s| format!("{s}{sep}{empty}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn workflow_summary(&self) -> String {
        if self.is_en() {
            format!(
                "From the {} template. Change the steps any time.",
                self.name
            )
        } else {
            format!("来自「{}」模板，步骤随时可以改。", self.name)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_templates_with_matching_shapes_in_both_languages() {
        let ids: Vec<_> = BOT_TEMPLATES.iter().map(|t| t.id).collect();
        assert_eq!(ids, ["coding", "debugging", "writing", "research", "blank"]);
        for t in BOT_TEMPLATES {
            assert_eq!(t.zh.slots.len(), t.en.slots.len(), "{}", t.id);
            assert_eq!(t.zh.steps.len(), t.en.steps.len(), "{}", t.id);
            assert!(!t.zh.slots.is_empty(), "{} has a workbench", t.id);
            assert_eq!(t.has_workflow(), !t.zh.workflow_title.is_empty());
        }
        assert!(!find_template(DEFAULT_TEMPLATE_ID).unwrap().has_workflow());
    }

    #[test]
    fn picks_copy_by_reply_lang() {
        let t = find_template("Coding").unwrap();
        assert_eq!(t.copy("en-US").name, "Coding");
        assert_eq!(t.copy("zh-CN").name, "写代码");
        assert_eq!(t.copy("").name, "写代码");
        assert_eq!(
            t.copy("zh-CN").workbench_state(),
            "当前分支：（还没填）\n待办：（还没填）\n测试结果：（还没填）"
        );
        assert!(
            t.copy("en")
                .workbench_state()
                .starts_with("Current branch: (empty)")
        );
        assert!(find_template("nope").is_none());
    }
}
