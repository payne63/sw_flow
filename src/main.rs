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
    BomComponent {
        name: String,
        path: String,
        file_path: Option<String>,
        is_assembly: bool,
        suppressed: bool,
        hidden: bool,
        properties: CustomProperties,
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
            Self::BomComponent { name, path, .. } => {
                if name.is_empty() {
                    path.clone()
                } else {
                    name.clone()
                }
            }
        }
    }

    fn source_path(&self) -> Option<&Path> {
        match self {
            Self::SolidWorksInput { path, .. }
            | Self::Operation {
                source_path: path, ..
            } => Some(path),
            Self::BomComponent { .. } => None,
        }
    }

    fn set_properties(&mut self, properties: CustomProperties) {
        match self {
            Self::SolidWorksInput {
                properties: current,
                ..
            }
            | Self::BomComponent {
                properties: current,
                ..
            } => *current = properties,
            Self::Operation { .. } => {}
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

const INPUT_PORT_KEY: &str = "in";
const OUTPUT_PORT_KEY: &str = "out";

fn workflow_ports(node: NodeId) -> [Port; 2] {
    [
        Port::new(node, INPUT_PORT_KEY, PortDirection::In).with_side(HandlePosition::Left),
        Port::new(node, OUTPUT_PORT_KEY, PortDirection::Out).with_side(HandlePosition::Right),
    ]
}

const SOLIDWORKS_NODE_WIDTH: f32 = 260.0;
const SOLIDWORKS_NODE_HEIGHT: f32 = 180.0;
const OPERATION_NODE_WIDTH: f32 = 260.0;
const OPERATION_NODE_HEIGHT: f32 = 120.0;
const BOM_NODE_WIDTH: f32 = 220.0;
const BOM_NODE_HEIGHT: f32 = 160.0;
const BOM_HORIZONTAL_GAP: f32 = 140.0;
const BOM_VERTICAL_GAP: f32 = 40.0;

#[derive(Clone)]
struct BomLayoutNode {
    component: sw_file_direct_acces::Component,
    depth: usize,
    x: f32,
    y: f32,
    parent_index: Option<usize>,
    sibling_order: i64,
    has_children: bool,
    child_indices: Vec<usize>,
}

fn layout_bom(
    components: Vec<sw_file_direct_acces::Component>,
    origin: CanvasPoint,
) -> Vec<BomLayoutNode> {
    fn collect(
        component: sw_file_direct_acces::Component,
        depth: usize,
        parent_index: Option<usize>,
        sibling_order: i64,
        nodes: &mut Vec<BomLayoutNode>,
    ) -> usize {
        let index = nodes.len();
        let children = component.children.clone();
        let has_children = !children.is_empty();
        nodes.push(BomLayoutNode {
            component,
            depth,
            x: 0.0,
            y: 0.0,
            parent_index,
            sibling_order,
            has_children,
            child_indices: Vec::new(),
        });
        nodes[index].child_indices = children
            .into_iter()
            .enumerate()
            .map(|(order, child)| collect(child, depth + 1, Some(index), order as i64, nodes))
            .collect();
        index
    }

    let mut nodes = Vec::new();
    let mut roots = Vec::new();
    for (order, component) in components.into_iter().enumerate() {
        roots.push(collect(component, 0, None, order as i64, &mut nodes));
    }
    let mut next_y = origin.y;
    for root in roots {
        layout_subtree(&mut nodes, root, origin.x, &mut next_y);
    }
    nodes
}

fn layout_subtree(
    nodes: &mut [BomLayoutNode],
    index: usize,
    origin_x: f32,
    next_y: &mut f32,
) -> f32 {
    nodes[index].x = origin_x + nodes[index].depth as f32 * (BOM_NODE_WIDTH + BOM_HORIZONTAL_GAP);
    let child_indices = nodes[index].child_indices.clone();
    if !nodes[index].has_children {
        nodes[index].y = *next_y;
        *next_y += BOM_NODE_HEIGHT + BOM_VERTICAL_GAP;
    } else {
        let mut child_y = Vec::with_capacity(child_indices.len());
        for child in child_indices {
            child_y.push(layout_subtree(nodes, child, origin_x, next_y));
        }
        nodes[index].y = (child_y.first().copied().unwrap_or(*next_y)
            + child_y.last().copied().unwrap_or(*next_y))
            / 2.0;
    }
    nodes[index].y
}

fn component_to_node_data(component: sw_file_direct_acces::Component) -> NodeData {
    NodeData::BomComponent {
        name: component.name,
        path: component.path,
        file_path: component.file_path,
        is_assembly: component.is_assembly,
        suppressed: component.suppressed,
        hidden: component.hidden,
        properties: component.properties,
    }
}

fn add_bom_nodes(
    store: &mut CanvasStore,
    assembly_node: NodeId,
    assembly: sw_file_direct_acces::Assembly,
    origin: CanvasPoint,
) -> Result<(), StoreError> {
    let layout = layout_bom(assembly.components, origin);
    store.transaction(|transaction| {
        let mut node_ids = Vec::with_capacity(layout.len());
        for item in &layout {
            let parent = item
                .parent_index
                .map(|index| node_ids[index])
                .unwrap_or(assembly_node);
            let node = Node::new(
                "bom_component",
                CanvasPoint {
                    x: item.x,
                    y: item.y,
                },
                component_to_node_data(item.component.clone()),
            )
            .with_fixed_size(CanvasSize::new(BOM_NODE_WIDTH, BOM_NODE_HEIGHT))
            .with_branch_parent(parent, item.sibling_order)
            .with_branch_connector(BranchConnectorStyle::new().with_route(EdgeRoute::fork_spine()));
            let node_id = transaction.add_node_with_ports(node, workflow_ports(NodeId::new()))?;
            node_ids.push(node_id);
        }
        Ok(())
    })
}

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

fn delete_node_button(graph_store: Entity<CanvasStore>, node_id: NodeId, zoom: f32) -> Button {
    let size = (24.0 * zoom).max(8.0);
    Button::new(format!("delete-node-{node_id}"))
        .ghost()
        .with_size(px(size))
        .p(px((4.0 * zoom).max(1.0)))
        .bg(transparent_black())
        .text_color(rgb(0xFFFFFF))
        .border_0()
        .icon(Icon::default().with_size(px(size * 0.75)).data(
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
        let scale = |value: f32| ctx.scale_px(value);
        let font = |value: f32| ctx.font_px(value, 6.0, 64.0);
        let input_port = graph
            .graph()
            .ports
            .values()
            .find(|port| port.node == ctx.item.id && port.key == INPUT_PORT_KEY)
            .map(|port| port.id);
        let output_port = graph
            .graph()
            .ports
            .values()
            .find(|port| port.node == ctx.item.id && port.key == OUTPUT_PORT_KEY)
            .map(|port| port.id);

        let card = match &node.data {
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
                    .with_size(px(scale(24.0).max(8.0)))
                    .p(px(scale(4.0).max(1.0)))
                    .icon(Icon::from(IconName::Info).with_size(px(scale(18.0).max(6.0))))
                    .tooltip("Voir les propriétés personnalisées")
                    .accessibility_label("Voir toutes les propriétés personnalisées")
                    .text_color(rgb(0xFFFFFF));
                let details = Popover::new(format!("solidworks-details-popover-{node_id}"))
                    .trigger(trigger)
                    .content(move |_, _, _| custom_properties_content(popup_properties.clone()));
                let delete = delete_node_button(graph_store.clone(), node_id, ctx.zoom);

                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .p(px(scale(12.0)))
                    .gap(px(scale(8.0)))
                    .rounded(px(scale(8.0)))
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
                            .text_size(px(font(15.0)))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .text_size(px(font(13.0)))
                            .text_color(rgb(0xE5EDF5))
                            .truncate()
                            .child(description),
                    )
                    .child(div().text_size(px(font(11.0))).child(kind))
            }
            NodeData::BomComponent {
                name,
                path,
                file_path,
                is_assembly,
                suppressed,
                hidden,
                properties,
            } => {
                let node_id = ctx.item.id;
                let title = if name.is_empty() {
                    path.clone()
                } else {
                    name.clone()
                };
                let subtitle = file_path.as_deref().unwrap_or(path);
                let delete = delete_node_button(graph_store.clone(), node_id, ctx.zoom);
                let popup_properties = properties.clone();
                let trigger = Button::new(format!("bom-properties-{node_id}"))
                    .ghost()
                    .with_size(px(scale(24.0).max(8.0)))
                    .p(px(scale(4.0).max(1.0)))
                    .icon(Icon::from(IconName::Info).with_size(px(scale(18.0).max(6.0))))
                    .tooltip("Voir les propriétés du composant")
                    .accessibility_label("Voir les propriétés du composant")
                    .text_color(rgb(0xFFFFFF));
                let details = Popover::new(format!("bom-properties-popover-{node_id}"))
                    .trigger(trigger)
                    .content(move |_, _, _| custom_properties_content(popup_properties.clone()));

                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .p(px(scale(12.0)))
                    .gap(px(scale(4.0)))
                    .rounded(px(scale(8.0)))
                    .bg(rgb(0x315F4A))
                    .border_1()
                    .border_color(rgb(0x57B894))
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
                            .text_size(px(font(14.0)))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .text_size(px(font(11.0)))
                            .text_color(rgb(0xD5E8DE))
                            .truncate()
                            .child(subtitle.to_owned()),
                    )
                    .child(div().text_size(px(font(10.0))).child(if *is_assembly {
                        "Sous-ensemble"
                    } else {
                        "Pièce"
                    }))
                    .child(if *suppressed || *hidden {
                        div()
                            .text_size(px(font(10.0)))
                            .text_color(rgb(0xF2D38A))
                            .child(if *suppressed {
                                "Composant supprimé"
                            } else {
                                "Composant masqué"
                            })
                    } else {
                        div().child("")
                    })
            }
            NodeData::Operation { .. } => {
                let node_id = ctx.item.id;
                let delete = delete_node_button(graph_store.clone(), node_id, ctx.zoom);
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .p(px(scale(12.0)))
                    .gap(px(scale(8.0)))
                    .rounded(px(scale(8.0)))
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
                            .text_size(px(font(15.0)))
                            .text_color(rgb(0xFFFFFF))
                            .truncate()
                            .child(node.data.display_name()),
                    )
                    .child(div().text_size(px(font(11.0))).child(kind))
            }
        };

        let port_size = scale(10.0).max(6.0);
        let port_handle = |port: PortId, side: HandlePosition| {
            let recorder = ctx.clone();
            let handle = gpui_kit::canvas(
                move |bounds, _, _| {
                    recorder.record_port_bounds(port, side, bounds);
                },
                |_, (), _, _| {},
            );
            let handle =
                match side {
                    HandlePosition::Left => handle
                        .absolute()
                        .left(px(port_size / 2.0))
                        .top(px((ctx.item.screen_size.height - port_size) / 2.0)),
                    HandlePosition::Right => handle
                        .absolute()
                        .right(px(port_size / 2.0))
                        .top(px((ctx.item.screen_size.height - port_size) / 2.0)),
                    _ => handle.absolute(),
                }
                .size(px(port_size));
            div().child(handle).child(
                div()
                    .size_full()
                    .rounded_full()
                    .bg(rgb(0xE8F4EE))
                    .border_1()
                    .border_color(rgb(0x57B894)),
            )
        };
        let handles = div()
            .absolute()
            .inset_0()
            .children(input_port.map(|port| port_handle(port, HandlePosition::Left)))
            .children(output_port.map(|port| port_handle(port, HandlePosition::Right)));
        div().child(card).child(handles).into_any_element()
    })
}

impl SwFlowEditor {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let graph: Graph<NodeData, (), ()> = Graph::new();
        let workflowstore = CanvasStore::new(graph);
        let xgraph_store = cx.new(|_| workflowstore);

        let canvas_theme = CanvasTheme::dark();
        let mut canvas_profile = CanvasProfile::workflow();
        canvas_profile.drop.orientation = BranchLayoutMode::Right;
        canvas_profile.scene.structural_connectors =
            StructuralConnectorMode::derived(EdgeRoute::fork_spine());
        canvas_profile.scene.side_anchor_fan_out = SideAnchorFanOutPolicy::balanced();
        canvas_profile.scene.parallel_edge_spacing = 18.0;
        canvas_profile.scene.edge_crossings = EdgeCrossingPolicy::subtle();
        canvas_profile.bindings.wheel_zoom_sensitivity = 0.0025;

        canvas_profile.connection.show_node_connect_handles = false;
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
                let node = Node::new(
                    "operation",
                    action.position,
                    NodeData::Operation {
                        label: label.clone(),
                        source_path,
                    },
                )
                .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT));
                let target =
                    transaction.add_node_with_ports(node, workflow_ports(NodeId::new()))?;
                let source_port = transaction
                    .graph()
                    .ports
                    .values()
                    .find(|port| port.node == action.source && port.key == OUTPUT_PORT_KEY)
                    .map(|port| port.id)
                    .ok_or(StoreError::MissingNode(action.source))?;
                let target_port = transaction
                    .graph()
                    .ports
                    .values()
                    .find(|port| port.node == target && port.key == INPUT_PORT_KEY)
                    .map(|port| port.id)
                    .ok_or(StoreError::MissingNode(target))?;

                transaction.add_edge(
                    Edge::between_ports(action.source, source_port, target, target_port)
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
            let node_id = match store.add_node_with_ports(
                Node::new("solidworks_input", position, NodeData::input(path.clone()))
                    .with_fixed_size(CanvasSize::new(
                        SOLIDWORKS_NODE_WIDTH,
                        SOLIDWORKS_NODE_HEIGHT,
                    )),
                workflow_ports(NodeId::new()),
            ) {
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

        let file_kind = SolidWorksFileKind::from_path(&path);
        let graph_store = self.entity_graph_store.clone();
        cx.spawn(async move |this, cx| {
            let loaded_path = path.clone();
            let extraction_path = loaded_path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    match file_kind {
                        Some(SolidWorksFileKind::Assembly) => {
                            let properties =
                                sw_file_direct_acces::custom_properties_from_path(&extraction_path)
                                    .unwrap_or_default();
                            match sw_file_direct_acces::assembly_from_path(&extraction_path) {
                                Ok(assembly) => {
                                    let properties = assembly.properties.clone();
                                    Ok((properties, Some(assembly)))
                                }
                                Err(error) => {
                                    eprintln!(
                                        "Impossible de charger la nomenclature de {}: {}",
                                        extraction_path.display(),
                                        error
                                    );
                                    Ok((properties, None))
                                }
                            }
                        }
                        _ => sw_file_direct_acces::custom_properties_from_path(&extraction_path)
                            .map(|properties| (properties, None))
                            .map_err(|error| error.to_string()),
                    }
                })
                .await;

            let (properties, assembly) = match result {
                Ok(result) => result,
                Err(error) => {
                    eprintln!(
                        "Impossible de charger les propriétés de {}: {}",
                        loaded_path.display(),
                        error
                    );
                    (CustomProperties::new(), None)
                }
            };

            if let Some(this) = this.upgrade() {
                this.update(cx, |_this, cx| {
                    let result = graph_store.update(cx, |store, cx| {
                        let result = store.update_node_data(node_id, |data| {
                            data.set_properties(properties);
                        });
                        if let Some(assembly) = assembly {
                            if let Err(error) = add_bom_nodes(
                                store,
                                node_id,
                                assembly,
                                CanvasPoint {
                                    x: position.x + BOM_NODE_WIDTH + BOM_HORIZONTAL_GAP,
                                    y: position.y,
                                },
                            ) {
                                eprintln!("Impossible de créer la nomenclature: {}", error);
                            }
                        }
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

#[cfg(test)]
mod tests {
    use super::{
        BOM_HORIZONTAL_GAP, BOM_NODE_WIDTH, CanvasStore, CustomProperties, NodeData,
        OPERATION_NODE_HEIGHT, OPERATION_NODE_WIDTH, OUTPUT_PORT_KEY, SOLIDWORKS_NODE_HEIGHT,
        SOLIDWORKS_NODE_WIDTH, add_bom_nodes, workflow_ports,
    };
    use gpui_kit::AppContext as _;
    use jellyflow::{
        BranchConnectorStyle, CanvasPoint, CanvasSize, Edge, EdgeRoute, Graph, HandlePosition,
        Node, NodeId, PortDirection, ViewRect,
    };
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    fn component(
        name: &str,
        path: &str,
        is_assembly: bool,
        children: Vec<sw_file_direct_acces::Component>,
    ) -> sw_file_direct_acces::Component {
        sw_file_direct_acces::Component {
            name: name.to_owned(),
            path: path.to_owned(),
            model: name.to_owned(),
            file_path: Some(format!("C:\\components\\{name}.SLDPRT")),
            is_assembly,
            suppressed: false,
            hidden: false,
            properties: CustomProperties::new(),
            transform: None,
            children,
        }
    }

    #[gpui_kit::test]
    fn fixed_node_screen_size_follows_zoom(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        let mut store = CanvasStore::new(Graph::new());
        let source = store
            .add_node_with_ports(
                Node::new(
                    "solidworks_input",
                    CanvasPoint::new(100.0, 100.0),
                    NodeData::input(PathBuf::from("assembly.sldasm")),
                )
                .with_fixed_size(CanvasSize::new(
                    SOLIDWORKS_NODE_WIDTH,
                    SOLIDWORKS_NODE_HEIGHT,
                )),
                workflow_ports(NodeId::new()),
            )
            .unwrap();
        let target = store
            .add_node_with_ports(
                Node::new(
                    "operation",
                    CanvasPoint::new(600.0, 100.0),
                    NodeData::Operation {
                        label: "STEP".to_owned(),
                        source_path: PathBuf::from("assembly.sldasm"),
                    },
                )
                .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
                workflow_ports(NodeId::new()),
            )
            .unwrap();
        let source_port = store
            .graph()
            .ports
            .values()
            .find(|port| port.node == source && port.key == OUTPUT_PORT_KEY)
            .unwrap()
            .id;
        let target_port = store
            .graph()
            .ports
            .values()
            .find(|port| port.node == target && port.key == super::INPUT_PORT_KEY)
            .unwrap()
            .id;

        store
            .transaction(|transaction| {
                transaction.add_edge(Edge::between_ports(
                    source,
                    source_port,
                    target,
                    target_port,
                ))
            })
            .unwrap();
        let edge = store.graph().edges.values().next().unwrap().id;
        let store = cx.new(|_| store);
        let rect = Rc::new(RefCell::new(ViewRect::default()));
        let captured = rect.clone();
        let renderer = jellyflow_gpui_kit::node_renderer_mut(move |store, ctx, window, cx| {
            *captured.borrow_mut() = ctx.item.screen_rect();
            super::create_node_renderer()(store, ctx, window, cx)
        });
        let window = cx.open_window(
            gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)),
            |_, cx| jellyflow_gpui_kit::FlowCanvas::new("zoom-test", store.clone(), renderer, cx),
        );
        let canvas = window.root(cx).unwrap();
        let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
        ui.refresh().unwrap();
        let initial = *rect.borrow();
        assert!((initial.size.width - SOLIDWORKS_NODE_WIDTH).abs() < 0.01);
        ui.read(|cx| {
            let canvas = canvas.read(cx);
            let engine = canvas.engine();
            let source_output = engine.view().port_geometry(source_port).unwrap();
            let target_input = engine.view().port_geometry(target_port).unwrap();

            assert_eq!(source_output.anchor.position, HandlePosition::Right);
            assert_eq!(target_input.anchor.position, HandlePosition::Left);
            assert!(source_output.rect_in_node.origin.x > 0.0);
            assert!(
                source_output.rect_in_node.origin.x + source_output.rect_in_node.size.width
                    <= SOLIDWORKS_NODE_WIDTH
            );
            assert!(target_input.rect_in_node.origin.x >= 0.0);
            assert!(
                target_input.rect_in_node.origin.x + target_input.rect_in_node.size.width
                    <= OPERATION_NODE_WIDTH
            );
            assert!(engine.view().edge_route(edge).is_some());
        });

        ui.update(|window, cx| {
            canvas.update(cx, |canvas, cx| canvas.set_zoom(2.0, None, window, cx));
        });
        ui.refresh().unwrap();
        let zoomed = *rect.borrow();
        assert!((zoomed.size.width - initial.size.width * 2.0).abs() < 0.01);
        assert!((zoomed.size.height - initial.size.height * 2.0).abs() < 0.01);
    }

    #[test]
    fn workflow_nodes_have_left_input_and_right_output_ports() {
        let mut store = CanvasStore::new(Graph::new());
        let node = store
            .add_node_with_ports(
                Node::new(
                    "operation",
                    CanvasPoint::new(0.0, 0.0),
                    NodeData::Operation {
                        label: "STEP".to_owned(),
                        source_path: PathBuf::from("assembly.sldasm"),
                    },
                ),
                workflow_ports(NodeId::new()),
            )
            .unwrap();
        let ports: Vec<_> = store.graph().node_ports(node).collect();
        assert_eq!(ports.len(), 2);
        assert!(ports.iter().any(|port| {
            port.key == super::INPUT_PORT_KEY
                && port.direction == PortDirection::In
                && port.side == Some(HandlePosition::Left)
        }));
        assert!(ports.iter().any(|port| {
            port.key == OUTPUT_PORT_KEY
                && port.direction == PortDirection::Out
                && port.side == Some(HandlePosition::Right)
        }));
    }

    #[test]
    fn bom_nodes_preserve_nested_hierarchy() {
        let mut store = CanvasStore::new(Graph::new());
        let assembly_node = store
            .add_node(Node::new(
                "solidworks_input",
                CanvasPoint { x: 0.0, y: 0.0 },
                NodeData::input(PathBuf::from("assembly.sldasm")),
            ))
            .unwrap();
        let assembly = sw_file_direct_acces::Assembly {
            name: "Root".to_owned(),
            configuration: "Default".to_owned(),
            configurations: vec!["Default".to_owned()],
            properties: CustomProperties::new(),
            components: vec![component(
                "Subassembly",
                "sub@Root",
                true,
                vec![
                    component("Bolt", "bolt@Sub/sub@Root", false, vec![]),
                    component(
                        "Nested",
                        "nested@Sub/sub@Root",
                        true,
                        vec![component(
                            "Plate",
                            "plate@Nested/nested@Sub/sub@Root",
                            false,
                            vec![],
                        )],
                    ),
                ],
            )],
        };

        add_bom_nodes(
            &mut store,
            assembly_node,
            assembly,
            CanvasPoint { x: 300.0, y: 50.0 },
        )
        .unwrap();

        let graph = store.graph();

        assert_eq!(graph.nodes.len(), 5);
        assert!(graph.edges.is_empty());
        let nodes: Vec<_> = graph
            .nodes
            .values()
            .filter(|node| matches!(node.data, NodeData::BomComponent { .. }))
            .collect();
        assert!(nodes.iter().all(|node| node.branch_parent.is_some()));
        let subassembly = nodes
            .iter()
            .find(|node| node.data.display_name() == "Subassembly")
            .unwrap();
        assert_eq!(subassembly.branch_parent, Some(assembly_node));
        let nested = nodes
            .iter()
            .find(|node| node.data.display_name() == "Nested")
            .unwrap();
        assert_eq!(nested.branch_parent, Some(subassembly.id));
        assert_eq!(
            nested.pos.x,
            300.0 + 1.0 * (BOM_NODE_WIDTH + BOM_HORIZONTAL_GAP)
        );
        let plate = nodes
            .iter()
            .find(|node| node.data.display_name() == "Plate")
            .unwrap();
        assert_eq!(plate.branch_parent, Some(nested.id));
        assert_eq!(
            plate.pos.x,
            300.0 + 2.0 * (BOM_NODE_WIDTH + BOM_HORIZONTAL_GAP)
        );
        assert!(nodes.iter().all(|node| {
            matches!(
                node.branch_connector,
                Some(BranchConnectorStyle {
                    route: Some(EdgeRoute::ForkSpine { .. }),
                    ..
                })
            )
        }));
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
