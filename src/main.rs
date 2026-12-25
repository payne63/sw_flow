use gpui_kit::base::StyledExt;
use gpui_kit::*;
use jellyflow::*;
use jellyflow_gpui_kit::*;
pub type WorkflowStore = GraphStore<String, (), ()>;

struct SwFlowEditor {
    entity_graph_store: Entity<GraphStore<String>>,
    canvas: Entity<FlowCanvas<GraphStore<String>>>,
}

fn create_node_renderer() -> NodeRenderer<WorkflowStore> {
    node_renderer(|store, ctx, _window, cx| {
        let graph: &WorkflowStore = store.read(cx);
        let node = graph.graph().nodes.get(&ctx.item.id).unwrap();
        let kind = node.kind.clone();
        let data = node.data.clone();

        div()
            .flex()
            .flex_col()
            .p_3()
            .gap_2()
            .rounded_lg()
            .bg(rgb(0x8DC7B7))
            .border_4()
            .border_color(rgb(0x22D6A7))
            .text_color(rgb(0xECEFF4))
            .child(div().font_bold().text_color(rgb(0xFFFFFF)).child(data))
            .child(div().child(kind))
    })
}

impl SwFlowEditor {
    fn new(cx: &mut Context<Self>) -> Self {
        let graph: Graph<String, (), ()> = Graph::new();
        let mut workflowstore: WorkflowStore = GraphStore::new(graph);

        let _ = workflowstore.add_node(Node::new(
            "kind",
            CanvasPoint { x: 100.0, y: 100.0 },
            "input".to_string(),
        ));
        let xgraph_store = cx.new(|_cx| workflowstore);

        let canvas_theme = CanvasTheme::dark();
        let canvas = cx.new(|cx| {
            FlowCanvas::new("id", xgraph_store.clone(), create_node_renderer(), cx)
                .with_workflow_preset()
                .with_appearance(CanvasAppearance::default().with_theme(canvas_theme))
        });
        Self {
            entity_graph_store: xgraph_store,
            canvas: canvas,
        }
    }

    fn on_file_dropped(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let drop_position = self
            .canvas
            .read(cx)
            .window_to_canvas(window.mouse_position());

        for (index, path) in paths.paths().into_iter().enumerate() {
            let position = drop_position.map(|point| CanvasPoint {
                x: point.x + index as f32 * 24.0,
                y: point.y + index as f32 * 24.0,
            });
            self.import_file(path.clone(), position, cx)
        }
    }

    fn import_file(
        &mut self,
        path: std::path::PathBuf,
        position: Option<CanvasPoint>,
        cx: &mut Context<Self>,
    ) {
        let extension = path.extension().and_then(|s| s.to_str()).unwrap_or("");
        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("no name");

        match extension {
            "png" | "jpg" | "jpeg" => {
                println!("create a image of {}", file_name);
                self.entity_graph_store.update(cx, |graph_store, cx| {
                    let position = position.unwrap_or(CanvasPoint { x: 50.0, y: 50.0 });
                    let _ = graph_store.add_node(Node::new(
                        "new noeud",
                        position,
                        file_name.to_owned(),
                    ));
                    cx.notify();
                })
            }
            _ => {}
        }
        cx.notify();
    }
}

impl Render for SwFlowEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .on_drop(cx.listener(Self::on_file_dropped))
            .child(self.canvas.clone())
    }
}

fn main() {
    gpui_kit::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                window.set_window_title("SolidWorks Flow");
                cx.new(SwFlowEditor::new)
            })
            .detach_and_log_err(cx);
        });
}
