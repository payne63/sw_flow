use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::{Scrollable, ScrollableElement};
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::*;
use jellyflow::*;
use jellyflow_gpui_kit::*;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
enum NodeData {
    SolidWorksInput {
        path: PathBuf,
        file_kind: SolidWorksFileKind,
        properties: CustomProperties,
    },
    Operation {
        label: String,
        source_path: PathBuf,
    },
}

type CustomProperties = std::collections::BTreeMap<String, Option<String>>;

impl NodeData {
    fn input(path: PathBuf) -> Self {
        let file_kind =
            SolidWorksFileKind::from_path(&path).expect("only SolidWorks files are imported");
        Self::SolidWorksInput {
            path,
            file_kind,
            properties: CustomProperties::new(),
        }
    }

    fn display_name(&self) -> String {
        match self {
            Self::SolidWorksInput { path, .. } => path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("Fichier SolidWorks")
                .to_owned(),
            Self::Operation { label, .. } => label.clone(),
        }
    }

    fn source_path(&self) -> Option<&Path> {
        match self {
            Self::SolidWorksInput { path, .. }
            | Self::Operation {
                source_path: path, ..
            } => Some(path),
        }
    }

    fn set_properties(&mut self, properties: CustomProperties) {
        if let Self::SolidWorksInput {
            properties: current,
            ..
        } = self
        {
            *current = properties;
        }
    }
}

fn property_value<'a>(properties: &'a CustomProperties, names: &[&str]) -> Option<&'a str> {
    properties.iter().find_map(|(name, value)| {
        let normalized = name.to_ascii_lowercase();
        if names
            .iter()
            .any(|candidate| normalized == candidate.to_ascii_lowercase())
        {
            value.as_deref().filter(|value| !value.trim().is_empty())
        } else {
            None
        }
    })
}

fn part_number(properties: &CustomProperties, path: &Path) -> String {
    property_value(
        properties,
        &[
            "Part Number",
            "PartNumber",
            "Numéro de pièce",
            "Numero de piece",
            "N° de pièce",
            "N° de piece",
            "Référence",
            "Reference",
            "Reference Number",
            "Designation",
        ],
    )
    .map(str::to_owned)
    .unwrap_or_else(|| {
        path.file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("Fichier SolidWorks")
            .to_owned()
    })
}

fn description(properties: &CustomProperties) -> String {
    property_value(
        properties,
        &[
            "Description",
            "Description Piece",
            "Description Pièce",
            "Title",
            "Titre",
        ],
    )
    .unwrap_or("Description non renseignée")
    .to_owned()
}

type CanvasStore = GraphStore<NodeData, (), ()>;

#[derive(Action, Clone, PartialEq)]
#[action(namespace = sw_flow, no_json, no_register)]
struct CreateOperationNode {
    source: NodeId,
    position: CanvasPoint,
    operation: OperationKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OperationKind {
    Step,
    Dxf,
    Plans,
    Pdf,
    Print,
    Bom,
}

impl OperationKind {
    fn label(self) -> &'static str {
        match self {
            Self::Step => "STEP",
            Self::Dxf => "DXF",
            Self::Plans => "Plans",
            Self::Pdf => "PDF",
            Self::Print => "Impression",
            Self::Bom => "Nomenclature",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SolidWorksFileKind {
    Part,
    Drawing,
    Assembly,
}

impl SolidWorksFileKind {
    fn from_path(path: &Path) -> Option<Self> {
        match path
            .extension()
            .and_then(|extension| extension.to_str())?
            .to_ascii_lowercase()
            .as_str()
        {
            "sldprt" => Some(Self::Part),
            "slddrw" => Some(Self::Drawing),
            "sldasm" => Some(Self::Assembly),
            _ => None,
        }
    }

    fn colors(self) -> (Rgba, Rgba) {
        match self {
            Self::Part => (rgb(0x315F87), rgb(0x6FA8DC)),
            Self::Assembly => (rgb(0x28634D), rgb(0x57B894)),
            Self::Drawing => (rgb(0x5D5A78), rgb(0x9189B5)),
        }
    }

    fn operations(self) -> &'static [OperationKind] {
        match self {
            Self::Part => &[
                OperationKind::Step,
                OperationKind::Dxf,
                OperationKind::Plans,
            ],
            Self::Drawing => &[OperationKind::Pdf, OperationKind::Dxf, OperationKind::Print],
            Self::Assembly => &[
                OperationKind::Bom,
                OperationKind::Step,
                OperationKind::Plans,
            ],
        }
    }
}

struct SwFlowEditor {
    entity_graph_store: Entity<CanvasStore>,
    canvas: Entity<FlowCanvas<CanvasStore>>,
    focus_handle: FocusHandle,
}

fn custom_properties_content(properties: CustomProperties) -> Scrollable<Div> {
    div()
        .w(px(380.))
        .max_h(px(420.))
        .overflow_y_scrollbar()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .font_semibold()
                .text_size(px(14.))
                .child("Propriétés personnalisées"),
        )
        .child(if properties.is_empty() {
            div()
                .text_color(rgb(0xB8C2CC))
                .child("Aucune propriété personnalisée")
        } else {
            div().flex().flex_col().gap_1().children(
                properties
                    .iter()
                    .map(|(name, value)| {
                        div()
                            .flex()
                            .flex_col()
                            .py_1()
                            .child(div().text_size(px(12.)).font_medium().child(name.clone()))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(0xB8C2CC))
                                    .child(value.clone().unwrap_or_else(|| "—".to_owned())),
                            )
                    })
                    .collect::<Vec<_>>(),
            )
        })
}

fn delete_node_button(graph_store: Entity<CanvasStore>, node_id: NodeId) -> Button {
    Button::new(format!("delete-node-{node_id}"))
        .ghost()
        .small()
        .bg(transparent_black())
        .text_color(rgb(0xFFFFFF))
        .border_0()
        .icon(Icon::default().data(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round"><path d="M18 6 6 18"/><path d="m6 6 12 12"/></svg>"##,
        ))
        .tooltip("Supprimer le nœud")
        .accessibility_label("Supprimer le nœud")
        .on_click({
            let graph_store = graph_store.clone();
            move |_, _, cx| {
                let result = graph_store.update(cx, |store, cx| {
                    let result = store.apply_changes(&[GraphChange::Delete {
                        nodes: vec![node_id],
                        edges: Vec::new(),
                    }]);
                    cx.notify();
                    cx.refresh_windows();
                    result
                });
                if let Err(error) = result {
                    eprintln!("Impossible de supprimer le nœud: {}", error);
                }
            }
        })
}

fn create_node_renderer() -> NodeRenderer<CanvasStore> {
    node_renderer_mut(|store, ctx, _window, cx| {
        let graph_store = store.clone();
        let graph: &CanvasStore = store.read(cx);
        let node = graph.graph().nodes.get(&ctx.item.id).unwrap();
        let kind = node.kind.clone();
        ctx.set_accessible_label(node.data.display_name());

        match &node.data {
            NodeData::SolidWorksInput {
                path,
                file_kind,
                properties,
            } => {
                let (background, border) = file_kind.colors();
                let title = part_number(properties, path);
                let description = description(properties);
                let node_id = ctx.item.id;
                let popup_properties = properties.clone();
                let trigger = Button::new(format!("solidworks-details-{node_id}"))
                    .ghost()
                    .small()
                    .icon(Icon::from(IconName::Info))
                    .tooltip("Voir les propriétés personnalisées")
                    .accessibility_label("Voir toutes les propriétés personnalisées")
                    .text_color(rgb(0xFFFFFF));
                let details = Popover::new(format!("solidworks-details-popover-{node_id}"))
                    .trigger(trigger)
                    .content(move |_, _, _| custom_properties_content(popup_properties.clone()));
                let delete = delete_node_button(graph_store.clone(), node_id);

                div()
                    .flex()
                    .flex_col()
                    .w(px(260.))
                    .p_3()
                    .gap_2()
                    .rounded_lg()
                    .bg(background)
                    .border_1()
                    .border_color(border)
                    .text_color(rgb(0xECEFF4))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .w_full()
                            .child(ctx.nodrag(details))
                            .child(ctx.nodrag(delete)),
                    )
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .font_bold()
                            .text_size(px(15.))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .text_size(px(13.))
                            .text_color(rgb(0xE5EDF5))
                            .truncate()
                            .child(description),
                    )
                    .child(div().text_size(px(11.)).child(kind))
            }
            NodeData::Operation { .. } => {
                let node_id = ctx.item.id;
                let delete = delete_node_button(graph_store.clone(), node_id);
                div()
                    .flex()
                    .flex_col()
                    .w(px(260.))
                    .p_3()
                    .gap_2()
                    .rounded_lg()
                    .bg(rgb(0x8DC7B7))
                    .border_1()
                    .border_color(rgb(0x22D6A7))
                    .text_color(rgb(0xECEFF4))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .w_full()
                            .child(ctx.nodrag(delete)),
                    )
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .font_bold()
                            .text_color(rgb(0xFFFFFF))
                            .truncate()
                            .child(node.data.display_name()),
                    )
                    .child(div().child(kind))
            }
        }
    })
}

impl SwFlowEditor {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let graph: Graph<NodeData, (), ()> = Graph::new();
        let workflowstore = CanvasStore::new(graph);
        let xgraph_store = cx.new(|_| workflowstore);

        let canvas_theme = CanvasTheme::dark();
        let mut canvas_profile = CanvasProfile::workflow();
        canvas_profile.connection.show_node_connect_handles = true;
        canvas_profile.connection.node_connect_handle_sides =
            SideMask::from_sides([HandlePosition::Right]);
        canvas_profile.connection.node_connect_handle_visibility =
            NodeConnectHandleVisibility::HoveredOrSelected;
        canvas_profile.connection.empty_wire_drop = EmptyWireDropPolicy::EmitWireDrop;

        let canvas = cx.new(|cx| {
            FlowCanvas::new("id", xgraph_store.clone(), create_node_renderer(), cx)
                .with_profile(canvas_profile)
                .with_appearance(CanvasAppearance::default().with_theme(canvas_theme))
        });

        cx.subscribe_in(
            &canvas,
            window,
            |this, _, event: &FlowCanvasEvent, window, cx| {
                if let FlowCanvasEvent::WireDropped(drop) = event {
                    this.on_wire_dropped(drop, window, cx);
                }
            },
        )
        .detach();

        Self {
            entity_graph_store: xgraph_store,
            canvas,
            focus_handle: cx.focus_handle(),
        }
    }

    fn on_wire_dropped(&mut self, drop: &WireDrop, window: &mut Window, cx: &mut Context<Self>) {
        if drop.reconnecting_edge.is_some() {
            return;
        }

        let source_data = self
            .entity_graph_store
            .read(cx)
            .graph()
            .nodes
            .get(&drop.from.node)
            .map(|node| node.data.clone());
        let Some(source_data) = source_data else {
            return;
        };
        let Some(source_path) = source_data.source_path() else {
            return;
        };
        let Some(file_kind) = SolidWorksFileKind::from_path(source_path) else {
            return;
        };

        let mut menu = NativeMenu::new();
        for operation in file_kind.operations() {
            menu = menu.menu(
                format!("Vers {}", operation.label()),
                Box::new(CreateOperationNode {
                    source: drop.from.node,
                    position: drop.canvas_pos,
                    operation: *operation,
                }),
            );
        }

        self.focus_handle.focus(window, cx);
        menu.show(window.mouse_position(), window, cx);
    }

    fn create_operation_node(
        &mut self,
        action: &CreateOperationNode,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source_path = self
            .entity_graph_store
            .read(cx)
            .graph()
            .nodes
            .get(&action.source)
            .and_then(|node| node.data.source_path().map(Path::to_path_buf));
        let Some(source_path) = source_path else {
            return;
        };

        let label = action.operation.label().to_owned();
        let result = self.entity_graph_store.update(cx, |store, cx| {
            let result = store.transaction(|transaction| {
                let target = transaction.add_node_with_ports(
                    Node::new(
                        "operation",
                        action.position,
                        NodeData::Operation {
                            label: label.clone(),
                            source_path,
                        },
                    ),
                    std::iter::empty(),
                )?;
                transaction.add_edge(
                    Edge::with_anchors(
                        action.source,
                        EdgeAnchor::side(HandlePosition::Right),
                        target,
                        EdgeAnchor::side(HandlePosition::Left),
                        (),
                    )
                    .with_kind(EdgeKind::Flow),
                )?;
                Ok(target)
            });
            cx.notify();
            result
        });

        if let Err(error) = result {
            eprintln!("Impossible de créer le nœud {}: {}", label, error);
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
        path: PathBuf,
        position: Option<CanvasPoint>,
        cx: &mut Context<Self>,
    ) {
        if SolidWorksFileKind::from_path(&path).is_none() {
            return;
        }

        let position = position.unwrap_or(CanvasPoint { x: 50.0, y: 50.0 });
        let Some(node_id) = self.entity_graph_store.update(cx, |store, cx| {
            let node_id = match store.add_node(Node::new(
                "solidworks_input",
                position,
                NodeData::input(path.clone()),
            )) {
                Ok(node_id) => node_id,
                Err(error) => {
                    eprintln!("Impossible d'importer le fichier: {}", error);
                    return None;
                }
            };
            cx.notify();
            Some(node_id)
        }) else {
            return;
        };

        let graph_store = self.entity_graph_store.clone();
        cx.spawn(async move |this, cx| {
            let loaded_path = path.clone();
            let extraction_path = loaded_path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    sw_file_direct_acces::custom_properties_from_path(&extraction_path)
                        .map_err(|error| error.to_string())
                })
                .await;

            let properties = match result {
                Ok(properties) => properties,
                Err(error) => {
                    eprintln!(
                        "Impossible de charger les propriétés de {}: {}",
                        loaded_path.display(),
                        error
                    );
                    CustomProperties::new()
                }
            };

            if let Some(this) = this.upgrade() {
                this.update(cx, |_this, cx| {
                    let result = graph_store.update(cx, |store, cx| {
                        let result = store.update_node_data(node_id, |data| {
                            data.set_properties(properties);
                        });
                        cx.notify();
                        cx.refresh_windows();
                        result
                    });
                    if let Err(error) = result {
                        eprintln!("Impossible d'actualiser les propriétés: {}", error);
                    }
                    cx.refresh_windows();
                });
            }
        })
        .detach();
    }
}

impl Render for SwFlowEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::create_operation_node))
            .on_drop(cx.listener(Self::on_file_dropped))
            .child(self.canvas.clone())
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                window.set_window_title("SolidWorks Flow");
                cx.new(|cx| SwFlowEditor::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
