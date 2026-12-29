use crate::bom::add_bom_nodes;
use crate::node_data::{CustomProperties, NodeData, OperationKind, SolidWorksFileKind};
use crate::renderer::{canvas_appearance, create_node_renderer};
use crate::workflow::{
    branch_lineage, workflow_ports, BOM_HORIZONTAL_GAP, BOM_NODE_WIDTH, CanvasStore, INPUT_PORT_KEY,
    OPERATION_NODE_HEIGHT, OPERATION_NODE_WIDTH, OPERATION_PORT_KEY, SOLIDWORKS_NODE_HEIGHT,
    SOLIDWORKS_NODE_WIDTH,
};
use gpui_kit::base::StyledExt;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::{DialogClose, DialogContent, DialogFooter};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::scroll::{Scrollable, ScrollableElement};
use gpui_kit::*;
use jellyflow::*;
use jellyflow_gpui_kit::*;
use std::path::{Path, PathBuf};

#[derive(Action, Clone, PartialEq)]
#[action(namespace = sw_flow, no_json, no_register)]
struct CreateOperationNode {
    source: NodeId,
    position: CanvasPoint,
    operation: OperationKind,
}

#[derive(Action, Clone, PartialEq)]
#[action(namespace = sw_flow, no_json, no_register)]
struct Undo;

#[derive(Action, Clone, PartialEq)]
#[action(namespace = sw_flow, no_json, no_register)]
struct Redo;

/// Actions offered by the selection bar, mirroring the study-canvas demo's
/// `StudyAction` rows.
#[derive(Clone, Copy)]
enum SelectionBarAction {
    Properties,
    ToggleFold,
    Delete,
}

pub(crate) struct SwFlowEditor {
    pub(crate) entity_graph_store: Entity<CanvasStore>,
    pub(crate) canvas: Entity<FlowCanvas<CanvasStore>>,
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

impl SwFlowEditor {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Undo/redo stay available wherever the focus sits in the window: the
        // keymap dispatches these actions before the canvas sees the raw key,
        // and the editor handler consumes them, so the canvas built-in
        // shortcut never fires twice. `gpui_kit::KeyBinding` is qualified
        // because jellyflow exports a KeyBinding of its own.
        cx.bind_keys([
            gpui_kit::KeyBinding::new("ctrl-z", Undo, None),
            gpui_kit::KeyBinding::new("cmd-z", Undo, None),
            gpui_kit::KeyBinding::new("ctrl-shift-z", Redo, None),
            gpui_kit::KeyBinding::new("cmd-shift-z", Redo, None),
            gpui_kit::KeyBinding::new("ctrl-y", Redo, None),
            gpui_kit::KeyBinding::new("cmd-y", Redo, None),
        ]);
        let graph: Graph<NodeData, (), ()> = Graph::new();
        let workflowstore = CanvasStore::new(graph);
        let xgraph_store = cx.new(|_| workflowstore);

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
        // No right-click context menu: node actions live in the selection bar
        // the canvas floats above the selected nodes (bindings.context_menu
        // defaults to false).
        // Hierarchy links are locked: no reconnect knobs (which would allow
        // dragging a branch onto another parent), no cut gesture, no container
        // drops. The workflow preset already disables the detach zone, child
        // zone, merge mode and sibling reordering.
        canvas_profile.scene.show_reconnect_knobs = false;
        canvas_profile.bindings.right_ctrl_cut = false;
        canvas_profile.drop.enable_container_drop = false;

        // The selection bar runs its actions on the editor through this weak
        // handle, the same way the study-canvas demo passes its workspace.
        let weak_self = cx.entity().downgrade();
        let canvas = cx.new(|cx| {
            FlowCanvas::new("id", xgraph_store.clone(), create_node_renderer(), cx)
                .with_profile(canvas_profile)
                .with_appearance(canvas_appearance())
                .with_selection_overlay_renderer(selection_overlay_renderer(
                    move |store: &Entity<CanvasStore>,
                          ctx: &SelectionOverlayContext,
                          _window: &mut Window,
                          cx: &mut App| {
                        selection_bar(store, ctx, &weak_self, cx)
                    },
                ))
        });

        cx.subscribe_in(
            &canvas,
            window,
            |this, _, event: &FlowCanvasEvent, window, cx| match event {
                FlowCanvasEvent::WireDropped(drop) => {
                    this.on_wire_dropped(drop, window, cx);
                }
                FlowCanvasEvent::Engine(CanvasEvent::SelectionChanged { selection, .. }) => {
                    // Hierarchy links are locked: keep branch lines out of the
                    // selection so the Delete key can never detach a child from
                    // its parent. Node and edge selection are preserved.
                    if !selection.structural_branches.is_empty() {
                        let mut cleaned = selection.clone();
                        cleaned.structural_branches.clear();
                        this.canvas.update(cx, |canvas, cx| {
                            canvas.set_selection(cleaned, cx);
                        });
                    }
                }
                _ => {}
            },
        )
        .detach();

        Self {
            entity_graph_store: xgraph_store,
            canvas,
            focus_handle: cx.focus_handle(),
        }
    }

    fn toggle_branch_collapsed(
        &mut self,
        node: NodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.canvas.update(cx, |canvas, cx| {
            canvas.toggle_view_collapsed(node, window, cx);
        });
        // The selection bar never holds focus, but make sure keystrokes
        // keep a dispatch target on the canvas afterwards.
        let focus = self.canvas.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    fn show_node_properties(
        &mut self,
        properties: CustomProperties,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("Propriétés du nœud")
                .child(DialogContent::new().child(custom_properties_content(properties.clone())))
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|button: Button| button.label("Fermer"))),
                )
        });
        cx.notify();
    }

    fn delete_nodes(&mut self, nodes: &[NodeId], window: &mut Window, cx: &mut Context<Self>) {
        let result = self.entity_graph_store.update(cx, |store, cx| {
            // The whole branch lineage of every selected node goes in a
            // single change: one undo step restores the entire subtrees,
            // links included.
            let mut lineage: Vec<NodeId> = Vec::new();
            for node in nodes {
                for id in branch_lineage(store.graph(), *node) {
                    if !lineage.contains(&id) {
                        lineage.push(id);
                    }
                }
            }
            let result = store.apply_changes(&[GraphChange::Delete {
                nodes: lineage,
                edges: Vec::new(),
            }]);
            cx.notify();
            cx.refresh_windows();
            result
        });
        if let Err(error) = result {
            eprintln!("Impossible de supprimer le nœud: {}", error);
        }
        // Keep keystrokes (Ctrl+Z included) dispatched to the canvas, so they
        // keep bubbling up to the editor handlers.
        let focus = self.canvas.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    fn undo(&mut self, _action: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.update(cx, |canvas, cx| {
            canvas.undo(window, cx);
        });
        cx.notify();
    }

    fn redo(&mut self, _action: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.update(cx, |canvas, cx| {
            canvas.redo(window, cx);
        });
        cx.notify();
    }

    fn on_wire_dropped(&mut self, drop: &WireDrop, window: &mut Window, cx: &mut Context<Self>) {
        if drop.reconnecting_edge.is_some() {
            return;
        }

        // Only the orange operations port opens the operation menu: a wire
        // dragged from the hierarchy-side `out` dot or anywhere else keeps
        // doing nothing, so the two connectors stay independent.
        let from_operation_port = {
            let store = self.entity_graph_store.read(cx);
            match drop.from.anchor {
                EdgeAnchor::Port(port_id) => store
                    .graph()
                    .ports
                    .values()
                    .any(|port| port.id == port_id && port.key == OPERATION_PORT_KEY),
                _ => false,
            }
        };
        if !from_operation_port {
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
                // The wire starts at the orange operations port, not at the
                // hierarchy-side `out` dot.
                let source_port = transaction
                    .graph()
                    .ports
                    .values()
                    .find(|port| port.node == action.source && port.key == OPERATION_PORT_KEY)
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

/// The action bar the canvas floats above the current selection, the same
/// mechanism as the jellyflow study-canvas demo (`selection_bar` in
/// examples/study-canvas/src/app/chrome.rs): one row of buttons, dimmed when
/// disabled. It appears as soon as a node is selected with the left button
/// and follows the selection (zoom, pan, multi-select) — jellyflow places
/// it, hides it during gestures and registers it as a click occluder.
///
/// Built from the graph only: the renderer runs while the canvas paints, so
/// it must not borrow the canvas entity. Actions run on the editor through
/// the weak host handle, like the demo's `host.update(...)`.
fn selection_bar(
    store: &Entity<CanvasStore>,
    ctx: &SelectionOverlayContext,
    host: &WeakEntity<SwFlowEditor>,
    cx: &App,
) -> Div {
    let graph = store.read(cx).graph();
    let nodes: Vec<NodeId> = ctx
        .selected_nodes
        .iter()
        .copied()
        .filter(|id| graph.nodes.contains_key(id))
        .collect();
    if nodes.is_empty() {
        return div();
    }
    let single = nodes.len() == 1;
    let properties = if single {
        graph.nodes.get(&nodes[0]).and_then(|node| match &node.data {
            NodeData::SolidWorksInput { properties, .. }
            | NodeData::BomComponent { properties, .. } => Some(properties.clone()),
            NodeData::Operation { .. } => None,
        })
    } else {
        None
    };
    let has_children = single
        && graph
            .nodes
            .values()
            .any(|node| node.branch_parent == Some(nodes[0]));
    let items: [(&str, &str, bool, SelectionBarAction); 3] = [
        (
            "properties",
            "Propriétés",
            properties.is_some(),
            SelectionBarAction::Properties,
        ),
        (
            "fold",
            "Plier / Déplier",
            has_children,
            SelectionBarAction::ToggleFold,
        ),
        ("delete", "Supprimer", true, SelectionBarAction::Delete),
    ];
    // Dark palette, identical to the demo's.
    let surface = hsla(0.62, 0.22, 0.16, 1.0);
    let border = hsla(0.62, 0.22, 0.33, 1.0);
    let text = hsla(0.61, 0.16, 0.93, 1.0);
    let hover = hsla(0.62, 0.24, 0.25, 1.0);
    div()
        .flex()
        .items_center()
        .gap(px(1.0))
        .p(px(2.0))
        .rounded(px(9.0))
        .border_1()
        .border_color(border)
        .bg(surface)
        .shadow_md()
        .children(items.into_iter().map(|(id, label, enabled, action)| {
            let host = host.clone();
            let nodes = nodes.clone();
            let properties = properties.clone();
            let button = div()
                .id(format!("selection-bar-{id}"))
                .test_support()
                .aria_label(label)
                .h(px(24.0))
                .min_w(px(24.0))
                .px(px(7.0))
                .rounded(px(5.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .font_medium()
                .text_color(text)
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .child(label);
            if enabled {
                button.on_click(move |_, window, cx| {
                    let _ = host.update(cx, |this, cx| match action {
                        SelectionBarAction::Properties => {
                            if let Some(properties) = properties.clone() {
                                this.show_node_properties(properties, window, cx);
                            }
                        }
                        SelectionBarAction::ToggleFold => {
                            if let [node] = nodes.as_slice() {
                                this.toggle_branch_collapsed(*node, window, cx);
                            }
                        }
                        SelectionBarAction::Delete => {
                            this.delete_nodes(&nodes, window, cx);
                        }
                    });
                })
            } else {
                button.opacity(0.4).cursor_default()
            }
        }))
}

impl Render for SwFlowEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::create_operation_node))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_drop(cx.listener(Self::on_file_dropped))
            .child(self.canvas.clone())
    }
}
