//! Look at the native Mermaid renderer: `cargo run -p fuli-ui-kit --example mermaid_preview`.
//! Pass a number of seconds to close by itself (used for screenshots).
use std::time::Duration;

use fuli_ui_kit::{FuliAssets, apply_fuli_theme, colors, render_markdown_with_diagrams};
use gpui_kit::*;

const SAMPLE: &str = r#"流程：

```mermaid
flowchart LR
  A[收到问题] --> B{要查资料吗?}
  B -->|要| C[搜索知识库]
  B -->|不要| D[直接回答]
  C --> E([整理答案])
  D --> E
  E -.->|不满意| A
  subgraph 后台[本机后台]
    C --> F[(fuli.db)]
  end
  E ==> G((完成))
```

```mermaid
sequenceDiagram
  autonumber
  actor U as 用户
  participant A as FULI
  participant D as 知识库
  U->>A: 之前我在哪做的部署脚本？
  loop 每个来源
    A->>D: 查找
    D-->>A: 命中 3 条
  end
  Note over A,D: 只读，不改任何东西
  alt 找到了
    A-->>U: 在 Claude 会话里，点一下打开
  else 没找到
    A--xU: 没找到，换个说法试试
  end
```

```mermaid
stateDiagram-v2
  [*] --> 草稿
  草稿 --> 审核中 : 提交
  审核中 --> 已发布 : 通过
  审核中 --> 草稿 : 退回
  已发布 --> [*]
```

```mermaid
pie title 时间花在哪
  "写代码" : 42
  "开会" : 18
  "看文档" : 25
```

```mermaid
gantt
  title 不支持的图
```
"#;

struct Preview(&'static str);

impl Render for Preview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("preview")
            .size_full()
            .bg(colors::canvas())
            .overflow_y_scroll()
            .p(px(24.0))
            .child(
                div()
                    .w(px(760.0))
                    .p(px(18.0))
                    .rounded(px(14.0))
                    .bg(colors::surface())
                    .text_color(colors::ink())
                    .child(render_markdown_with_diagrams("preview", self.0, |tv| {
                        tv.selectable(true)
                    })),
            )
    }
}

fn main() {
    let close_after = std::env::args().nth(1).and_then(|s| s.parse::<u64>().ok());
    // `tail`: start at the state diagram (the bottom half of the sample).
    let text: &'static str = match std::env::args().nth(2).as_deref() {
        Some("tail") => &SAMPLE[SAMPLE.find("```mermaid\nstateDiagram").unwrap_or(0)..],
        _ => SAMPLE,
    };
    gpui_kit::application()
        .with_assets(FuliAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            apply_fuli_theme(cx);
            let bounds = Bounds {
                origin: point(px(80.0), px(60.0)),
                size: size(px(840.0), px(1500.0)),
            };
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Preview(text)),
            )
            .expect("window");
            cx.activate(true);
            if let Some(secs) = close_after {
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_secs(secs))
                        .await;
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });
}
