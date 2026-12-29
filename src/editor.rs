use crate::bom::add_bom_nodes;
use crate::node_data::{CustomProperties, NodeData, OperationKind, SolidWorksFileKind};
use crate::renderer::{canvas_appearance, create_node_renderer};
use crate::workflow::{
    branch_lineage, workflow_ports, BOM_HORIZONTAL_GAP, BOM_NODE_WIDTH, CanvasStore, INPUT_PORT_KEY,
    OPERATION_NODE_HEIGHT, OPERATION_NODE_WIDTH, OUTPUT_PORT_KEY, SOLIDWORKS_NODE_HEIGHT,
    SOLIDWORKS_NODE_WIDTH,
};
use gpui_kit::base::StyledExt;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::{DialogClose, DialogContent, DialogFooter};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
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

pub(crate) struct NodeContextMenu {
    position: Point<Pixels>,
    pub(crate) menu: Entity<PopupMenu>,
    _subscription: Subscription,
}

pub(crate) struct SwFlowEditor {
    pub(crate) entity_graph_store: Entity<CanvasStore>,
    pub(crate) canvas: Entity<FlowCanvas<CanvasStore>>,
    focus_handle: FocusHandle,
    pub(crate) node_context_menu: Option<NodeContextMenu>,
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
        canvas_profile.bindings.context_menu = true;

        let canvas = cx.new(|cx| {
            FlowCanvas::new("id", xgraph_store.clone(), create_node_renderer(), cx)
                .with_profile(canvas_profile)
                .with_appearance(canvas_appearance())
        });

        cx.subscribe_in(
            &canvas,
            window,
            |this, _, event: &FlowCanvasEvent, window, cx| match event {
                FlowCanvasEvent::WireDropped(drop) => {
                    this.on_wire_dropped(drop, window, cx);
                }
                FlowCanvasEvent::ContextMenu(request) => {
                    this.on_context_menu(request, window, cx);
                }
                _ => {}
            },
        )
        .detach();

        Self {
            entity_graph_store: xgraph_store,
            canvas,
            focus_handle: cx.focus_handle(),
            node_context_menu: None,
        }
    }

    fn on_context_menu(
        &mut self,
        request: &ContextMenuRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = ({
            let store = self.entity_graph_store.read(cx);
            request.owner_node(store)
        }) else {
            return;
        };

        self.show_node_context_menu(node, window.mouse_position(), window, cx);
    }

    fn show_node_context_menu(
        &mut self,
        node: NodeId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (has_children, collapsed, properties) = {
            let store = self.entity_graph_store.read(cx);
            let canvas = self.canvas.read(cx);
            let engine = canvas.engine();
            let view = engine.view();
            let properties = store
                .graph()
                .nodes
                .get(&node)
                .and_then(|node| match &node.data {
                    NodeData::SolidWorksInput { properties, .. }
                    | NodeData::BomComponent { properties, .. } => Some(properties.clone()),
                    NodeData::Operation { .. } => None,
                });
            (
                view.has_branch_children(node),
                view.is_collapsed(node),
                properties,
            )
        };
        let editor = cx.entity();
        let menu = PopupMenu::build(window, cx, |mut menu, _window, _cx| {
            if let Some(properties) = properties {
                let editor = editor.clone();
                menu = menu.item(PopupMenuItem::new("Voir les propriétés").on_click(
                    move |_, window, cx| {
                        editor.update(cx, |editor, cx| {
                            editor.show_node_properties(properties.clone(), window, cx);
                        });
                    },
                ));
            }
            if has_children {
                let editor = editor.clone();
                let label = if collapsed {
                    "Déplier les enfants"
                } else {
                    "Replier les enfants"
                };
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    editor.update(cx, |editor, cx| {
                        editor.toggle_branch_collapsed(node, window, cx);
                    });
                }));
            }
            let editor = editor.clone();
            menu.item(PopupMenuItem::new("Supprimer le nœud").danger().on_click(
                move |_, window, cx| {
                    editor.update(cx, |editor, cx| {
                        editor.delete_node(node, window, cx);
                    });
                },
            ))
        });
        let subscription = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, _, cx| {
            this.node_context_menu = None;
            cx.notify();
        });
        menu.read(cx).focus_handle(cx).focus(window, cx);
        self.node_context_menu = Some(NodeContextMenu {
            position,
            menu,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn toggle_branch_collapsed(
        &mut self,
        node: NodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.node_context_menu = None;
        self.canvas.update(cx, |canvas, cx| {
            canvas.toggle_view_collapsed(node, window, cx);
        });
        self.focus_handle.focus(window, cx);
    }

    fn show_node_properties(
        &mut self,
        properties: CustomProperties,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.node_context_menu = None;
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

    fn delete_node(&mut self, node: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        self.node_context_menu = None;
        let result = self.entity_graph_store.update(cx, |store, cx| {
            // The whole branch lineage goes in a single change: one undo
            // step restores the entire subtree, links included.
            let nodes = branch_lineage(store.graph(), node);
            let result = store.apply_changes(&[GraphChange::Delete {
                nodes,
                edges: Vec::new(),
            }]);
            cx.notify();
            cx.refresh_windows();
            result
        });
        if let Err(error) = result {
            eprintln!("Impossible de supprimer le nœud: {}", error);
        }
        // The context menu held the focus and is gone now: give it back to
        // the canvas, otherwise the next keystrokes (Ctrl+Z included) have
        // no dispatch target and never reach the editor handlers.
        let focus = self.canvas.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    fn undo(&mut self, _action: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        self.node_context_menu = None;
        self.canvas.update(cx, |canvas, cx| {
            canvas.undo(window, cx);
        });
        cx.notify();
    }

    fn redo(&mut self, _action: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        self.node_context_menu = None;
        self.canvas.update(cx, |canvas, cx| {
            canvas.redo(window, cx);
        });
        cx.notify();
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
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_drop(cx.listener(Self::on_file_dropped))
            .child(self.canvas.clone())
            .children(self.node_context_menu.as_ref().map(|context_menu| {
                deferred(
                    anchored()
                        .position(context_menu.position)
                        .snap_to_window_with_margin(px(8.))
                        .child(context_menu.menu.clone()),
                )
                .with_priority(gpui_kit::base::layer_priority(
                    gpui_kit::base::POPUP_PRIORITY,
                ))
            }))
    }
}
