//! Mermaid blocks in a reply render as a native picture between the text parts; the
//! "查看源码" toggle swaps in the source, and a diagram we cannot draw shows its code
//! with a short note instead of a broken picture.
use fuli_ui_kit::render_markdown_with_diagrams;
use gpui_kit::{
    AppContext, Bounds, Context, IntoElement, ParentElement, Point, Render, Styled, TestAppContext,
    Window, WindowBounds, WindowOptions, div, px, size, test::TestWindowExt,
};

const REPLY: &str = "先说结论：\n\n```mermaid\nflowchart TD\n  A[收到问题] --> B{要查资料吗?}\n  B -->|要| C[搜索知识库]\n  B -->|不要| D[直接回答]\n  C --> E[整理答案]\n  D --> E\n  subgraph 后台\n    C\n    E\n  end\n```\n\n然后是时序：\n\n```mermaid\nsequenceDiagram\n  用户->>助手: 提问\n  助手-->>用户: 回答\n```\n\n还有一个画不了的：\n\n```mermaid\ngantt\n  title 计划\n```\n";

struct Page;
impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p(px(20.0))
            .child(
                div()
                    .w(px(640.0))
                    .child(render_markdown_with_diagrams("reply", REPLY, |tv| {
                        tv.selectable(true)
                    })),
            )
    }
}

#[gpui_kit::test]
fn mermaid_blocks_render_toggle_and_fall_back(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let handle = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(900.), px(1400.)),
                })),
                ..Default::default()
            },
            cx,
            |_, cx| cx.new(|_| Page),
        )
        .unwrap()
        .0
    });
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // Flowchart: every node label is on screen, none overlap, and the chart is below
        // the first paragraph's block start.
        let block = window.find("reply-d1-block").bounds();
        let nodes: Vec<_> = (0..5)
            .map(|i| window.find(format!("reply-d1-node-{i}")).bounds())
            .collect();
        for (i, a) in nodes.iter().enumerate() {
            assert!(a.size.width > px(0.) && a.size.height > px(0.));
            assert!(block.contains(&a.origin), "node {i} outside its block");
            for b in &nodes[i + 1..] {
                assert!(!a.intersects(b), "node labels overlap: {a:?} {b:?}");
            }
        }
        // Flow goes down: 收到问题 above 要查资料吗 above 搜索知识库.
        assert!(nodes[0].origin.y < nodes[1].origin.y && nodes[1].origin.y < nodes[2].origin.y);

        // Sequence diagram: two participants side by side, a message label between them.
        let a = window.find("reply-d3-who-0").bounds();
        let b = window.find("reply-d3-who-1").bounds();
        assert!(a.origin.x + a.size.width < b.origin.x);
        let msg = window.find("reply-d3-msg-0").bounds();
        assert!(msg.origin.y > a.origin.y + a.size.height);

        // Unsupported diagram: a note, no picture.
        assert!(window.try_find("reply-d5-unsupported").is_some());
        assert!(window.try_find("reply-d5-block").is_none());

        // Toggle to source and back.
        assert!(window.try_find("reply-d1-source").is_none());
        window.click("reply-d1-toggle", cx);
        window.render_frame(cx);
        assert!(window.try_find("reply-d1-source").is_some());
        assert!(window.try_find("reply-d1-node-0").is_none());
        window.click("reply-d1-toggle", cx);
        window.render_frame(cx);
        assert!(window.try_find("reply-d1-node-0").is_some());
    })
    .unwrap();
}
