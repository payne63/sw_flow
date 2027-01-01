use crate::bom::add_bom_nodes;
use crate::editor::{
    SOLIDWORKS_DOCUMENT_EXTENSIONS, SwFlowEditor, PrinterSlot, SelectOperationPrinter,
    drop_plan_dxf_entry, format_measure, normalized_path_key, operation_source_paths,
    orange_connector_entries, refresh_child_assemblies, search_nodes, show_message_dialog,
};
use crate::flatlist::{
    DxfQuantityRow, FlatPartRow, MissingPlanRow, collect_flat_part_rows_from,
    collect_missing_plan_candidates_from, missing_plan_rows, write_dxf_quantities_excel,
    write_flat_parts_excel, write_missing_plans_excel,
};
use crate::node_data::{
    CustomProperties, NodeData, OperationKind, SolidWorksFileKind, group_title, operation_colors,
    operation_orange_colors, plan_colors,
};
use crate::operations::{
    PaperSizeGroup, exported_quantity_rows, find_plan_files, paper_size_group,
};
use crate::persistence::{SavedGraph, load_graph_from_path, save_graph_to_path};
use crate::renderer::{
    OPERATION_INPUT_RATIO, OPERATION_ORANGE_PORT_RATIO, OPERATION_PORT_RATIO,
    SEARCH_DIM_WASH_OPACITY, canvas_appearance, create_node_renderer,
    create_node_renderer_with_derived_branches, edge_style, node_is_operation, ratio_for_top,
};
use crate::workflow::{
    assembly_node_ports, branch_lineage, downward_shift_to_clear, file_node_ports,
    free_import_position, migrate_operation_ports, operation_node_height, operation_node_ports,
    operation_ports_for_kind,
    operation_document_scope, operation_scope, sheet_metal_paths_under,
    sheet_metal_quantity_rows_under, sync_group_memberships,
    workflow_ports, BOM_HORIZONTAL_GAP, BOM_NODE_HEIGHT, BOM_NODE_WIDTH, BOM_VERTICAL_GAP,
    CanvasStore, INPUT_PORT_KEY, OPERATION_NODE_HEIGHT, OPERATION_NODE_WIDTH,
    OPERATION_ORANGE_PORT_KEY, OPERATION_PORT_KEY, OUTPUT_PORT_KEY, PLANS_OPERATION_NODE_HEIGHT,
    PRINT_OPERATION_NODE_HEIGHT, SOLIDWORKS_NODE_HEIGHT, SOLIDWORKS_NODE_WIDTH,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{AppContext as _, Focusable as _, Styled as _};
use jellyflow::{
    BranchConnectorStyle, BranchLayoutMode, CanvasPoint, CanvasProfile, CanvasRect, CanvasSize,
    Edge, EdgeKind, EdgeRoute, EmphasisMode, Graph, GraphChange, GraphSource as _, HandlePosition,
    Node, NodeId, NodeSizing, Port, PortDirection, StructuralConnectorMode, ViewRect,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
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
        sheet_metal: Default::default(),
        transform: None,
        children,
    }
}

/// Instance whose document is chosen independently of its instance name:
/// several instances can share one `file_name` while keeping distinct names
/// and paths, like real SolidWorks copies of the same part.
fn instance(
    name: &str,
    path: &str,
    file_name: &str,
    is_assembly: bool,
    children: Vec<sw_file_direct_acces::Component>,
) -> sw_file_direct_acces::Component {
    sw_file_direct_acces::Component {
        name: name.to_owned(),
        path: path.to_owned(),
        model: file_name
            .rsplit_once('.')
            .map(|(stem, _)| stem)
            .unwrap_or(file_name)
            .to_owned(),
        file_path: Some(format!("C:\\components\\{file_name}")),
        is_assembly,
        suppressed: false,
        hidden: false,
        properties: CustomProperties::new(),
        sheet_metal: Default::default(),
        transform: None,
        children,
    }
}

/// Assembly fabrication for the deep-refresh tests.
fn assembly(
    name: &str,
    components: Vec<sw_file_direct_acces::Component>,
) -> sw_file_direct_acces::Assembly {
    sw_file_direct_acces::Assembly {
        name: name.to_owned(),
        configuration: "Default".to_owned(),
        configurations: vec!["Default".to_owned()],
        properties: CustomProperties::new(),
        components,
    }
}

/// Bounds in window-independent pixels for assertions on painted primitives.
fn painted_quad_bounds(quad: &gpui::Quad, scale: f32) -> gpui::Bounds<f32> {
    quad.bounds.map(|value| value.as_f32() / scale)
}

fn bounds_center(bounds: &gpui::Bounds<f32>) -> (f32, f32) {
    (
        bounds.origin.x + bounds.size.width / 2.0,
        bounds.origin.y + bounds.size.height / 2.0,
    )
}

fn painted_path_colors(
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> Vec<(gpui::Bounds<f32>, Option<gpui::Hsla>)> {
    window.draw(cx).clear(cx);
    let scale = window.scale_factor();
    let scene = window.rendered_scene();
    let mut paints = Vec::new();
    let mut curves = Vec::new();
    let mut tiles = Vec::new();
    for path in &scene.paths {
        path.append_to(&mut paints, &mut curves, &mut tiles);
    }
    paints
        .into_iter()
        .map(|paint| {
            (
                paint.bounds.map(|value| value.as_f32() / scale),
                paint.color.as_solid(),
            )
        })
        .collect()
}

fn has_horizontal_stub(
    paints: &[(gpui::Bounds<f32>, Option<gpui::Hsla>)],
    color: gpui::Hsla,
    min_x: f32,
    max_x: f32,
    y: f32,
    max_height: f32,
) -> bool {
    paints.iter().any(|(bounds, candidate_color)| {
        let right = bounds.origin.x + bounds.size.width;
        let center_y = bounds.origin.y + bounds.size.height / 2.0;
        *candidate_color == Some(color)
            && (bounds.origin.x - min_x).abs() < 2.0
            && (right - max_x).abs() < 2.0
            && (center_y - y).abs() < 1.0
            && bounds.size.width >= 6.0
            && bounds.size.width <= 16.0
            && bounds.size.height < max_height
    })
}

#[gpui_kit::test]
fn fixed_node_visual_size_matches_geometry_when_zoomed_out(cx: &mut gpui_kit::TestAppContext) {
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
    let store = cx.new(|_| store);
    let rects = Rc::new(RefCell::new(Vec::new()));
    let captured = rects.clone();
    let renderer = jellyflow_gpui_kit::node_renderer_mut(move |store, ctx, window, cx| {
        captured.borrow_mut().push(ctx.item.screen_rect());
        create_node_renderer(None)(store, ctx, window, cx)
    });
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new("zoom-size-test", store.clone(), renderer, cx)
                .with_appearance(canvas_appearance())
        },
    );
    let window_handle = window.into();
    let canvas = window.root(cx).unwrap();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();
    ui.update(|window, cx| {
        let focus = canvas.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    ui.dispatch_keystroke(
        window_handle,
        gpui_kit::Keystroke::parse(if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        })
        .unwrap(),
    );
    for zoom in [1.0, 0.5, 0.25] {
        ui.update(|window, cx| {
            canvas.update(cx, |canvas, cx| canvas.set_zoom(zoom, None, window, cx));
        });
        ui.refresh().unwrap();
        let actual = rects.borrow().last().copied().unwrap();
        let painted = ui.update(|window, cx| {
            window.draw(cx).clear(cx);
            let scale = window.scale_factor();
            window
                .painted_quads()
                .into_iter()
                .filter(|quad| {
                    let bounds = quad.bounds.map(|value| value.as_f32() / scale);
                    (bounds.origin.x - actual.origin.x).abs() < 1.0
                        && (bounds.origin.y - actual.origin.y).abs() < 1.0
                        && bounds.size.width > 50.0
                        && bounds.size.height > 20.0
                })
                .map(|quad| {
                    (
                        quad.bounds.map(|value| value.as_f32() / scale),
                        quad.border_widths.top.as_f32() / scale,
                        quad.border_color,
                    )
                })
                .collect::<Vec<_>>()
        });
        assert!(!painted.is_empty());
        let selection_color = ui.read(|cx| canvas.read(cx).appearance().theme.edge_selected);
        for (bounds, border_width, border_color) in painted {
            assert!(
                (bounds.origin.x - actual.origin.x).abs() < 0.01
                    && (bounds.origin.y - actual.origin.y).abs() < 0.01
                    && (bounds.size.width - actual.size.width).abs() < 0.01
                    && (bounds.size.height - actual.size.height).abs() < 0.01,
                "zoom={zoom} actual={actual:?} painted={bounds:?} width={border_width} color={border_color:?}"
            );
            if border_color == selection_color {
                assert!((border_width - 2.0).abs() < 0.01);
            }
        }
        ui.read(|cx| {
            let canvas = canvas.read(cx);
            assert!(canvas.engine().keyboard_focus_visible());
            assert!(canvas.selection().nodes.contains(&source));
        });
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
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    let target = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(600.0, 100.0),
                NodeData::Operation {
                    include_children: false,
                    label: "STEP".to_owned(),
                    source_paths: vec![PathBuf::from("assembly.sldasm")],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
            operation_node_ports(NodeId::new()),
        )
        .unwrap();
    let source_port = store
        .graph()
        .ports
        .values()
        .find(|port| port.node == source && port.key == OPERATION_PORT_KEY)
        .unwrap()
        .id;
    let target_port = store
        .graph()
        .ports
        .values()
        .find(|port| port.node == target && port.key == INPUT_PORT_KEY)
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
    // Capture each node's screen rect separately: the two nodes have
    // different widths now.
    let source_rect = Rc::new(RefCell::new(ViewRect::default()));
    let target_rect = Rc::new(RefCell::new(ViewRect::default()));
    let (captured_source, captured_target) = (source_rect.clone(), target_rect.clone());
    let renderer = jellyflow_gpui_kit::node_renderer_mut(move |store, ctx, window, cx| {
        let rect = ctx.item.screen_rect();
        if ctx.item.id == source {
            *captured_source.borrow_mut() = rect;
        }
        if ctx.item.id == target {
            *captured_target.borrow_mut() = rect;
        }
        create_node_renderer(None)(store, ctx, window, cx)
    });
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)),
        |_, cx| jellyflow_gpui_kit::FlowCanvas::new("zoom-test", store.clone(), renderer, cx),
    );
    let canvas = window.root(cx).unwrap();
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();
    let initial_source = *source_rect.borrow();
    let initial_target = *target_rect.borrow();
    assert!((initial_source.size.width - SOLIDWORKS_NODE_WIDTH).abs() < 0.01);
    assert!((initial_target.size.width - OPERATION_NODE_WIDTH).abs() < 0.01);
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
    let zoomed_source = *source_rect.borrow();
    let zoomed_target = *target_rect.borrow();
    assert!((zoomed_source.size.width - initial_source.size.width * 2.0).abs() < 0.01);
    assert!((zoomed_target.size.width - initial_target.size.width * 2.0).abs() < 0.01);
    assert!((zoomed_target.size.height - initial_target.size.height * 2.0).abs() < 0.01);
}

#[test]
fn operation_nodes_have_a_single_left_input_port() {
    let mut store = CanvasStore::new(Graph::new());
    let node = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(0.0, 0.0),
                NodeData::Operation {
                    include_children: false,
                    label: "STEP".to_owned(),
                    source_paths: vec![PathBuf::from("assembly.sldasm")],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            ),
            operation_node_ports(NodeId::new()),
        )
        .unwrap();
    let ports: Vec<_> = store.graph().node_ports(node).collect();
    // A single connector: the input port on the left, drawn purple, where
    // the incoming wire attaches. No white junction ports, no right side.
    assert_eq!(ports.len(), 1);
    assert!(ports.iter().any(|port| {
        port.key == INPUT_PORT_KEY
            && port.direction == PortDirection::In
            && port.side == Some(HandlePosition::Left)
    }));
    // Operation nodes share the part (BOM) nodes' width.
    assert_eq!(OPERATION_NODE_WIDTH, BOM_NODE_WIDTH);
}

#[gpui_kit::test]
fn dotted_wire_style_targets_operation_nodes_only(cx: &mut gpui_kit::TestAppContext) {
    let mut store = CanvasStore::new(Graph::new());
    let operation = store
        .add_node(Node::new(
            "operation",
            CanvasPoint::new(0.0, 0.0),
            NodeData::Operation {
                include_children: false,
                label: "STEP".to_owned(),
                source_paths: vec![PathBuf::from("assembly.sldasm")],
                printer_a4_a3: None,
                printer_a2_a0: None,
            },
        ))
        .unwrap();
    let part = store
        .add_node(Node::new(
            "solidworks_input",
            CanvasPoint::new(0.0, 0.0),
            NodeData::input(PathBuf::from("assembly.sldasm")),
        ))
        .unwrap();
    assert!(node_is_operation(&store, operation));
    assert!(!node_is_operation(&store, part));
    let orange_operation = store
        .add_node(Node::new(
            "operation",
            CanvasPoint::new(0.0, 0.0),
            NodeData::Operation {
                include_children: true,
                label: "STEP".to_owned(),
                source_paths: vec![PathBuf::from("assembly.sldasm")],
                printer_a4_a3: None,
                printer_a2_a0: None,
            },
        ))
        .unwrap();
    let store = cx.new(|_| store);

    cx.update(|cx| {
        // Every link, operation wires included, shares the same 3 px stroke.
        assert_eq!(canvas_appearance().edge_stroke_width, 3.0);
        let target = |source, target| jellyflow::EdgeStyleTarget::Edge {
            view_edge: jellyflow::ViewEdgeId::Authored(jellyflow::EdgeId::from_u64(1)),
            source,
            target,
            effective_source: source,
            effective_target: target,
            branch_depth: 0,
            root_branch: None,
            kind: EdgeKind::Flow,
            selected: false,
            hovered: false,
            proxied: false,
            marked_for_cut: false,
            splice_target: false,
            emphasis: jellyflow::NodeEmphasis::Normal,
        };
        let operation_style = edge_style(&store, &target(part, operation), cx);
        assert_eq!(operation_style.color, Some(operation_colors().1.into()));
        assert_eq!(operation_style.dash, Some(Some((10.0, 5.0))));
        assert_eq!(operation_style.cap, Some(jellyflow::StrokeCap::Round));

        // A wire to a node + children operation node wears the orange accent.
        let orange_style = edge_style(&store, &target(part, orange_operation), cx);
        assert_eq!(orange_style.color, Some(operation_orange_colors().1.into()));
        assert_eq!(orange_style.dash, Some(Some((10.0, 5.0))));

        let default_style = edge_style(&store, &target(operation, part), cx);
        assert_eq!(default_style, jellyflow_gpui_kit::EdgeStyle::new());
    });
}

/// Branch wires that land on a plan card wear the plan yellow, like the plan
/// cards' parent-side dot; other wires keep the default style.
#[gpui_kit::test]
fn plan_branch_wires_wear_the_plan_yellow(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    let plans_operation = store
        .add_node(Node::new(
            "operation",
            CanvasPoint::new(0.0, 0.0),
            NodeData::Operation {
                include_children: false,
                label: OperationKind::Plans.label().to_owned(),
                source_paths: vec![PathBuf::from("piece.SLDPRT")],
                printer_a4_a3: None,
                printer_a2_a0: None,
            },
        ))
        .unwrap();
    let plan = store
        .add_node(
            Node::new(
                "plan",
                CanvasPoint::new(300.0, 0.0),
                NodeData::Plan {
                    path: PathBuf::from("piece.SLDDRW"),
                },
            )
            .with_branch_parent(plans_operation, 0),
        )
        .unwrap();
    let part = store
        .add_node(Node::new(
            "solidworks_input",
            CanvasPoint::new(0.0, 200.0),
            NodeData::input(PathBuf::from("piece.SLDPRT")),
        ))
        .unwrap();
    let store = cx.new(|_| store);

    cx.update(|cx| {
        let target = |source, target| jellyflow::EdgeStyleTarget::Edge {
            view_edge: jellyflow::ViewEdgeId::Authored(jellyflow::EdgeId::from_u64(1)),
            source,
            target,
            effective_source: source,
            effective_target: target,
            branch_depth: 0,
            root_branch: None,
            kind: EdgeKind::Structural,
            selected: false,
            hovered: false,
            proxied: false,
            marked_for_cut: false,
            splice_target: false,
            emphasis: jellyflow::NodeEmphasis::Normal,
        };
        // The branch wire from the Plans operation node to its plan card.
        let plan_style = edge_style(&store, &target(plans_operation, plan), cx);
        assert_eq!(
            plan_style,
            jellyflow_gpui_kit::EdgeStyle::new().with_color(plan_colors().1.into())
        );
        // A wire that does not land on a plan keeps the default style.
        let default_style = edge_style(&store, &target(plans_operation, part), cx);
        assert_eq!(default_style, jellyflow_gpui_kit::EdgeStyle::new());
    });
}

#[gpui_kit::test]
fn running_operation_shows_its_stage_on_the_node_card(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    let (canvas, node) = ui.update(|_, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        let canvas = editor.read(cx).canvas.clone();
        let node = store.update(cx, |store, _| {
            store
                .add_node_with_ports(
                    Node::new(
                        "operation",
                        CanvasPoint::new(100.0, 100.0),
                        NodeData::Operation {
                            include_children: false,
                            label: "Creation Dxf".to_owned(),
                            source_paths: vec![PathBuf::from("root.SLDASM")],
                            printer_a4_a3: None,
                            printer_a2_a0: None,
                        },
                    )
                    .with_fixed_size(CanvasSize::new(
                        OPERATION_NODE_WIDTH,
                        OPERATION_NODE_HEIGHT,
                    )),
                    operation_node_ports(NodeId::new()),
                )
                .unwrap()
        });
        editor.update(cx, |this, cx| {
            this.set_operation_stage(node, "Export de 2 fichier(s)…".to_owned(), cx);
        });
        (canvas, node)
    });
    ui.refresh().unwrap();
    // While the stage is published, the card exposes it (and hides the
    // Process button): the accessible label carries the stage message.
    ui.read(|cx| {
        let label = canvas
            .read(cx)
            .accessible_node_label(node)
            .expect("operation node label");
        assert!(
            label.contains("Export de 2 fichier(s)…"),
            "stage missing from the card label: {label}"
        );
    });
    // Clearing the stage restores the plain card.
    ui.update(|_, cx| {
        editor.update(cx, |this, cx| this.clear_operation_stage(node, cx));
    });
    ui.refresh().unwrap();
    ui.read(|cx| {
        let label = canvas
            .read(cx)
            .accessible_node_label(node)
            .expect("operation node label");
        assert!(
            !label.contains("Export de 2 fichier(s)…"),
            "stage still shown after clear: {label}"
        );
    });
}

#[gpui_kit::test]
fn operation_node_visuals_cover_card_ports_hover_selection_and_shadow(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    let operation = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(100.0, 100.0),
                NodeData::Operation {
                    include_children: false,
                    label: "STEP".to_owned(),
                    source_paths: vec![PathBuf::from("assembly.sldasm")],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
            operation_node_ports(NodeId::new()),
        )
        .unwrap();
    let store = cx.new(|_| store);
    // Capture the node's screen rect so the dot assertions stay valid
    // whatever the viewport offset is.
    let node_rect = Rc::new(RefCell::new(ViewRect::default()));
    let captured_rect = node_rect.clone();
    let renderer = jellyflow_gpui_kit::node_renderer_mut(move |store, ctx, window, cx| {
        if ctx.item.id == operation {
            *captured_rect.borrow_mut() = ctx.item.screen_rect();
        }
        create_node_renderer(None)(store, ctx, window, cx)
    });
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new("op-dot-test", store.clone(), renderer, cx)
        },
    );
    let window_handle = window.into();
    let canvas = window.root(cx).unwrap();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();
    let rect = *node_rect.borrow();
    let dots = ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        window
            .painted_quads()
            .into_iter()
            .filter_map(|quad| {
                let bounds = quad.bounds.map(|value| value.as_f32() / scale);
                // Visible port dots are 12px squares (with fixed 14px hit
                // boxes); the Process button and card are far outside this range.
                (bounds.size.width >= 6.0
                    && bounds.size.width <= 16.0
                    && bounds.size.height >= 6.0
                    && bounds.size.height <= 16.0)
                    .then(|| bounds)
            })
            .collect::<Vec<_>>()
    });
    let dot_size = 12.0_f32;
    let port_center_inset = 12.0_f32;
    let port_ratio_track = 10.0_f32;
    let centers: Vec<(f32, f32)> = dots
        .iter()
        .map(|bounds| {
            (
                bounds.origin.x + bounds.size.width / 2.0,
                bounds.origin.y + bounds.size.height / 2.0,
            )
        })
        .collect();
    let near = |target: (f32, f32)| {
        centers
            .iter()
            .any(|center| (center.0 - target.0).abs() < 3.0 && (center.1 - target.1).abs() < 3.0)
    };
    // Single connector: left side below the title band, drawn purple.
    let left_middle = (
        rect.origin.x + port_center_inset,
        rect.origin.y + (rect.size.height - port_ratio_track) * OPERATION_INPUT_RATIO
            + port_ratio_track / 2.0,
    );
    assert!(
        near(left_middle),
        "no connector dot at middle-left {left_middle:?}: {centers:?}"
    );
    let resting_dot = dots
        .iter()
        .find(|bounds| {
            let center = bounds_center(bounds);
            (center.0 - left_middle.0).abs() < 3.0
                && (center.1 - left_middle.1).abs() < 3.0
        })
        .expect("resting connector dot painted");
    assert!((resting_dot.size.width - dot_size).abs() < 0.1);
    assert!((resting_dot.size.height - dot_size).abs() < 0.1);
    let dot_background = ui
        .update(|window, cx| {
            window.draw(cx).clear(cx);
            let scale = window.scale_factor();
            window.painted_quads().into_iter().find_map(|quad| {
                let bounds = quad.bounds.map(|value| value.as_f32() / scale);
                let center = (
                    bounds.origin.x + bounds.size.width / 2.0,
                    bounds.origin.y + bounds.size.height / 2.0,
                );
                (bounds.size.width >= 6.0
                    && bounds.size.width <= 16.0
                    && bounds.size.height >= 6.0
                    && bounds.size.height <= 16.0
                    && (center.0 - left_middle.0).abs() < 3.0
                    && (center.1 - left_middle.1).abs() < 3.0)
                    .then(|| quad.background.as_solid())
            })
        })
        .expect("purple connector quad painted");
    assert_eq!(dot_background, Some(gpui_kit::rgb(0xB07AFF).into()));
    let (card_painted, header_painted, process_background) = ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        let quads = window.painted_quads();
        let bounds_of = |quad: &gpui::Quad| quad.bounds.map(|value| value.as_f32() / scale);
        let card_painted = quads.iter().any(|quad| {
            let bounds = bounds_of(quad);
            (bounds.origin.x - rect.origin.x).abs() < 0.01
                && (bounds.origin.y - rect.origin.y).abs() < 0.01
                && (bounds.size.width - rect.size.width).abs() < 0.01
                && (bounds.size.height - rect.size.height).abs() < 0.01
                && quad.background.as_solid() == Some(gpui_kit::rgb(0x1A1E27).into())
        });
        let header_painted = quads.iter().any(|quad| {
            let bounds = bounds_of(quad);
            // The 6 px frame padding starts inside the card's 1 px border.
            (bounds.origin.x - rect.origin.x - 7.0).abs() < 1.0
                && (bounds.origin.y - rect.origin.y - 7.0).abs() < 1.0
                && (bounds.size.width - rect.size.width + 14.0).abs() < 1.0
                && bounds.size.height > 10.0
                && bounds.size.height < 30.0
                && quad.background.as_solid() == Some(gpui_kit::rgb(0x58347E).into())
        });
        let process_background = quads
            .iter()
            .find(|quad| {
                let bounds = bounds_of(quad);
                bounds.size.width > 40.0
                    && bounds.size.width < 80.0
                    && bounds.size.height > 15.0
                    && bounds.size.height < 25.0
                    && bounds.origin.x >= rect.origin.x
                    && bounds.origin.y >= rect.origin.y
                    && bounds.origin.x + bounds.size.width <= rect.origin.x + rect.size.width + 1.0
                    && bounds.origin.y + bounds.size.height
                        <= rect.origin.y + rect.size.height + 1.0
            })
            .and_then(|quad| quad.background.as_solid());
        (card_painted, header_painted, process_background)
    });
    assert!(card_painted, "dark operation card painted");
    assert!(header_painted, "purple operation header painted");
    assert_eq!(process_background, Some(gpui_kit::rgb(0xB07AFF).into()));
    // No dot anywhere on the right side (neither at the middle nor at the
    // old upper operation-dot position).
    let right_x = rect.origin.x + rect.size.width - port_center_inset;
    assert!(
        !centers
            .iter()
            .any(|center| (center.0 - right_x).abs() < 3.0),
        "unexpected dot on the right side: {centers:?}"
    );

    let (shadow_painted, card_outline_painted, port_outline_painted) = ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        let scene = window.rendered_scene();
        let shadow_painted = scene.shadows.iter().any(|shadow| {
            let bounds = shadow.shape_bounds.map(|value| value.as_f32() / scale);
            (bounds.origin.x - rect.origin.x).abs() < 2.0
                && (bounds.origin.y - rect.origin.y - 4.0).abs() < 2.0
                && (bounds.size.width - rect.size.width).abs() < 4.0
                && (bounds.size.height - rect.size.height).abs() < 4.0
                && (shadow.blur_radius.as_f32() / scale - 14.0).abs() < 0.1
                && (shadow.color.a - 0.33).abs() < 0.02
        });
        let card_outline_painted = scene.quads.iter().any(|quad| {
            let bounds = painted_quad_bounds(quad, scale);
            (bounds.size.width - rect.size.width).abs() < 4.0
                && (bounds.size.height - rect.size.height).abs() < 4.0
                && (quad.border_widths.top.as_f32() / scale - 1.0).abs() < 0.01
                && quad.border_color == gpui_kit::rgb(0x303748).into()
        });
        let port_outline_painted = scene.quads.iter().any(|quad| {
            let bounds = painted_quad_bounds(quad, scale);
            let center = bounds_center(&bounds);
            bounds.size.width >= 8.0
                && bounds.size.width <= 16.0
                && bounds.size.height >= 8.0
                && bounds.size.height <= 16.0
                && (center.0 - left_middle.0).abs() < 3.0
                && (center.1 - left_middle.1).abs() < 3.0
                && (quad.border_widths.top.as_f32() / scale - 1.0).abs() < 0.01
                && quad.border_color == gpui_kit::rgb(0x10141C).into()
        });
        (shadow_painted, card_outline_painted, port_outline_painted)
    });
    assert!(shadow_painted, "operation card shadow missing from scene");
    assert!(card_outline_painted, "default card outline missing from scene");
    assert!(
        port_outline_painted,
        "dark connector outline missing from scene"
    );

    // Headless hover: dispatch through GPUI's normal event path, never through
    // the operating system or the physical mouse.
    ui.simulate_mouse_move(
        gpui_kit::Point::new(gpui_kit::px(left_middle.0), gpui_kit::px(left_middle.1)),
        None,
        gpui_kit::Modifiers::default(),
    );
    ui.refresh().unwrap();
    let (hovered_dot, white_outline_painted, accent_outline_painted) = ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        let scene = window.rendered_scene();
        let hovered_dot = scene
            .quads
            .iter()
            .find(|quad| {
                let bounds = painted_quad_bounds(quad, scale);
                let center = bounds_center(&bounds);
                bounds.size.width >= 6.0
                    && bounds.size.width <= 16.0
                    && bounds.size.height >= 6.0
                    && bounds.size.height <= 16.0
                    && (center.0 - left_middle.0).abs() < 3.0
                    && (center.1 - left_middle.1).abs() < 3.0
                    && quad.background.as_solid() == Some(gpui_kit::rgb(0xB07AFF).into())
            })
            .map(|quad| painted_quad_bounds(quad, scale));
        let white_outline_painted = scene.quads.iter().any(|quad| {
            let bounds = painted_quad_bounds(quad, scale);
            let center = bounds_center(&bounds);
            bounds.size.width >= 8.0
                && bounds.size.width <= 18.0
                && bounds.size.height >= 8.0
                && bounds.size.height <= 18.0
                && (center.0 - left_middle.0).abs() < 3.0
                && (center.1 - left_middle.1).abs() < 3.0
                && (quad.border_widths.top.as_f32() / scale - 1.4).abs() < 0.25
                && quad.border_color == gpui_kit::rgb(0xFFFFFF).into()
        });
        let accent_outline_painted = scene.quads.iter().any(|quad| {
            let bounds = painted_quad_bounds(quad, scale);
            (bounds.size.width - rect.size.width).abs() < 4.0
                && (bounds.size.height - rect.size.height).abs() < 4.0
                && (quad.border_widths.top.as_f32() / scale - 1.0).abs() < 0.01
                && quad.border_color == gpui_kit::rgb(0xB07AFF).into()
        });
        (hovered_dot, white_outline_painted, accent_outline_painted)
    });
    let hovered_dot = hovered_dot.expect("hovered connector quad painted");
    assert!(
        hovered_dot.size.width > dot_size,
        "connector did not grow on hover: {hovered_dot:?}"
    );
    let hovered_center = bounds_center(&hovered_dot);
    assert!(
        (hovered_center.0 - left_middle.0).abs() < 0.5,
        "hover moved the connector horizontally beyond pixel snapping: center {hovered_center:?}, expected {left_middle:?}, bounds {hovered_dot:?}"
    );
    assert!(
        (hovered_center.1 - left_middle.1).abs() < 0.5,
        "hover moved the connector vertically beyond pixel snapping: center {hovered_center:?}, expected {left_middle:?}, bounds {hovered_dot:?}"
    );
    assert!(white_outline_painted, "white hover outline missing");
    assert!(accent_outline_painted, "accent card hover outline missing");

    ui.simulate_mouse_move(
        gpui_kit::Point::new(gpui_kit::px(0.0), gpui_kit::px(0.0)),
        None,
        gpui_kit::Modifiers::default(),
    );
    ui.refresh().unwrap();
    let restored_width = ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        window
            .painted_quads()
            .iter()
            .find(|quad| {
                let bounds = painted_quad_bounds(quad, scale);
                let center = bounds_center(&bounds);
                bounds.size.width >= 6.0
                    && bounds.size.width <= 16.0
                    && bounds.size.height >= 6.0
                    && bounds.size.height <= 16.0
                    && (center.0 - left_middle.0).abs() < 3.0
                    && (center.1 - left_middle.1).abs() < 3.0
                    && quad.background.as_solid() == Some(gpui_kit::rgb(0xB07AFF).into())
            })
            .map(|quad| painted_quad_bounds(quad, scale).size.width)
    });
    assert!(
        restored_width.is_some_and(|width| (width - dot_size).abs() < 0.1),
        "connector did not return to its resting size: {restored_width:?}"
    );

    ui.update(|_, cx| {
        canvas.update(cx, |canvas, cx| {
            canvas.select_node(Some(operation), cx);
        });
    });
    ui.refresh().unwrap();
    let selected_outline_painted = ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        window.rendered_scene().quads.iter().any(|quad| {
            let bounds = painted_quad_bounds(quad, scale);
            (bounds.size.width - rect.size.width).abs() < 4.0
                && (bounds.size.height - rect.size.height).abs() < 4.0
                && (quad.border_widths.top.as_f32() / scale - 2.0).abs() < 0.01
                && quad.border_color == gpui_kit::rgb(0x66B8F6).into()
        })
    });
    assert!(
        selected_outline_painted,
        "blue 2px selection outline missing"
    );
}

#[gpui_kit::test]
fn collapsed_branch_hides_descendants_without_deleting_nodes(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    let assembly_node = store
        .add_node(Node::new(
            "solidworks_input",
            CanvasPoint::new(0.0, 0.0),
            NodeData::input(PathBuf::from("assembly.sldasm")),
        ))
        .unwrap();
    add_bom_nodes(
        &mut store,
        assembly_node,
        sw_file_direct_acces::Assembly {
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
                        vec![component("Plate", "plate@Nested", false, vec![])],
                    ),
                ],
            )],
        },
        CanvasPoint::new(300.0, 50.0),
    )
    .unwrap();
    let (subassembly, bolt, nested, plate) = {
        let nodes = &store.graph().nodes;
        let find = |name: &str| {
            nodes
                .values()
                .find(|node| node.data.display_name() == name)
                .unwrap()
                .id
        };
        (
            find("Subassembly"),
            find("Bolt"),
            find("Nested"),
            find("Plate"),
        )
    };
    let store = cx.new(|_| store);
    let renderer = jellyflow_gpui_kit::node_renderer(|_, _, _, _| gpui_kit::div().size_full());
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new("collapse-test", store.clone(), renderer, cx)
        },
    );
    let canvas = window.root(cx).unwrap();
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();

    ui.update(|window, cx| {
        canvas.update(cx, |canvas, cx| {
            canvas.toggle_view_collapsed(subassembly, window, cx);
            let engine = canvas.engine();
            let view = engine.view();
            assert!(view.is_collapsed(subassembly));
            assert!(!view.is_node_effectively_visible(bolt));
            assert!(!view.is_node_effectively_visible(nested));
            assert!(!view.is_node_effectively_visible(plate));
            assert!(view.is_node_effectively_visible(assembly_node));
            assert_eq!(canvas.source().read(cx).node_count(), 5);
            drop(engine);

            canvas.toggle_view_collapsed(subassembly, window, cx);
            let engine = canvas.engine();
            let view = engine.view();
            assert!(!view.is_collapsed(subassembly));
            assert!(view.is_node_effectively_visible(bolt));
            assert!(view.is_node_effectively_visible(nested));
            assert!(view.is_node_effectively_visible(plate));
            assert_eq!(canvas.source().read(cx).node_count(), 5);
        });
    });
}

#[gpui_kit::test]
fn selection_bar_handles_fold_properties_and_delete(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    let (parent, bolt) = ui.update(|_window, cx| {
        let editor = editor.read(cx);
        let store = editor.entity_graph_store.clone();
        let assembly_node = store.update(cx, |store, _| {
            store
                .add_node(Node::new(
                    "solidworks_input",
                    CanvasPoint::new(100.0, 100.0),
                    NodeData::input(PathBuf::from("assembly.sldasm")),
                ))
                .unwrap()
        });
        store.update(cx, |store, _| {
            add_bom_nodes(
                store,
                assembly_node,
                sw_file_direct_acces::Assembly {
                    name: "Root".to_owned(),
                    configuration: "Default".to_owned(),
                    configurations: vec!["Default".to_owned()],
                    properties: CustomProperties::new(),
                    components: vec![component(
                        "Subassembly",
                        "sub@Root",
                        true,
                        vec![component("Bolt", "bolt@Sub/sub@Root", false, vec![])],
                    )],
                },
                CanvasPoint::new(500.0, 100.0),
            )
            .unwrap();
        });
        let (parent, bolt) = {
            let store = store.read(cx);
            let find = |name: &str| {
                store
                    .graph()
                    .nodes
                    .values()
                    .find(|node| node.data.display_name() == name)
                    .unwrap()
                    .id
            };
            (find("Subassembly"), find("Bolt"))
        };
        (parent, bolt)
    });
    ui.refresh().unwrap();
    let position = ui.read(|cx| {
        editor
            .read(cx)
            .canvas
            .read(cx)
            .node_screen_bounds(parent, cx)
            .unwrap()
            .center()
    });
    // Left-click selects the node: the canvas floats the action bar above
    // the selection, like the study-canvas demo.
    click(&mut ui, position);
    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    ui.read(|cx| {
        let canvas = editor.read(cx).canvas.read(cx);
        assert!(canvas.selection().nodes.contains(&parent));
    });

    fn click(
        ui: &mut gpui_kit::VisualTestContext,
        position: gpui_kit::Point<gpui_kit::Pixels>,
    ) {
        ui.simulate_mouse_down(
            position,
            gpui_kit::MouseButton::Left,
            gpui_kit::Modifiers::default(),
        );
        ui.simulate_mouse_up(
            position,
            gpui_kit::MouseButton::Left,
            gpui_kit::Modifiers::default(),
        );
        ui.refresh().unwrap();
    }
    fn item_position(
        ui: &mut gpui_kit::VisualTestContext,
        window: gpui_kit::AnyWindowHandle,
        label: &str,
    ) -> gpui_kit::Point<gpui_kit::Pixels> {
        ui.update_window(window, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .find(|snapshot| snapshot.label() == Some(label))
                .expect("bar button is painted")
                .bounds()
                .center()
        })
        .unwrap()
    }

    let fold_position = item_position(&mut ui, window_handle, "Pliage");
    click(&mut ui, fold_position);
    ui.update(|window, cx| {
        let editor = editor.read(cx);
        let canvas = editor.canvas.read(cx);
        assert!(canvas.engine().view().is_collapsed(parent));
        assert!(!canvas.engine().view().is_node_effectively_visible(bolt));
        // Running an action hands keyboard focus back to the canvas, so
        // shortcuts keep a dispatch target.
        let focus = canvas.focus_handle(cx);
        assert!(focus.contains_focused(window, cx));
    });

    // The label follows the state: once folded, the bar offers "Dépliage",
    // and clicking it unfolds the branch again.
    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let unfold_position = item_position(&mut ui, window_handle, "Dépliage");
    click(&mut ui, unfold_position);
    ui.update(|_, cx| {
        let editor = editor.read(cx);
        let canvas = editor.canvas.read(cx);
        assert!(!canvas.engine().view().is_collapsed(parent));
        assert!(canvas.engine().view().is_node_effectively_visible(bolt));
    });

    // The selection persists, so the bar is still there: properties next.
    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let properties_position = item_position(&mut ui, window_handle, "Propriétés");
    click(&mut ui, properties_position);
    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let close_position = item_position(&mut ui, window_handle, "Fermer");
    click(&mut ui, close_position);
    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let delete_position = item_position(&mut ui, window_handle, "Supprimer");
    click(&mut ui, delete_position);
    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        // The whole lineage goes, not just the clicked node.
        assert!(!store.graph().nodes.contains_key(&parent));
        assert!(!store.graph().nodes.contains_key(&bolt));
    });

    // Ctrl+Z restores the whole lineage in one step. No explicit focus
    // here: deleting from the bar must restore focus itself, otherwise the
    // keystroke has no dispatch target.
    ui.dispatch_keystroke(
        window_handle,
        gpui_kit::Keystroke::parse("ctrl-z").unwrap(),
    );
    ui.refresh().unwrap();
    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        assert!(store.graph().nodes.contains_key(&parent));
        assert!(store.graph().nodes.contains_key(&bolt));
    });

    // Ctrl+Shift+Z re-deletes it.
    ui.dispatch_keystroke(
        window_handle,
        gpui_kit::Keystroke::parse("ctrl-shift-z").unwrap(),
    );
    ui.refresh().unwrap();
    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        assert!(!store.graph().nodes.contains_key(&parent));
        assert!(!store.graph().nodes.contains_key(&bolt));
    });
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

#[test]
fn bom_nodes_group_identical_siblings_with_quantity() {
    let mut store = CanvasStore::new(Graph::new());
    let assembly_node = store
        .add_node(Node::new(
            "solidworks_input",
            CanvasPoint { x: 0.0, y: 0.0 },
            NodeData::input(PathBuf::from("assembly.sldasm")),
        ))
        .unwrap();

    let plates = |parent_path: &str| {
        vec![
            instance(
                "plate-1",
                &format!("plate-1@{parent_path}"),
                "plate.SLDPRT",
                false,
                vec![],
            ),
            instance(
                "plate-2",
                &format!("plate-2@{parent_path}"),
                "plate.SLDPRT",
                false,
                vec![],
            ),
        ]
    };
    let mut hidden_bolt = instance("bolt-3", "bolt-3@Root", "bolt.SLDPRT", false, vec![]);
    hidden_bolt.hidden = true;

    let assembly = sw_file_direct_acces::Assembly {
        name: "Root".to_owned(),
        configuration: "Default".to_owned(),
        configurations: vec!["Default".to_owned()],
        properties: CustomProperties::new(),
        components: vec![
            instance("bolt-1", "bolt-1@Root", "bolt.SLDPRT", false, vec![]),
            instance("bolt-2", "bolt-2@Root", "bolt.SLDPRT", false, vec![]),
            hidden_bolt,
            instance("sub-1", "sub-1@Root", "sub.SLDASM", true, plates("sub-1@Root")),
            instance("sub-2", "sub-2@Root", "sub.SLDASM", true, plates("sub-2@Root")),
        ],
    };

    add_bom_nodes(
        &mut store,
        assembly_node,
        assembly,
        CanvasPoint { x: 300.0, y: 50.0 },
    )
    .unwrap();

    let graph = store.graph();
    // One input node + one node per group of identical siblings: bolt ×2,
    // hidden bolt ×1, sub ×2, and plate ×2 under the sub.
    assert_eq!(graph.nodes.len(), 5);

    struct Entry {
        id: NodeId,
        name: String,
        quantity: u32,
        hidden: bool,
        parent: Option<NodeId>,
        x: f32,
    }
    let entries: Vec<Entry> = graph
        .nodes
        .values()
        .filter(|node| matches!(node.data, NodeData::BomComponent { .. }))
        .map(|node| match &node.data {
            NodeData::BomComponent {
                quantity, hidden, ..
            } => Entry {
                id: node.id,
                name: node.data.display_name(),
                quantity: *quantity,
                hidden: *hidden,
                parent: node.branch_parent,
                x: node.pos.x,
            },
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(entries.len(), 4);

    let find = |name: &str| {
        entries
            .iter()
            .find(|entry| entry.name == name)
            .unwrap_or_else(|| panic!("missing node {name}"))
    };

    // Identical siblings merge into one node carrying the quantity, even
    // when their instance names and paths differ.
    let bolt = find("bolt-1");
    assert_eq!(bolt.quantity, 2);
    assert_eq!(bolt.parent, Some(assembly_node));
    assert!(!bolt.hidden);

    // A different state (hidden) keeps a separate node.
    let hidden = find("bolt-3");
    assert_eq!(hidden.quantity, 1);
    assert!(hidden.hidden);
    assert_eq!(hidden.parent, Some(assembly_node));

    // Grouped subassemblies keep their own children: the arborescence is
    // preserved level by level, not flattened into a single list.
    let sub = find("sub-1");
    assert_eq!(sub.quantity, 2);
    assert_eq!(sub.parent, Some(assembly_node));
    let plate = find("plate-1");
    assert_eq!(plate.quantity, 2);
    assert_eq!(plate.parent, Some(sub.id));

    // Depths, and therefore x positions, still reflect the tree: top-level
    // components sit at depth 0, their children one level deeper.
    let depth_x = |depth: usize| 300.0 + depth as f32 * (BOM_NODE_WIDTH + BOM_HORIZONTAL_GAP);
    assert_eq!(bolt.x, depth_x(0));
    assert_eq!(sub.x, depth_x(0));
    assert_eq!(plate.x, depth_x(1));

    // Merged instances no longer exist as separate nodes.
    for merged in ["bolt-2", "sub-2", "plate-2"] {
        assert!(
            entries.iter().all(|entry| entry.name != merged),
            "{merged} should have been grouped"
        );
    }
}

#[test]
fn deleting_a_node_removes_its_whole_lineage_in_one_undoable_step() {
    let mut store = CanvasStore::new(Graph::new());
    let assembly_node = store
        .add_node(Node::new(
            "solidworks_input",
            CanvasPoint { x: 0.0, y: 0.0 },
            NodeData::input(PathBuf::from("assembly.sldasm")),
        ))
        .unwrap();
    add_bom_nodes(
        &mut store,
        assembly_node,
        sw_file_direct_acces::Assembly {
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
        },
        CanvasPoint { x: 300.0, y: 50.0 },
    )
    .unwrap();

    let find = |store: &CanvasStore, name: &str| {
        store
            .graph()
            .nodes
            .values()
            .find(|node| node.data.display_name() == name)
            .unwrap()
            .id
    };
    let (subassembly, bolt, nested, plate) = (
        find(&store, "Subassembly"),
        find(&store, "Bolt"),
        find(&store, "Nested"),
        find(&store, "Plate"),
    );

    // The lineage covers the node and every descendant, nothing else.
    let lineage = branch_lineage(store.graph(), subassembly);
    assert_eq!(lineage.len(), 4);
    assert!(lineage.contains(&bolt));
    assert!(lineage.contains(&nested));
    assert!(lineage.contains(&plate));
    assert!(!lineage.contains(&assembly_node));

    // One change deletes the whole subtree.
    store
        .apply_changes(&[GraphChange::Delete {
            nodes: lineage,
            edges: Vec::new(),
        }])
        .unwrap();
    assert_eq!(store.graph().nodes.len(), 1);
    assert!(store.graph().nodes.contains_key(&assembly_node));

    // One undo restores the entire subtree, branch links included.
    assert!(store.can_undo());
    assert!(store.undo());
    assert_eq!(store.graph().nodes.len(), 5);
    {
        let graph = store.graph();
        let restored = |name: &str| {
            graph
                .nodes
                .values()
                .find(|node| node.data.display_name() == name)
                .unwrap()
        };
        assert_eq!(
            restored("Subassembly").branch_parent,
            Some(assembly_node)
        );
        assert_eq!(
            restored("Bolt").branch_parent,
            Some(restored("Subassembly").id)
        );
        assert_eq!(
            restored("Nested").branch_parent,
            Some(restored("Subassembly").id)
        );
        assert_eq!(
            restored("Plate").branch_parent,
            Some(restored("Nested").id)
        );
    }

    // Redo deletes the lineage again.
    assert!(store.can_redo());
    assert!(store.redo());
    assert_eq!(store.graph().nodes.len(), 1);
}

#[test]
fn document_picker_filter_matches_supported_solidworks_files() {
    assert_eq!(SOLIDWORKS_DOCUMENT_EXTENSIONS.len(), 3);
    for (extension, expected_kind) in [
        ("sldprt", SolidWorksFileKind::Part),
        ("sldasm", SolidWorksFileKind::Assembly),
        ("slddrw", SolidWorksFileKind::Drawing),
    ] {
        assert!(SOLIDWORKS_DOCUMENT_EXTENSIONS.contains(&extension));
        let path = PathBuf::from(format!("document.{extension}"));
        assert_eq!(SolidWorksFileKind::from_path(&path), Some(expected_kind));
    }
}

#[test]
fn shader_demo_palettes_cover_files_and_operations() {
    assert_eq!(
        SolidWorksFileKind::Part.colors(),
        (gpui_kit::rgb(0x244E6C), gpui_kit::rgb(0x42C6F8))
    );
    assert_eq!(
        SolidWorksFileKind::Assembly.colors(),
        (gpui_kit::rgb(0x22604A), gpui_kit::rgb(0x4CDE86))
    );
    assert_eq!(
        SolidWorksFileKind::Drawing.colors(),
        (gpui_kit::rgb(0x702E4A), gpui_kit::rgb(0xF66694))
    );
    assert_eq!(
        operation_colors(),
        (gpui_kit::rgb(0x58347E), gpui_kit::rgb(0xB07AFF))
    );
    let operation = NodeData::Operation {
        include_children: false,
        label: "Test".to_owned(),
        source_paths: Vec::new(),
        printer_a4_a3: None,
        printer_a2_a0: None,
    };
    assert_eq!(operation.colors(), operation_colors());
    let orange_operation = NodeData::Operation {
        include_children: true,
        label: "Test".to_owned(),
        source_paths: Vec::new(),
        printer_a4_a3: None,
        printer_a2_a0: None,
    };
    assert_eq!(orange_operation.colors(), operation_orange_colors());
}

#[gpui_kit::test]
fn shader_cards_paint_all_categories_and_port_accents(cx: &mut gpui_kit::TestAppContext) {
    fn add_input(
        store: &mut CanvasStore,
        kind: &'static str,
        path: &str,
        x: f32,
        y: f32,
    ) -> NodeId {
        store
            .add_node_with_ports(
                Node::new(
                    kind,
                    CanvasPoint::new(x, y),
                    NodeData::input(PathBuf::from(path)),
                )
                .with_fixed_size(CanvasSize::new(
                    SOLIDWORKS_NODE_WIDTH,
                    SOLIDWORKS_NODE_HEIGHT,
                )),
                file_node_ports(NodeId::new()),
            )
            .unwrap()
    }

    fn add_bom(
        store: &mut CanvasStore,
        name: &str,
        file: &str,
        is_assembly: bool,
        quantity: u32,
        x: f32,
        y: f32,
    ) -> NodeId {
        store
            .add_node_with_ports(
                Node::new(
                    if is_assembly { "Sous-ensemble" } else { "Pièce" },
                    CanvasPoint::new(x, y),
                    NodeData::BomComponent {
                        name: name.to_owned(),
                        path: format!("{name}@Root"),
                        file_path: Some(file.to_owned()),
                        is_assembly,
                        suppressed: false,
                        hidden: false,
                        quantity,
                        properties: CustomProperties::new(),
                        sheet_metal: Default::default(),
                    },
                )
                .with_fixed_size(CanvasSize::new(BOM_NODE_WIDTH, BOM_NODE_HEIGHT)),
                file_node_ports(NodeId::new()),
            )
            .unwrap()
    }

    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    let part = add_input(&mut store, "Pièce", "part.sldprt", 50.0, 50.0);
    let assembly = add_input(&mut store, "Assemblage", "assembly.sldasm", 300.0, 50.0);
    let drawing = add_input(&mut store, "Plan", "drawing.slddrw", 550.0, 50.0);
    let operation = store
        .add_node_with_ports(
            Node::new(
                "Action",
                CanvasPoint::new(800.0, 50.0),
                NodeData::Operation {
                    include_children: false,
                    label: "Creation des DXF".to_owned(),
                    source_paths: Vec::new(),
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
            operation_node_ports(NodeId::new()),
        )
        .unwrap();
    let bom_part = add_bom(
        &mut store,
        "Pièce groupée",
        "part.sldprt",
        false,
        2,
        50.0,
        250.0,
    );
    let bom_assembly = add_bom(
        &mut store,
        "Sous-assemblage",
        "assembly.sldasm",
        true,
        1,
        300.0,
        250.0,
    );
    let group = store
        .add_node_with_ports(
            Node::new(
                "Groupe",
                CanvasPoint::new(550.0, 250.0),
                NodeData::Group {
                    label: "Groupe".to_owned(),
                    source_paths: vec![PathBuf::from("a"), PathBuf::from("b")],
                },
            )
            .with_fixed_size(CanvasSize::new(BOM_NODE_WIDTH, BOM_NODE_HEIGHT)),
            workflow_ports(NodeId::new()),
        )
        .unwrap();

    let store = cx.new(|_| store);
    let rects = Rc::new(RefCell::new(HashMap::new()));
    let captured_rects = rects.clone();
    let renderer = jellyflow_gpui_kit::node_renderer_mut(move |store, ctx, window, cx| {
        captured_rects
            .borrow_mut()
            .insert(ctx.item.id, ctx.item.screen_rect());
        create_node_renderer(None)(store, ctx, window, cx)
    });
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(1200.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new("shader-categories", store.clone(), renderer, cx)
                .with_appearance(canvas_appearance())
        },
    );
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();
    let rects = rects.borrow().clone();

    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        let quads = window.painted_quads();
        let expectations = [
            (part, gpui_kit::rgb(0x244E6C), gpui_kit::rgb(0x42C6F8)),
            (
                assembly,
                gpui_kit::rgb(0x22604A),
                gpui_kit::rgb(0x4CDE86),
            ),
            (
                drawing,
                gpui_kit::rgb(0x702E4A),
                gpui_kit::rgb(0xF66694),
            ),
            (
                operation,
                gpui_kit::rgb(0x58347E),
                gpui_kit::rgb(0xB07AFF),
            ),
            (
                bom_part,
                gpui_kit::rgb(0x244E6C),
                gpui_kit::rgb(0x42C6F8),
            ),
            (
                bom_assembly,
                gpui_kit::rgb(0x22604A),
                gpui_kit::rgb(0x4CDE86),
            ),
        ];

        for (node, header_color, accent_color) in expectations {
            let rect = rects.get(&node).copied().expect("node rect captured");
            let body_painted = quads.iter().any(|quad| {
                let bounds = painted_quad_bounds(quad, scale);
                (bounds.origin.x - rect.origin.x).abs() < 0.05
                    && (bounds.origin.y - rect.origin.y).abs() < 0.05
                    && (bounds.size.width - rect.size.width).abs() < 0.05
                    && (bounds.size.height - rect.size.height).abs() < 0.05
                    && quad.background.as_solid() == Some(gpui_kit::rgb(0x1A1E27).into())
            });
            let header_painted = quads.iter().any(|quad| {
                let bounds = painted_quad_bounds(quad, scale);
                bounds.origin.x >= rect.origin.x
                    && bounds.origin.y >= rect.origin.y
                    && bounds.origin.y < rect.origin.y + 15.0
                    && bounds.origin.x + bounds.size.width
                        <= rect.origin.x + rect.size.width
                    && (bounds.size.width - rect.size.width + 14.0).abs() < 2.0
                    && bounds.size.height > 8.0
                    && bounds.size.height < 32.0
                    && quad.background.as_solid() == Some(header_color.into())
            });
            let accent_dot_painted = quads.iter().any(|quad| {
                let bounds = painted_quad_bounds(quad, scale);
                let center = bounds_center(&bounds);
                bounds.size.width >= 5.0
                    && bounds.size.width <= 16.0
                    && bounds.size.height >= 5.0
                    && bounds.size.height <= 16.0
                    && center.0 >= rect.origin.x - 2.0
                    && center.0 <= rect.origin.x + rect.size.width + 2.0
                    && center.1 >= rect.origin.y - 2.0
                    && center.1 <= rect.origin.y + rect.size.height + 2.0
                    && quad.background.as_solid() == Some(accent_color.into())
            });
            let operation_dot_painted = quads.iter().any(|quad| {
                let bounds = painted_quad_bounds(quad, scale);
                let center = bounds_center(&bounds);
                bounds.size.width >= 5.0
                    && bounds.size.width <= 16.0
                    && bounds.size.height >= 5.0
                    && bounds.size.height <= 16.0
                    && center.0 >= rect.origin.x - 2.0
                    && center.0 <= rect.origin.x + rect.size.width + 2.0
                    && center.1 >= rect.origin.y - 2.0
                    && center.1 <= rect.origin.y + rect.size.height + 2.0
                    && quad.background.as_solid() == Some(gpui_kit::rgb(0xB07AFF).into())
            });

            assert!(body_painted, "dark body missing for {node:?}");
            assert!(header_painted, "colored header missing for {node:?}");
            assert!(accent_dot_painted, "accent dot missing for {node:?}");
            assert!(
                operation_dot_painted,
                "purple operation dot missing for {node:?}"
            );
        }

        let group_rect = rects.get(&group).copied().expect("group rect captured");
        let group_surface_painted = quads.iter().any(|quad| {
            let bounds = painted_quad_bounds(quad, scale);
            (bounds.origin.x - group_rect.origin.x).abs() < 0.05
                && (bounds.origin.y - group_rect.origin.y).abs() < 0.05
                && (bounds.size.width - group_rect.size.width).abs() < 0.05
                && (bounds.size.height - group_rect.size.height).abs() < 0.05
                && quad.background.as_solid() == Some(gpui_kit::rgba(0x181E2A70).into())
        });
        // Group frames paint no hierarchy dot anymore: only the orange
        // operations connector remains.
        let group_dot_painted = quads.iter().any(|quad| {
            let bounds = painted_quad_bounds(quad, scale);
            let center = bounds_center(&bounds);
            bounds.size.width >= 5.0
                && bounds.size.width <= 16.0
                && bounds.size.height >= 5.0
                && bounds.size.height <= 16.0
                && center.0 >= group_rect.origin.x - 2.0
                && center.0 <= group_rect.origin.x + group_rect.size.width + 2.0
                && center.1 >= group_rect.origin.y - 2.0
                && center.1 <= group_rect.origin.y + group_rect.size.height + 2.0
                && quad.background.as_solid() == Some(gpui_kit::rgb(0x6886B0).into())
        });
        let group_operation_dot_painted = quads.iter().any(|quad| {
            let bounds = painted_quad_bounds(quad, scale);
            let center = bounds_center(&bounds);
            bounds.size.width >= 5.0
                && bounds.size.width <= 16.0
                && bounds.size.height >= 5.0
                && bounds.size.height <= 16.0
                && center.0 >= group_rect.origin.x - 2.0
                && center.0 <= group_rect.origin.x + group_rect.size.width + 2.0
                && center.1 >= group_rect.origin.y - 2.0
                && center.1 <= group_rect.origin.y + group_rect.size.height + 2.0
                && quad.background.as_solid() == Some(gpui_kit::rgb(0xE67E22).into())
        });
        assert!(group_surface_painted, "translucent group surface missing");
        assert!(
            !group_dot_painted,
            "group frames paint no hierarchy dot anymore"
        );
        assert!(
            group_operation_dot_painted,
            "group orange operation dot missing"
        );
    });
}

#[test]
fn bom_component_source_path_exposes_its_document_file() {
    let component = |file_path: Option<&str>, is_assembly: bool| NodeData::BomComponent {
        name: "Bolt".to_owned(),
        path: "bolt@Root".to_owned(),
        file_path: file_path.map(str::to_owned),
        is_assembly,
        suppressed: false,
        hidden: false,
        quantity: 1,
        properties: CustomProperties::new(),
        sheet_metal: Default::default(),
    };

    // A wire dropped on empty canvas from this node must find the part file
    // to propose its operations, exactly like a SolidWorks input node.
    let part = component(Some("C:\\components\\bolt.SLDPRT"), false);
    assert_eq!(
        part.source_paths(),
        vec![Path::new("C:\\components\\bolt.SLDPRT")]
    );
    assert_eq!(
        SolidWorksFileKind::from_path(part.source_paths()[0]),
        Some(SolidWorksFileKind::Part)
    );

    let assembly = component(Some("C:\\components\\sub.SLDASM"), true);
    assert_eq!(
        SolidWorksFileKind::from_path(assembly.source_paths()[0]),
        Some(SolidWorksFileKind::Assembly)
    );

    // A virtual component without any document file still has no source:
    // dropping a wire from it keeps doing nothing.
    assert!(component(None, false).source_paths().is_empty());
}

#[gpui_kit::test]
fn grouping_multiple_nodes_creates_an_encompassing_frame_with_member_paths(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    let (first, second) = ui.update(|window, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        let (first, second) = store.update(cx, |store, _| {
            let add = |store: &mut CanvasStore, x: f32, file: &str| {
                store
                    .add_node_with_ports(
                        Node::new(
                            "solidworks_input",
                            CanvasPoint::new(x, 100.0),
                            NodeData::input(PathBuf::from(file)),
                        )
                        .with_fixed_size(CanvasSize::new(
                            SOLIDWORKS_NODE_WIDTH,
                            SOLIDWORKS_NODE_HEIGHT,
                        )),
                        workflow_ports(NodeId::new()),
                    )
                    .unwrap()
            };
            (
                add(store, 100.0, "a.SLDPRT"),
                add(store, 400.0, "b.SLDPRT"),
            )
        });
        editor.update(cx, |editor, cx| {
            editor.group_nodes(&[first, second], window, cx)
        });
        (first, second)
    });
    ui.refresh().unwrap();

    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        let graph = store.graph();
        // One new frame node holding both member file paths.
        let group = graph
            .nodes
            .values()
            .find(|node| matches!(&node.data, NodeData::Group { .. }))
            .expect("group frame created");
        match &group.data {
            NodeData::Group { label, source_paths } => {
                assert_eq!(label, "Groupe de 2 fichiers");
                assert_eq!(source_paths.len(), 2);
            }
            _ => unreachable!(),
        }
        // Both members link to the frame, which wraps their bounds.
        assert_eq!(graph.nodes.get(&first).unwrap().container, Some(group.id));
        assert_eq!(graph.nodes.get(&second).unwrap().container, Some(group.id));
        assert!(group.pos.x < 100.0 && group.pos.y < 100.0);
        // The frame carries the orange operations port (node + children),
        // so a grouped operation can be created from it.
        assert!(graph.ports.values().any(|port| {
            port.node == group.id && port.key == OPERATION_ORANGE_PORT_KEY
        }));
    });

    // One undo step removes the frame and releases the members.
    ui.dispatch_keystroke(
        window_handle,
        gpui_kit::Keystroke::parse("ctrl-z").unwrap(),
    );
    ui.refresh().unwrap();
    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        let graph = store.graph();
        assert!(
            !graph
                .nodes
                .values()
                .any(|node| matches!(&node.data, NodeData::Group { .. })),
            "undo removes the frame"
        );
        assert_eq!(graph.nodes.get(&first).unwrap().container, None);
        assert_eq!(graph.nodes.get(&second).unwrap().container, None);
    });
}

/// The quantity lives in the colored header, pinned at the right edge of
/// the line, and the title yields its space so a long title truncates
/// instead of writing over the quantity. The title and quantity divs carry
/// test_support ids, so their painted bounds are asserted from the element
/// snapshots; the ellipsis rendering itself stays a visual check. The old
/// body badge pill must no longer paint anywhere in the card.
#[gpui_kit::test]
fn quantity_sits_in_the_header_right_and_the_title_yields(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    let bom = store
        .add_node_with_ports(
            Node::new(
                "bom",
                CanvasPoint::new(100.0, 100.0),
                NodeData::BomComponent {
                    name: "Composant de débit numéro un avec une désignation très longue".to_owned(),
                    path: "débit1@Root".to_owned(),
                    file_path: Some(r"G:\SW\Débit1.SLDPRT".to_owned()),
                    is_assembly: false,
                    suppressed: false,
                    hidden: false,
                    quantity: 2,
                    properties: CustomProperties::new(),
                    sheet_metal: Default::default(),
                },
            )
            .with_fixed_size(CanvasSize::new(BOM_NODE_WIDTH, BOM_NODE_HEIGHT)),
            workflow_ports(NodeId::new()),
        )
        .unwrap();
    let store = cx.new(|_| store);
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new(
                "header-quantity",
                store.clone(),
                create_node_renderer(None),
                cx,
            )
        },
    );
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();
    let (quantity, title, pill_quads) = ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        let snapshots = gpui_kit::base::test_support::snapshots(window);
        // Snapshot bounds are already window-logical pixels (the existing
        // item_position helper clicks them without any scale division).
        let quantity = snapshots
            .iter()
            .find(|snapshot| snapshot.label() == Some("Quantité ×2"))
            .expect("quantity painted in the header")
            .bounds();
        let title_id = gpui::ElementId::Name(format!("header-title-{bom:?}").into());
        let title = snapshots
            .iter()
            .find(|snapshot| snapshot.path().contains(&title_id))
            .expect("title painted in the header")
            .bounds();
        let quantity = quantity.map(|value| value.as_f32());
        let title = title.map(|value| value.as_f32());
        let pill_quads = window
            .painted_quads()
            .into_iter()
            .filter(|quad| {
                let bounds = quad.bounds.map(|value| value.as_f32() / scale);
                bounds.size.width > 15.0
                    && bounds.size.width < 40.0
                    && bounds.size.height > 15.0
                    && bounds.size.height < 40.0
                    && bounds.origin.x > 200.0
                    && bounds.origin.y > 100.0
            })
            .count();
        (quantity, title, pill_quads)
    });
    // The node top sits at y=100 (canvas point 100,100 at zoom 1); the card
    // is 220x90, so its right edge is x=320 and the header band occupies
    // roughly the first 30px below the top.
    let quantity_center_y = quantity.origin.y + quantity.size.height / 2.0;
    assert!(
        quantity_center_y > 100.0 && quantity_center_y < 145.0,
        "quantity center at {quantity_center_y:.1}px: it must sit inside the header band, not the body rows"
    );
    let quantity_right = quantity.origin.x + quantity.size.width;
    assert!(
        quantity_right > 290.0 && quantity_right < 315.0,
        "quantity right edge at {quantity_right:.1}px: it must be pinned at the right of the header line"
    );
    let title_right = title.origin.x + title.size.width;
    assert!(
        title_right <= quantity.origin.x + 0.5,
        "title zone ends at {title_right:.1}px, past the quantity left edge {:.1}px: a long title would write over the quantity",
        quantity.origin.x
    );
    assert_eq!(
        pill_quads, 0,
        "the old body badge pill still paints inside the card"
    );
}

/// A Print operation node carries two printer comboboxes below its Process
/// row — one for the A4-A3 plans, one for the A2-A1-A0 plans — while other
/// operation nodes carry none. The triggers are located through their
/// test_support labels; clicking one opens the picker menu, which needs the
/// running spooler and stays a visual check.
#[gpui_kit::test]
fn print_operation_node_paints_two_printer_comboboxes(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    let operation_node = |label: &str, height: f32, y: f32| {
        Node::new(
            "operation",
            CanvasPoint::new(100.0, y),
            NodeData::Operation {
                label: label.to_owned(),
                source_paths: vec![PathBuf::from("piece.SLDDRW")],
                include_children: false,
                printer_a4_a3: None,
                printer_a2_a0: None,
            },
        )
        .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, height))
    };
    store
        .add_node_with_ports(
            operation_node(
                OperationKind::Print.label(),
                PRINT_OPERATION_NODE_HEIGHT,
                100.0,
            ),
            operation_node_ports(NodeId::new()),
        )
        .unwrap();
    // A non-Print operation node next to it: it must paint no combobox.
    store
        .add_node_with_ports(
            operation_node(OperationKind::Step.label(), OPERATION_NODE_HEIGHT, 300.0),
            operation_node_ports(NodeId::new()),
        )
        .unwrap();
    let store = cx.new(|_| store);
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new(
                "printer-comboboxes",
                store.clone(),
                create_node_renderer(None),
                cx,
            )
        },
    );
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();

    let labels: Vec<String> = ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        gpui_kit::base::test_support::snapshots(window)
            .iter()
            .filter_map(|snapshot| snapshot.label().map(str::to_owned))
            .collect()
    });
    // Exactly one trigger per slot: the Print node carries them, the Step
    // node next to it carries none.
    for caption in ["Imprimante A4-A3", "Imprimante A2-A1-A0"] {
        assert_eq!(
            labels.iter().filter(|label| label.as_str() == caption).count(),
            1,
            "expected exactly one « {caption} » combobox trigger: {labels:?}"
        );
    }
}

/// Print operation nodes are taller than the standard operation card: their
/// two printer combobox rows need the room.
#[test]
fn print_operation_nodes_are_taller_for_their_comboboxes() {
    assert_eq!(
        operation_node_height(OperationKind::Print),
        PRINT_OPERATION_NODE_HEIGHT
    );
    assert!(PRINT_OPERATION_NODE_HEIGHT > PLANS_OPERATION_NODE_HEIGHT);
    assert!(
        operation_node_height(OperationKind::Step) == OPERATION_NODE_HEIGHT
            && operation_node_height(OperationKind::Plans) == PLANS_OPERATION_NODE_HEIGHT
    );
}

/// The printer picker action stores the chosen printer on the Print
/// operation node's data, per paper-size slot, and an empty name clears the
/// slot. The choice lives in the node data, so graph save/load keeps it.
#[gpui_kit::test]
fn select_operation_printer_stores_the_choice_per_slot(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();

    let node = ui.update(|_window, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        store.update(cx, |store, _| {
            store
                .add_node_with_ports(
                    Node::new(
                        "operation",
                        CanvasPoint::new(100.0, 100.0),
                        NodeData::Operation {
                            label: OperationKind::Print.label().to_owned(),
                            source_paths: vec![PathBuf::from("piece.SLDDRW")],
                            include_children: false,
                            printer_a4_a3: None,
                            printer_a2_a0: None,
                        },
                    )
                    .with_fixed_size(CanvasSize::new(
                        OPERATION_NODE_WIDTH,
                        PRINT_OPERATION_NODE_HEIGHT,
                    )),
                    operation_node_ports(NodeId::new()),
                )
                .unwrap()
        })
    });

    let pick = |ui: &mut gpui_kit::VisualTestContext, slot: PrinterSlot, printer: &str| {
        let action = SelectOperationPrinter {
            node,
            slot,
            printer: printer.to_owned(),
        };
        ui.update(|window, cx| {
            editor.update(cx, |this, cx| {
                this.select_operation_printer(&action, window, cx);
            });
        });
    };
    let printers = |ui: &gpui_kit::VisualTestContext| {
        ui.read(|cx| {
            let store = editor.read(cx).entity_graph_store.read(cx);
            match &store.graph().nodes.get(&node).unwrap().data {
                NodeData::Operation {
                    printer_a4_a3,
                    printer_a2_a0,
                    ..
                } => (printer_a4_a3.clone(), printer_a2_a0.clone()),
                _ => panic!("expected an operation node"),
            }
        })
    };

    pick(&mut ui, PrinterSlot::A4A3, "HP LaserJet");
    assert_eq!(
        printers(&ui),
        (Some("HP LaserJet".to_owned()), None),
        "the A4-A3 slot stores its printer, the other stays empty"
    );
    pick(&mut ui, PrinterSlot::A2A0, "Plotter A0");
    assert_eq!(
        printers(&ui),
        (
            Some("HP LaserJet".to_owned()),
            Some("Plotter A0".to_owned())
        ),
        "both slots keep their own printer"
    );
    pick(&mut ui, PrinterSlot::A4A3, "");
    assert_eq!(
        printers(&ui),
        (None, Some("Plotter A0".to_owned())),
        "an empty name clears the slot"
    );
}

/// The paper-format routing of a print run: A4-A3 plans go to the small
/// slot, A2-A1-A0 plans to the large one, anything else is unsupported.
#[test]
fn paper_size_group_routes_formats_to_printer_slots() {
    for format in ["A4", "A3", "a4", "a3"] {
        assert_eq!(
            paper_size_group(format),
            Some(PaperSizeGroup::Small),
            "format {format}"
        );
    }
    for format in ["A2", "A1", "A0", "a0"] {
        assert_eq!(
            paper_size_group(format),
            Some(PaperSizeGroup::Large),
            "format {format}"
        );
    }
    for format in ["Autre", "", "A5", "Letter"] {
        assert_eq!(paper_size_group(format), None, "format {format}");
    }
    assert_eq!(PaperSizeGroup::Small.caption(), "A4-A3");
    assert_eq!(PaperSizeGroup::Large.caption(), "A2-A1-A0");
}

/// Process on a Print node with no printer picked opens the guidance dialog
/// and starts no run. Safety: the node carries no printer on purpose — with
/// a printer set, Process would launch a real SolidWorks print run on the
/// test machine, which no headless test may do.
#[gpui_kit::test]
fn print_process_without_printer_shows_dialog_and_starts_no_run(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    let operation = ui.update(|_window, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        store.update(cx, |store, _| {
            store
                .add_node_with_ports(
                    Node::new(
                        "operation",
                        CanvasPoint::new(100.0, 100.0),
                        NodeData::Operation {
                            include_children: false,
                            label: OperationKind::Print.label().to_owned(),
                            source_paths: vec![PathBuf::from("piece.SLDDRW")],
                            printer_a4_a3: None,
                            printer_a2_a0: None,
                        },
                    )
                    .with_fixed_size(CanvasSize::new(
                        OPERATION_NODE_WIDTH,
                        PRINT_OPERATION_NODE_HEIGHT,
                    )),
                    operation_node_ports(NodeId::new()),
                )
                .unwrap()
        })
    });
    ui.refresh().unwrap();

    // Process dispatches to the print run, which stops at the no-printer
    // guard before any COM work.
    ui.update(|window, cx| {
        editor.update(cx, |this, cx| {
            this.process_operation(operation, window, cx);
        });
    });
    ui.refresh().unwrap();
    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let dialog_open = ui
        .update_window(window_handle, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .any(|snapshot| snapshot.label() == Some("Fermer"))
        })
        .unwrap();
    assert!(dialog_open, "the no-printer guidance dialog opens");
    ui.read(|cx| {
        let editor = editor.read(cx);
        assert!(
            editor.operation_stage(operation).is_none(),
            "no print run started: the card shows no stage"
        );
        let store = editor.entity_graph_store.read(cx);
        assert!(store.graph().nodes.contains_key(&operation));
    });
}

/// The printer choices ride along in the node data: they survive a serde
/// round-trip, and graphs saved before the fields existed load with no
/// selection.
#[test]
fn operation_printer_selection_survives_serde_and_defaults_when_absent() {
    let data = NodeData::Operation {
        label: OperationKind::Print.label().to_owned(),
        source_paths: vec![PathBuf::from("piece.SLDDRW")],
        include_children: false,
        printer_a4_a3: Some("HP LaserJet".to_owned()),
        printer_a2_a0: Some("Plotter A0".to_owned()),
    };
    let json = serde_json::to_string(&data).unwrap();
    let back: NodeData = serde_json::from_str(&json).unwrap();
    assert_eq!(back, data);

    // A graph saved before the printer fields existed.
    let old = r#"{"Operation":{"label":"Impression Plans","source_paths":["piece.SLDDRW"],"include_children":false}}"#;
    let loaded: NodeData = serde_json::from_str(old).unwrap();
    match loaded {
        NodeData::Operation {
            printer_a4_a3,
            printer_a2_a0,
            ..
        } => {
            assert_eq!(printer_a4_a3, None);
            assert_eq!(printer_a2_a0, None);
        }
        _ => panic!("expected an operation node"),
    }
}

#[gpui_kit::test]
fn reduced_node_heights_keep_content_inside_the_cards(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    let input = store
        .add_node_with_ports(
            Node::new(
                "solidworks_input",
                CanvasPoint::new(100.0, 100.0),
                NodeData::input(PathBuf::from(r"G:\SW\Pièce2.SLDPRT")),
            )
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    let bom = store
        .add_node_with_ports(
            Node::new(
                "bom",
                CanvasPoint::new(100.0, 300.0),
                NodeData::BomComponent {
                    name: "Débit1".to_owned(),
                    path: "débit1@Root".to_owned(),
                    file_path: Some(r"G:\SW\Débit1.SLDPRT".to_owned()),
                    is_assembly: false,
                    suppressed: false,
                    hidden: false,
                    quantity: 2,
                    properties: CustomProperties::new(),
                    sheet_metal: Default::default(),
                },
            )
            .with_fixed_size(CanvasSize::new(BOM_NODE_WIDTH, BOM_NODE_HEIGHT)),
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    let operation = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(100.0, 500.0),
                NodeData::Operation {
                    include_children: false,
                    label: "Creation Dxf".to_owned(),
                    source_paths: vec![PathBuf::from("root.SLDASM")],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
            operation_node_ports(NodeId::new()),
        )
        .unwrap();
    let store = cx.new(|_| store);
    let rects = Rc::new(RefCell::new(Vec::new()));
    let captured = rects.clone();
    let renderer = jellyflow_gpui_kit::node_renderer_mut(move |store, ctx, window, cx| {
        if [input, bom, operation].contains(&ctx.item.id) {
            captured.borrow_mut().push((ctx.item.id, ctx.item.screen_rect()));
        }
        create_node_renderer(None)(store, ctx, window, cx)
    });
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new("measure-test", store.clone(), renderer, cx)
        },
    );
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();
    let quads = ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        window
            .painted_quads()
            .into_iter()
            .map(|quad| quad.bounds.map(|value| value.as_f32() / scale))
            .collect::<Vec<_>>()
    });
    let rect_of = |id: NodeId| {
        rects
            .borrow()
            .iter()
            .find(|(node, _)| *node == id)
            .map(|(_, rect)| *rect)
            .expect("node rect captured")
    };
    let inside = |rect: ViewRect, quad: &gpui::Bounds<f32>| {
        let center_x = quad.origin.x + quad.size.width / 2.0;
        center_x > rect.origin.x
            && center_x < rect.origin.x + rect.size.width
            && quad.origin.y >= rect.origin.y - 1.0
    };
    // The cards now use the reduced heights.
    let bom_rect = rect_of(bom);
    let operation_rect = rect_of(operation);
    assert!((bom_rect.size.height - BOM_NODE_HEIGHT).abs() < 0.01);
    assert!((operation_rect.size.height - OPERATION_NODE_HEIGHT).abs() < 0.01);
    assert!((rect_of(input).size.height - SOLIDWORKS_NODE_HEIGHT).abs() < 0.01);
    // The quantity moved into the colored header (its position is asserted
    // in quantity_sits_in_the_header_right_and_the_title_yields); the old
    // body badge pill must no longer paint inside the BOM card.
    assert!(
        !quads.iter().any(|quad| {
            inside(bom_rect, quad)
                && quad.size.width > 15.0
                && quad.size.width < 40.0
                && quad.size.height > 15.0
                && quad.size.height < 40.0
        }),
        "the old body badge pill still paints inside the BOM card"
    );
    // The Process button (the lowest element of an operation card) still sits
    // inside the card.
    let button = quads
        .iter()
        .find(|quad| {
            inside(operation_rect, quad)
                && quad.size.width > 40.0
                && quad.size.width < 80.0
                && quad.size.height > 15.0
                && quad.size.height < 25.0
        })
        .expect("process button quad painted");
    let button_bottom = button.origin.y + button.size.height;
    assert!(
        button_bottom <= operation_rect.origin.y + operation_rect.size.height,
        "process button bottom {button_bottom:.1} overflows the card bottom {:.1}",
        operation_rect.origin.y + operation_rect.size.height
    );
}

#[test]
fn search_nodes_matches_names_paths_and_kind_labels() {
    let mut store = CanvasStore::new(Graph::new());
    let bom = |name: &str, file: &str, is_assembly: bool| {
        NodeData::BomComponent {
            name: name.to_owned(),
            path: format!("{name}@Root"),
            file_path: Some(file.to_owned()),
            is_assembly,
            suppressed: false,
            hidden: false,
            quantity: 1,
            properties: CustomProperties::new(),
            sheet_metal: Default::default(),
        }
    };
    let part = store
        .add_node(Node::new(
            "bom_component",
            CanvasPoint::new(0.0, 0.0),
            bom("Débit1", r"G:\SW\Débit1.SLDPRT", false),
        ))
        .unwrap();
    let assembly = store
        .add_node(Node::new(
            "bom_component",
            CanvasPoint::new(0.0, 0.0),
            bom("Assemblage tôle", r"G:\SW\Assemblage tôle.SLDASM", true),
        ))
        .unwrap();
    let graph = store.graph();

    // Display name, case-insensitive.
    assert_eq!(search_nodes(graph, "DÉBIT"), vec![part]);
    // Source file path.
    assert_eq!(search_nodes(graph, "sldasm"), vec![assembly]);
    // French kind labels, like the card renderer shows.
    assert_eq!(search_nodes(graph, "pièce"), vec![part]);
    assert_eq!(search_nodes(graph, "sous-ensemble"), vec![assembly]);
    // Every term must match, across fields.
    assert_eq!(search_nodes(graph, "assemblage sldasm"), vec![assembly]);
    assert!(search_nodes(graph, "débit sldasm").is_empty());
    // No match and blank queries yield no hits.
    assert!(search_nodes(graph, "inexistant").is_empty());
    assert!(search_nodes(graph, "   ").is_empty());
}

/// End-to-end: typing in the strip's search field projects the hits onto the
/// canvas as an emphasis filter, and clearing the query drops it.
#[gpui_kit::test]
fn search_input_filters_canvas_through_emphasis_mode(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();

    let assembly = ui.update(|window, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        let bom = |name: &str, file: &str, is_assembly: bool| NodeData::BomComponent {
            name: name.to_owned(),
            path: format!("{name}@Root"),
            file_path: Some(file.to_owned()),
            is_assembly,
            suppressed: false,
            hidden: false,
            quantity: 1,
            properties: CustomProperties::new(),
            sheet_metal: Default::default(),
        };
        let assembly = store.update(cx, |store, _| {
            store
                .add_node(Node::new(
                    "bom_component",
                    CanvasPoint::new(0.0, 0.0),
                    bom("Assemblage tôle", r"G:\SW\Assemblage tôle.SLDASM", true),
                ))
                .unwrap()
        });
        store.update(cx, |store, _| {
            store
                .add_node(Node::new(
                    "bom_component",
                    CanvasPoint::new(0.0, 200.0),
                    bom("Débit1", r"G:\SW\Débit1.SLDPRT", false),
                ))
                .unwrap()
        });
        let input = editor.read(cx).search_input.clone();
        input.update(cx, |input, cx| input.set_value("sldasm", window, cx));
        // `set_value` emits no Change event, so refresh explicitly, like the
        // strip's clear button does.
        editor.update(cx, |editor, cx| editor.refresh_search(cx));
        assembly
    });
    ui.refresh().unwrap();
    ui.read(|cx| {
        let mode = editor.read(cx).canvas.read(cx).emphasis_mode();
        match mode {
            EmphasisMode::Custom { nodes, .. } => {
                assert_eq!(nodes.len(), 1);
                assert!(nodes.contains(&assembly));
            }
            other => panic!("expected custom emphasis, got {other:?}"),
        }
        assert_eq!(editor.read(cx).search_hits, 1);
    });

    // Clearing the query drops the filter.
    ui.update(|window, cx| {
        let input = editor.read(cx).search_input.clone();
        input.update(cx, |input, cx| input.set_value("", window, cx));
        editor.update(cx, |editor, cx| editor.refresh_search(cx));
    });
    ui.refresh().unwrap();
    ui.read(|cx| {
        assert!(matches!(
            editor.read(cx).canvas.read(cx).emphasis_mode(),
            EmphasisMode::None
        ));
    });
}

/// The dim veil painted over the nodes that do not match the search query
/// must be clearly stronger than the jellyflow gpui default (0.16), which
/// is nearly invisible on the dark canvas.
#[test]
fn search_dim_wash_opacity_is_stronger_than_the_gpui_default() {
    assert_eq!(
        canvas_appearance().chrome.emphasis_wash_opacity,
        SEARCH_DIM_WASH_OPACITY
    );
    assert!(SEARCH_DIM_WASH_OPACITY >= 0.6);
}

/// The strip's "Ajuster la vue" button path: fit_view must zoom out to frame
/// nodes that start far outside the viewport.
#[gpui_kit::test]
fn fit_view_frames_distant_nodes(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    for (x, y) in [(0.0, 0.0), (4000.0, 3000.0)] {
        store
            .add_node_with_ports(
                Node::new(
                    "solidworks_input",
                    CanvasPoint::new(x, y),
                    NodeData::input(PathBuf::from("a.SLDPRT")),
                )
                .with_fixed_size(CanvasSize::new(
                    SOLIDWORKS_NODE_WIDTH,
                    SOLIDWORKS_NODE_HEIGHT,
                )),
                workflow_ports(NodeId::new()),
            )
            .unwrap();
    }
    let store = cx.new(|_| store);
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new("fit-test", store.clone(), create_node_renderer(None), cx)
        },
    );
    let canvas = window.root(cx).unwrap();
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();
    let zoom_before = ui.read(|cx| canvas.read(cx).viewport().zoom);
    ui.update(|window, cx| {
        canvas.update(cx, |canvas, cx| canvas.fit_view(48.0, None, window, cx));
    });
    ui.refresh().unwrap();
    let zoom_after = ui.read(|cx| canvas.read(cx).viewport().zoom);
    assert!(
        zoom_after < zoom_before && zoom_after > 0.0,
        "fit_view should zoom out to frame the distant nodes (before={zoom_before}, after={zoom_after})"
    );
}

#[test]
fn component_kind_label_distinguishes_tole_from_plain_parts() {
    assert_eq!(
        NodeData::component_kind_label(true, false),
        "Sous-ensemble"
    );
    // An assembly is never a "Tôle", even if its facts say otherwise.
    assert_eq!(NodeData::component_kind_label(true, true), "Sous-ensemble");
    assert_eq!(NodeData::component_kind_label(false, true), "Tôle");
    assert_eq!(NodeData::component_kind_label(false, false), "Pièce");
}

#[test]
fn format_measure_uses_french_decimals_and_trims_zeros() {
    assert_eq!(format_measure(2.0), "2");
    assert_eq!(format_measure(164.1), "164,1");
    assert_eq!(format_measure(129.0), "129");
    assert_eq!(format_measure(0.5), "0,5");
    assert_eq!(format_measure(2.25), "2,25");
}

#[test]
fn search_nodes_matches_tole_label_with_and_without_accent() {
    let mut store = CanvasStore::new(Graph::new());
    let support = store
        .add_node(Node::new(
            "bom_component",
            CanvasPoint::new(0.0, 0.0),
            NodeData::BomComponent {
                name: "Support".to_owned(),
                path: "support@Root".to_owned(),
                file_path: Some(r"C:\components\support.SLDPRT".to_owned()),
                is_assembly: false,
                suppressed: false,
                hidden: false,
                quantity: 1,
                properties: CustomProperties::new(),
                sheet_metal: sw_file_direct_acces::SheetMetalInfo {
                    is_sheet_metal: true,
                    thickness: Some(2.0),
                    bends: Some(1),
                    flat_bounds: None,
                },
            },
        ))
        .unwrap();
    let graph = store.graph();

    // The card label "Tôle" is searchable, accented or not.
    assert_eq!(search_nodes(graph, "tôle"), vec![support]);
    assert_eq!(search_nodes(graph, "tole"), vec![support]);
    // A sheet-metal part is no longer labeled "Pièce".
    assert!(search_nodes(graph, "pièce").is_empty());
}

#[test]
fn file_nodes_carry_only_the_operations_ports() {
    let mut store = CanvasStore::new(Graph::new());
    // A part carries the purple node-only connector alone.
    let part = store
        .add_node_with_ports(
            Node::new(
                "solidworks_input",
                CanvasPoint::new(0.0, 0.0),
                NodeData::input(PathBuf::from("piece.SLDPRT")),
            ),
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    let part_ports: Vec<_> = store.graph().node_ports(part).collect();
    assert_eq!(part_ports.len(), 1);
    assert_eq!(part_ports[0].key, OPERATION_PORT_KEY);

    // An assembly carries both connectors: purple (node alone) and orange
    // (node + children).
    let assembly_node = store
        .add_node_with_ports(
            Node::new(
                "solidworks_input",
                CanvasPoint::new(0.0, 0.0),
                NodeData::input(PathBuf::from("root.SLDASM")),
            ),
            assembly_node_ports(NodeId::new()),
        )
        .unwrap();
    let assembly_ports: Vec<_> = store.graph().node_ports(assembly_node).collect();
    assert_eq!(assembly_ports.len(), 2);
    for key in [OPERATION_PORT_KEY, OPERATION_ORANGE_PORT_KEY] {
        assert!(assembly_ports.iter().any(|port| {
            port.key == key
                && port.direction == PortDirection::Out
                && port.side == Some(HandlePosition::Right)
        }));
    }

    // BOM components created from an assembly walk follow their own kind:
    // the Bolt part gets the purple connector only.
    let assembly = sw_file_direct_acces::Assembly {
        name: "Root".to_owned(),
        configuration: "Default".to_owned(),
        configurations: vec!["Default".to_owned()],
        properties: CustomProperties::new(),
        components: vec![component("Bolt", "bolt@Root", false, vec![])],
    };
    add_bom_nodes(&mut store, assembly_node, assembly, CanvasPoint::new(300.0, 0.0)).unwrap();
    let bom_ports: Vec<_> = store
        .graph()
        .nodes
        .values()
        .filter(|node| matches!(node.data, NodeData::BomComponent { .. }))
        .flat_map(|node| store.graph().node_ports(node.id))
        .collect();
    assert_eq!(bom_ports.len(), 1);
    assert_eq!(bom_ports[0].key, OPERATION_PORT_KEY);

    // A group carries the orange node + children connector only: no hierarchy
    // in/out ports anymore.
    let group = store
        .add_node_with_ports(
            Node::new(
                "group",
                CanvasPoint::new(0.0, 0.0),
                NodeData::Group {
                    label: "Groupe".to_owned(),
                    source_paths: vec![PathBuf::from("piece.SLDPRT")],
                },
            ),
            workflow_ports(NodeId::new()),
        )
        .unwrap();
    let mut group_keys: Vec<_> = store
        .graph()
        .node_ports(group)
        .map(|port| port.key.as_str())
        .collect();
    group_keys.sort_unstable();
    assert_eq!(group_keys, vec![OPERATION_ORANGE_PORT_KEY]);
}

#[gpui_kit::test]
fn file_node_keeps_hierarchy_dots_without_in_out_ports(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    store
        .add_node_with_ports(
            Node::new(
                "bom",
                CanvasPoint::new(100.0, 100.0),
                NodeData::BomComponent {
                    name: "Débit1".to_owned(),
                    path: "débit1@Root".to_owned(),
                    file_path: Some(r"G:\SW\Débit1.SLDPRT".to_owned()),
                    is_assembly: true,
                    suppressed: false,
                    hidden: false,
                    quantity: 1,
                    properties: CustomProperties::new(),
                    sheet_metal: Default::default(),
                },
            )
            .with_fixed_size(CanvasSize::new(BOM_NODE_WIDTH, BOM_NODE_HEIGHT)),
            assembly_node_ports(NodeId::new()),
        )
        .unwrap();
    let store = cx.new(|_| store);
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new(
                "file-node-dots",
                store.clone(),
                create_node_renderer(None),
                cx,
            )
        },
    );
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();
    let dot_centers = ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        window
            .painted_quads()
            .into_iter()
            .filter_map(|quad| {
                let bounds = quad.bounds.map(|value| value.as_f32() / scale);
                // Port dots are 12px; card and header quads are much larger.
                (bounds.size.width > 6.0
                    && bounds.size.width < 16.0
                    && bounds.size.height > 6.0
                    && bounds.size.height < 16.0)
                    .then(|| {
                        (
                            bounds.origin.x + bounds.size.width / 2.0,
                            bounds.origin.y + bounds.size.height / 2.0,
                        )
                    })
            })
            .collect::<Vec<_>>()
    });
    let has_dot_near = |x: f32, y: f32| {
        dot_centers
            .iter()
            .any(|&(center_x, center_y)| (center_x - x).abs() < 3.0 && (center_y - y).abs() < 3.0)
    };
    // Node spans x 100..320, y 100..(100 + BOM_NODE_HEIGHT) at zoom 1. The
    // hierarchy dots sit at the vertical center of each side, the purple
    // operations dot below the right one (OPERATION_PORT_RATIO of the side
    // height) and the orange one below the purple (OPERATION_ORANGE_PORT_RATIO).
    let node_top = 100.0;
    let middle_y = node_top + BOM_NODE_HEIGHT / 2.0;
    let purple_y = node_top + (BOM_NODE_HEIGHT - 10.0) * OPERATION_PORT_RATIO + 5.0;
    let orange_y = node_top + (BOM_NODE_HEIGHT - 10.0) * OPERATION_ORANGE_PORT_RATIO + 5.0;
    assert!(has_dot_near(112.0, middle_y), "left hierarchy dot painted");
    assert!(has_dot_near(308.0, middle_y), "right hierarchy dot painted");
    assert!(has_dot_near(308.0, purple_y), "purple operations dot painted");
    assert!(has_dot_near(308.0, orange_y), "orange operations dot painted");
}

#[gpui_kit::test]
fn derived_branch_wires_reach_inset_decorative_dots(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    let file_node = |name: &str, x: f32, y: f32| {
        Node::new(
            "solidworks_input",
            CanvasPoint::new(x, y),
            NodeData::input(PathBuf::from(name)),
        )
        .with_fixed_size(CanvasSize::new(
            SOLIDWORKS_NODE_WIDTH,
            SOLIDWORKS_NODE_HEIGHT,
        ))
    };
    let parent = store
        .add_node_with_ports(
            file_node("parent.SLDASM", 100.0, 200.0),
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    let first = store
        .add_node_with_ports(
            file_node("first.SLDPRT", 400.0, 100.0).with_branch_parent(parent, 0),
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    let second = store
        .add_node_with_ports(
            file_node("second.SLDPRT", 400.0, 300.0).with_branch_parent(parent, 1),
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    let lonely = store
        .add_node_with_ports(
            file_node("lonely.SLDPRT", 650.0, 450.0),
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    let store = cx.new(|_| store);
    let rects = Rc::new(RefCell::new(HashMap::new()));
    let captured_rects = rects.clone();
    let renderer = jellyflow_gpui_kit::node_renderer_mut(move |store, ctx, window, cx| {
        if [parent, first, second, lonely].contains(&ctx.item.id) {
            captured_rects
                .borrow_mut()
                .insert(ctx.item.id, ctx.item.screen_rect());
        }
        create_node_renderer_with_derived_branches(None, true)(store, ctx, window, cx)
    });
    let mut profile = CanvasProfile::workflow();
    profile.drop.orientation = BranchLayoutMode::Right;
    profile.scene.structural_connectors =
        StructuralConnectorMode::derived(EdgeRoute::fork_spine());
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new("derived-port-test", store.clone(), renderer, cx)
                .with_profile(profile)
                .with_appearance(canvas_appearance())
        },
    );
    let canvas = window.root(cx).unwrap();
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();

    let routes = ui.read(|cx| {
        let view = canvas.read(cx).view_snapshot();
        [first, second].map(|child| view.structural_route(child).map(|route| route.endpoints))
    });
    let assert_point = |actual: CanvasPoint, expected: CanvasPoint, label: &str| {
        assert!(
            (actual.x - expected.x).abs() < 0.01 && (actual.y - expected.y).abs() < 0.01,
            "{label}: actual {actual:?}, expected {expected:?}"
        );
    };
    for (index, child) in [first, second].into_iter().enumerate() {
        let endpoints = routes[index].unwrap_or_else(|| panic!("derived route missing for {child:?}"));
        assert_point(
            endpoints.source.point,
            CanvasPoint::new(100.0 + SOLIDWORKS_NODE_WIDTH, 200.0 + SOLIDWORKS_NODE_HEIGHT / 2.0),
            "parent frame attachment",
        );
        let child_y = if index == 0 { 100.0 } else { 300.0 };
        assert_point(
            endpoints.target.point,
            CanvasPoint::new(400.0, child_y + SOLIDWORKS_NODE_HEIGHT / 2.0),
            "child frame attachment",
        );
    }

    let path_paints = ui.update(painted_path_colors);
    let structural_color = canvas_appearance().theme.edge_structural;
    let painted_rects = rects.borrow();
    for (node, right_side) in [(parent, true), (first, false), (second, false)] {
        let rect = painted_rects[&node];
        let y = rect.origin.y + rect.size.height / 2.0;
        let (min_x, max_x) = if right_side {
            (
                rect.origin.x + rect.size.width - 12.0,
                rect.origin.x + rect.size.width,
            )
        } else {
            (rect.origin.x, rect.origin.x + 12.0)
        };
        assert!(
            has_horizontal_stub(&path_paints, structural_color, min_x, max_x, y, 5.0),
            "missing painted branch stub for {node:?} at x {min_x}..{max_x}, y {y}: {path_paints:?}"
        );
    }
    let lonely_rect = painted_rects[&lonely];
    let lonely_y = lonely_rect.origin.y + lonely_rect.size.height / 2.0;
    assert!(
        !has_horizontal_stub(
            &path_paints,
            structural_color,
            lonely_rect.origin.x,
            lonely_rect.origin.x + 12.0,
            lonely_y,
            5.0,
        ),
        "unconnected left decorative dot gained a wire stub"
    );
    assert!(
        !has_horizontal_stub(
            &path_paints,
            structural_color,
            lonely_rect.origin.x + lonely_rect.size.width - 12.0,
            lonely_rect.origin.x + lonely_rect.size.width,
            lonely_y,
            5.0,
        ),
        "unconnected right decorative dot gained a wire stub"
    );
    drop(painted_rects);

    ui.update(|window, cx| {
        canvas.update(cx, |canvas, cx| {
            canvas.toggle_view_collapsed(parent, window, cx);
        });
    });
    ui.refresh().unwrap();
    ui.read(|cx| {
        let view = canvas.read(cx).view_snapshot();
        assert!(!view.is_node_effectively_visible(first));
        assert!(!view.is_node_effectively_visible(second));
    });
    let collapsed_paints = ui.update(painted_path_colors);
    let collapsed_rects = rects.borrow();
    let parent_rect = collapsed_rects[&parent];
    let parent_y = parent_rect.origin.y + parent_rect.size.height / 2.0;
    assert!(
        !has_horizontal_stub(
            &collapsed_paints,
            structural_color,
            parent_rect.origin.x + parent_rect.size.width - 12.0,
            parent_rect.origin.x + parent_rect.size.width,
            parent_y,
            5.0,
        ),
        "collapsed parent kept a stub toward hidden children: {collapsed_paints:?}"
    );
}

#[gpui_kit::test]
fn operation_wire_anchors_and_stubs_follow_inset_ports(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    let source = store
        .add_node_with_ports(
            Node::new(
                "solidworks_input",
                CanvasPoint::new(100.0, 200.0),
                NodeData::input(PathBuf::from("assembly.sldasm")),
            )
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    let target = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(450.0, 200.0),
                NodeData::Operation {
                    include_children: false,
                    label: "Creation STEP".to_owned(),
                    source_paths: vec![PathBuf::from("assembly.sldasm")],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
            operation_node_ports(NodeId::new()),
        )
        .unwrap();
    let source_port = store
        .graph()
        .ports
        .values()
        .find(|port| port.node == source && port.key == OPERATION_PORT_KEY)
        .unwrap()
        .id;
    let target_port = store
        .graph()
        .ports
        .values()
        .find(|port| port.node == target && port.key == INPUT_PORT_KEY)
        .unwrap()
        .id;
    let edge = store
        .transaction(|transaction| {
            transaction.add_edge(
                Edge::between_ports(source, source_port, target, target_port)
                    .with_kind(EdgeKind::Flow),
            )
        })
        .unwrap();
    let store = cx.new(|_| store);
    let rects = Rc::new(RefCell::new(HashMap::new()));
    let captured_rects = rects.clone();
    let renderer = jellyflow_gpui_kit::node_renderer_mut(move |store, ctx, window, cx| {
        if [source, target].contains(&ctx.item.id) {
            captured_rects
                .borrow_mut()
                .insert(ctx.item.id, ctx.item.screen_rect());
        }
        create_node_renderer(None)(store, ctx, window, cx)
    });
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new("operation-port-test", store.clone(), renderer, cx)
                .with_profile(CanvasProfile::workflow())
                .with_appearance(canvas_appearance())
                .with_edge_style_resolver(jellyflow_gpui_kit::edge_style_resolver(edge_style))
        },
    );
    let canvas = window.root(cx).unwrap();
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();

    let endpoints = ui
        .read(|cx| {
            canvas
                .read(cx)
                .view_snapshot()
                .edge_route(edge)
                .map(|route| route.endpoints)
        })
        .expect("authored operation route cached");
    let assert_point = |actual: CanvasPoint, expected: CanvasPoint, label: &str| {
        assert!(
            (actual.x - expected.x).abs() < 0.5 && (actual.y - expected.y).abs() < 0.5,
            "{label}: actual {actual:?}, expected {expected:?} (pixel snapping tolerance)"
        );
    };
    assert_point(
        endpoints.source.point,
        CanvasPoint::new(
            100.0 + SOLIDWORKS_NODE_WIDTH - 12.0,
            200.0 + (SOLIDWORKS_NODE_HEIGHT - 10.0) * OPERATION_PORT_RATIO + 5.0,
        ),
        "source operation anchor",
    );
    assert_point(
        endpoints.target.point,
        CanvasPoint::new(
            450.0 + 12.0,
            200.0 + (OPERATION_NODE_HEIGHT - 10.0) * OPERATION_INPUT_RATIO + 5.0,
        ),
        "target operation anchor",
    );

    let path_paints = ui.update(painted_path_colors);
    let purple = operation_colors().1.into();
    let rects = rects.borrow();
    let source_rect = rects[&source];
    let source_y = source_rect.origin.y
        + (source_rect.size.height - 10.0) * OPERATION_PORT_RATIO
        + 5.0;
    assert!(
        has_horizontal_stub(
            &path_paints,
            purple,
            source_rect.origin.x + source_rect.size.width - 12.0,
            source_rect.origin.x + source_rect.size.width,
            source_y,
            8.0,
        ),
        "source operation stub missing: {path_paints:?}"
    );
    let target_rect = rects[&target];
    let target_y = target_rect.origin.y
        + (target_rect.size.height - 10.0) * OPERATION_INPUT_RATIO
        + 5.0;
    assert!(
        has_horizontal_stub(
            &path_paints,
            purple,
            target_rect.origin.x,
            target_rect.origin.x + 12.0,
            target_y,
            8.0,
        ),
        "target operation stub missing: {path_paints:?}"
    );
}

#[gpui_kit::test]
fn delete_key_removes_whole_lineage_like_the_selection_bar_button(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    let (assembly_node, parent, bolt) = ui.update(|_window, cx| {
        let editor = editor.read(cx);
        let store = editor.entity_graph_store.clone();
        let assembly_node = store.update(cx, |store, _| {
            store
                .add_node(Node::new(
                    "solidworks_input",
                    CanvasPoint::new(100.0, 100.0),
                    NodeData::input(PathBuf::from("assembly.sldasm")),
                ))
                .unwrap()
        });
        store.update(cx, |store, _| {
            add_bom_nodes(
                store,
                assembly_node,
                sw_file_direct_acces::Assembly {
                    name: "Root".to_owned(),
                    configuration: "Default".to_owned(),
                    configurations: vec!["Default".to_owned()],
                    properties: CustomProperties::new(),
                    components: vec![component(
                        "Subassembly",
                        "sub@Root",
                        true,
                        vec![component("Bolt", "bolt@Sub/sub@Root", false, vec![])],
                    )],
                },
                CanvasPoint::new(500.0, 100.0),
            )
            .unwrap();
        });
        let (parent, bolt) = {
            let store = store.read(cx);
            let find = |name: &str| {
                store
                    .graph()
                    .nodes
                    .values()
                    .find(|node| node.data.display_name() == name)
                    .unwrap()
                    .id
            };
            (find("Subassembly"), find("Bolt"))
        };
        (assembly_node, parent, bolt)
    });
    ui.refresh().unwrap();

    let click_node = |ui: &mut gpui_kit::VisualTestContext, node: NodeId| {
        let position = ui.read(|cx| {
            editor
                .read(cx)
                .canvas
                .read(cx)
                .node_screen_bounds(node, cx)
                .unwrap()
                .center()
        });
        ui.simulate_mouse_down(
            position,
            gpui_kit::MouseButton::Left,
            gpui_kit::Modifiers::default(),
        );
        ui.simulate_mouse_up(
            position,
            gpui_kit::MouseButton::Left,
            gpui_kit::Modifiers::default(),
        );
        ui.refresh().unwrap();
    };
    let nodes_present = |ui: &gpui_kit::VisualTestContext, expected: bool| {
        ui.read(|cx| {
            let store = editor.read(cx).entity_graph_store.read(cx);
            assert_eq!(store.graph().nodes.contains_key(&parent), expected);
            assert_eq!(store.graph().nodes.contains_key(&bolt), expected);
            assert!(store.graph().nodes.contains_key(&assembly_node));
        });
    };

    // Select the subassembly, then press Delete: the whole lineage goes,
    // exactly like the selection bar's "Supprimer" button.
    click_node(&mut ui, parent);
    ui.read(|cx| {
        let canvas = editor.read(cx).canvas.read(cx);
        assert!(canvas.selection().nodes.contains(&parent));
    });
    ui.update(|window, cx| {
        let canvas = editor.read(cx).canvas.read(cx);
        let focus = canvas.focus_handle(cx);
        assert!(
            focus.contains_focused(window, cx),
            "clicking a node must give the canvas keyboard focus"
        );
    });
    ui.dispatch_keystroke(
        window_handle,
        gpui_kit::Keystroke::parse("delete").unwrap(),
    );
    ui.refresh().unwrap();
    nodes_present(&ui, false);

    // One undo step restores the whole lineage.
    ui.dispatch_keystroke(
        window_handle,
        gpui_kit::Keystroke::parse("ctrl-z").unwrap(),
    );
    ui.refresh().unwrap();
    nodes_present(&ui, true);

    // Backspace deletes the lineage too.
    click_node(&mut ui, parent);
    ui.dispatch_keystroke(
        window_handle,
        gpui_kit::Keystroke::parse("backspace").unwrap(),
    );
    ui.refresh().unwrap();
    nodes_present(&ui, false);
    ui.dispatch_keystroke(
        window_handle,
        gpui_kit::Keystroke::parse("ctrl-z").unwrap(),
    );
    ui.refresh().unwrap();
    nodes_present(&ui, true);

    // While the search field holds focus, Backspace edits its text instead
    // of deleting the selected nodes: the "!Input" context predicate keeps
    // the field's own bindings winning.
    click_node(&mut ui, parent);
    ui.update(|window, cx| {
        let (focus, search_input) = {
            let editor = editor.read(cx);
            (
                editor.search_input.read(cx).focus_handle(cx),
                editor.search_input.clone(),
            )
        };
        window.focus(&focus, cx);
        search_input.update(cx, |input, cx| {
            input.set_value("abc", window, cx);
        });
    });
    ui.dispatch_keystroke(
        window_handle,
        gpui_kit::Keystroke::parse("backspace").unwrap(),
    );
    ui.refresh().unwrap();
    ui.read(|cx| {
        let editor = editor.read(cx);
        assert_eq!(editor.search_input.read(cx).value().as_str(), "ab");
    });
    nodes_present(&ui, true);
}

#[test]
fn graph_json_round_trip_preserves_the_whole_graph() {
    let mut store = CanvasStore::new(Graph::new());
    let input = store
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
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    // Properties and sheet-metal facts ride along inside NodeData.
    store
        .update_node_data(input, |data| {
            let mut properties = CustomProperties::new();
            properties.insert("Matériau".to_owned(), Some("Acier".to_owned()));
            data.set_properties(properties);
            data.set_sheet_metal(sw_file_direct_acces::SheetMetalInfo {
                is_sheet_metal: true,
                thickness: Some(2.0),
                bends: Some(1),
                flat_bounds: Some(sw_file_direct_acces::FlatBounds {
                    length: 164.1,
                    width: 129.0,
                }),
            });
        })
        .unwrap();
    add_bom_nodes(
        &mut store,
        input,
        sw_file_direct_acces::Assembly {
            name: "Root".to_owned(),
            configuration: "Default".to_owned(),
            configurations: vec!["Default".to_owned()],
            properties: CustomProperties::new(),
            components: vec![component(
                "Subassembly",
                "sub@Root",
                true,
                vec![component("Bolt", "bolt@Sub/sub@Root", false, vec![])],
            )],
        },
        CanvasPoint::new(500.0, 100.0),
    )
    .unwrap();
    // An operation node wired from the input's purple port.
    let operation = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(900.0, 100.0),
                NodeData::Operation {
                    include_children: false,
                    label: "STEP".to_owned(),
                    source_paths: vec![PathBuf::from("assembly.sldasm")],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
            operation_node_ports(NodeId::new()),
        )
        .unwrap();
    let source_port = store
        .graph()
        .ports
        .values()
        .find(|port| port.node == input && port.key == OPERATION_PORT_KEY)
        .unwrap()
        .id;
    let target_port = store
        .graph()
        .ports
        .values()
        .find(|port| port.node == operation && port.key == INPUT_PORT_KEY)
        .unwrap()
        .id;
    store
        .transaction(|transaction| {
            transaction.add_edge(
                Edge::between_ports(input, source_port, operation, target_port)
                    .with_kind(EdgeKind::Flow),
            )
        })
        .unwrap();

    let path = std::env::temp_dir().join(format!("sw_flow_round_trip_{}.json", std::process::id()));
    save_graph_to_path(&store, Some(jellyflow::ViewState::default()), &path).unwrap();
    let saved = load_graph_from_path(&path).unwrap();
    std::fs::remove_file(&path).ok();

    assert!(saved.view().is_some());
    assert_eq!(&saved.into_graph(), store.graph());
}

#[test]
fn load_graph_rejects_foreign_newer_and_corrupt_files() {
    let dir = std::env::temp_dir();
    let base = format!("sw_flow_reject_{}", std::process::id());
    let valid = dir.join(format!("{base}_valid.json"));
    let foreign = dir.join(format!("{base}_foreign.json"));
    let newer = dir.join(format!("{base}_newer.json"));
    let corrupt = dir.join(format!("{base}_corrupt.json"));

    let store = CanvasStore::new(Graph::new());
    save_graph_to_path(&store, None, &valid).unwrap();
    let json = std::fs::read_to_string(&valid).unwrap();

    // The unmodified file loads; each tampered variant is refused.
    assert!(load_graph_from_path(&valid).is_ok());
    std::fs::write(&foreign, json.replacen("sw_flow-graph", "other-app", 1)).unwrap();
    assert!(load_graph_from_path(&foreign).is_err());
    std::fs::write(&newer, json.replacen("\"version\": 1", "\"version\": 99", 1)).unwrap();
    assert!(load_graph_from_path(&newer).is_err());
    std::fs::write(&corrupt, "not json at all").unwrap();
    assert!(load_graph_from_path(&corrupt).is_err());

    for path in [&valid, &foreign, &newer, &corrupt] {
        std::fs::remove_file(path).ok();
    }
}

#[test]
fn load_error_messages_explain_the_problem() {
    let dir = std::env::temp_dir();
    let base = format!("sw_flow_err_msg_{}", std::process::id());
    let valid = dir.join(format!("{base}_valid.json"));
    let foreign = dir.join(format!("{base}_foreign.json"));
    let newer = dir.join(format!("{base}_newer.json"));

    let store = CanvasStore::new(Graph::new());
    save_graph_to_path(&store, None, &valid).unwrap();
    let json = std::fs::read_to_string(&valid).unwrap();

    // A foreign file says it is not a sw_flow save.
    std::fs::write(&foreign, json.replacen("sw_flow-graph", "other-app", 1)).unwrap();
    let error = load_graph_from_path(&foreign).unwrap_err();
    assert!(error.contains("sauvegarde sw_flow"), "{error}");

    // A version mismatch names both versions so the user understands.
    std::fs::write(&newer, json.replacen("\"version\": 1", "\"version\": 99", 1)).unwrap();
    let error = load_graph_from_path(&newer).unwrap_err();
    assert!(error.contains("version 99"), "{error}");
    assert!(error.contains("version 1"), "{error}");

    for path in [&valid, &foreign, &newer] {
        std::fs::remove_file(path).ok();
    }
}

#[gpui_kit::test]
fn load_error_dialog_shows_the_reason(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let _editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    ui.update(|window, cx| {
        show_message_dialog(
            window,
            cx,
            "Impossible de charger le graphe",
            vec!["Version de sauvegarde inattendue : ce fichier est en version 99.".to_owned()],
        );
    });
    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let closable = ui
        .update_window(window_handle, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .any(|snapshot| snapshot.label() == Some("Fermer"))
        })
        .unwrap();
    assert!(closable, "the error dialog paints its Fermer button");
}

#[gpui_kit::test]
fn loading_a_saved_graph_replaces_the_canvas_content(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    // Build a graph in the editor's store and save it to a temp file.
    let path = ui.update(|_window, cx| {
        let (store, canvas) = {
            let editor = editor.read(cx);
            (editor.entity_graph_store.clone(), editor.canvas.clone())
        };
        store.update(cx, |store, _| {
            let input = store
                .add_node_with_ports(
                    Node::new(
                        "solidworks_input",
                        CanvasPoint::new(100.0, 100.0),
                        NodeData::input(PathBuf::from("piece.SLDPRT")),
                    )
                    .with_fixed_size(CanvasSize::new(
                        SOLIDWORKS_NODE_WIDTH,
                        SOLIDWORKS_NODE_HEIGHT,
                    )),
                    file_node_ports(NodeId::new()),
                )
                .unwrap();
            add_bom_nodes(
                store,
                input,
                sw_file_direct_acces::Assembly {
                    name: "Root".to_owned(),
                    configuration: "Default".to_owned(),
                    configurations: vec!["Default".to_owned()],
                    properties: CustomProperties::new(),
                    components: vec![component("Bolt", "bolt@Root", false, vec![])],
                },
                CanvasPoint::new(500.0, 100.0),
            )
            .unwrap();
        });
        let saved = {
            let store = store.read(cx);
            SavedGraph::new(store.graph().clone(), canvas.read(cx).save_view_state())
        };
        let path =
            std::env::temp_dir().join(format!("sw_flow_ui_load_{}.json", std::process::id()));
        std::fs::write(&path, saved.to_json().unwrap()).unwrap();
        path
    });
    ui.refresh().unwrap();

    // Replace the canvas content with something else entirely.
    ui.update(|_window, cx| {
        let store = {
            let editor = editor.read(cx);
            editor.entity_graph_store.clone()
        };
        store.update(cx, |store, cx| {
            store.replace_graph(Graph::new()).unwrap();
            store
                .add_node(Node::new(
                    "solidworks_input",
                    CanvasPoint::new(0.0, 0.0),
                    NodeData::input(PathBuf::from("other.SLDPRT")),
                ))
                .unwrap();
            cx.notify();
        });
    });
    ui.refresh().unwrap();

    // Load the save file through the same path the strip button uses.
    let saved = load_graph_from_path(&path).unwrap();
    std::fs::remove_file(&path).ok();
    ui.update(|window, cx| {
        editor.update(cx, |this, cx| {
            this.replace_with_loaded_graph(saved, window, cx);
        });
    });
    ui.refresh().unwrap();

    ui.read(|cx| {
        let editor = editor.read(cx);
        let store = editor.entity_graph_store.read(cx);
        let names: Vec<String> = store
            .graph()
            .nodes
            .values()
            .map(|node| node.data.display_name())
            .collect();
        assert!(names.contains(&"piece.SLDPRT".to_owned()), "names: {names:?}");
        assert!(names.contains(&"Bolt".to_owned()), "names: {names:?}");
        assert!(
            !names.contains(&"other.SLDPRT".to_owned()),
            "names: {names:?}"
        );
        // replace_graph purged the undo history, and the search field was
        // cleared so no stale filter hides the loaded nodes.
        assert!(!store.can_undo());
        assert_eq!(editor.search_input.read(cx).value().as_str(), "");
    });
}

#[test]
fn operation_labels_round_trip_and_file_kind_operations() {
    let operations = SolidWorksFileKind::Assembly.operations();
    // The multi-DXF export runs on the source's children: the wire-drop menu
    // offers it on the orange connector of assemblies only, so it is not in
    // the per-file-kind list (the purple node-only connector never shows it).
    assert!(!operations.contains(&OperationKind::DxfCreation));
    // The flat parts list is not a per-file-kind operation: the wire-drop
    // menu offers it on the orange connector only (it covers the whole graph).
    assert!(!operations.contains(&OperationKind::FlatListCreation));
    // A plain part offers no DXF entry: no flat pattern can be generated.
    assert!(!SolidWorksFileKind::Part
        .operations()
        .contains(&OperationKind::Dxf));
    assert!(!SolidWorksFileKind::Part
        .operations()
        .contains(&OperationKind::DxfCreation));
    assert_eq!(OperationKind::DxfCreation.label(), "Creation des DXF");
    assert_eq!(OperationKind::FlatListCreation.label(), "Creation Liste à plat");
    assert_eq!(
        OperationKind::MissingPlans.label(),
        "Liste des plans manquant"
    );
    // The DXF label varies with the source; every form maps back to the same
    // kind, including the label of older saved graphs.
    for label in ["Creation des DXF", "Creation DXF unique", "Creation Dxf"] {
        assert_eq!(OperationKind::from_label(label), Some(OperationKind::DxfCreation));
    }
    // The Plans entry was renamed: both the new and the former label map
    // back to the same kind.
    assert_eq!(OperationKind::Plans.label(), "Recherche des plans");
    for label in ["Recherche des plans", "Plans"] {
        assert_eq!(OperationKind::from_label(label), Some(OperationKind::Plans));
    }
    // Every kind round-trips through its label, which is how operation
    // nodes recover their kind when Process is clicked.
    for kind in [
        OperationKind::Step,
        OperationKind::Dxf,
        OperationKind::Plans,
        OperationKind::Pdf,
        OperationKind::Print,
        OperationKind::DxfCreation,
        OperationKind::FlatListCreation,
        OperationKind::MissingPlans,
    ] {
        assert_eq!(OperationKind::from_label(kind.label()), Some(kind));
    }
    assert_eq!(OperationKind::from_label("Inexistant"), None);
}

/// The menu icon table agreed with the user, as Lucide equivalents of the
/// UTF-8 glyphs first chosen: each kind shows this icon beside its menu
/// entry while the stored label stays clean.
#[test]
fn operation_kind_icons_match_the_agreed_table() {
    for (kind, icon) in [
        (OperationKind::Step, IconName::Box),
        (OperationKind::Dxf, IconName::Pencil),
        (OperationKind::Plans, IconName::Search),
        (OperationKind::Pdf, IconName::FileText),
        (OperationKind::Print, IconName::Printer),
        (OperationKind::DxfCreation, IconName::Pencil),
        (OperationKind::FlatListCreation, IconName::List),
        (OperationKind::MissingPlans, IconName::FileX),
    ] {
        assert_eq!(kind.icon(), icon, "icon of {kind:?}");
    }
}

/// The operation menu is drawn by the app: storing it in the editor state
/// renders it anchored at the drop point, and its items show up in the
/// window's accessibility snapshots.
#[gpui_kit::test]
fn operation_menu_renders_its_items(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    // Store an open menu in the editor state, anchored at a known point.
    ui.update(|window, cx| {
        let menu = PopupMenu::build(window, cx, |menu, _, _| {
            menu.item(PopupMenuItem::new("⬡ Creation STEP"))
                .item(PopupMenuItem::new("🔍 Recherche des plans"))
        });
        editor.update(cx, |this, cx| {
            let subscription = cx.subscribe(&menu, |this, _, _: &gpui_kit::DismissEvent, cx| {
                this.operation_menu = None;
                cx.notify();
            });
            this.operation_menu = Some((
                menu,
                gpui_kit::point(gpui_kit::px(120.0), gpui_kit::px(120.0)),
                subscription,
            ));
            cx.notify();
        });
    });
    ui.refresh().unwrap();

    let labels: Vec<String> = ui
        .update_window(window_handle, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .filter_map(|snapshot| snapshot.label().map(str::to_owned))
                .collect()
        })
        .unwrap();
    assert!(
        labels.iter().any(|label| label.contains("Creation STEP")),
        "menu item missing from snapshots: {labels:?}"
    );
    assert!(
        labels
            .iter()
            .any(|label| label.contains("Recherche des plans")),
        "second menu item missing from snapshots: {labels:?}"
    );
}

/// Every Lucide icon used by the app (top strip and selection bar) loads
/// from the complete catalog: the default asset bundle (107 icons) lacks
/// several of them, which rendered invisible until the app switched to
/// AllAssets.
#[test]
fn all_assets_loads_the_app_icons() {
    use gpui_kit::AssetSource as _;
    let assets = gpui_kit::assets::AllAssets::new("");
    for path in [
        "icons/file-plus.svg",
        "icons/folder-open.svg",
        "icons/save.svg",
        "icons/undo-2.svg",
        "icons/redo-2.svg",
        "icons/maximize.svg",
        "icons/x.svg",
        "icons/settings.svg",
        "icons/external-link.svg",
        "icons/refresh-cw.svg",
        "icons/chevron-down.svg",
        "icons/chevron-right.svg",
        "icons/group.svg",
        "icons/trash.svg",
        "icons/box.svg",
        "icons/pencil.svg",
        "icons/search.svg",
        "icons/file-text.svg",
        "icons/printer.svg",
        "icons/list.svg",
        "icons/file-x.svg",
    ] {
        let bytes = assets
            .load(path)
            .unwrap_or_else(|error| panic!("{path} failed to load: {error}"))
            .unwrap_or_else(|| panic!("{path} is not embedded"));
        assert!(!bytes.is_empty(), "{path} is empty");
    }
}

#[test]
fn sheet_metal_paths_under_finds_tole_components() {
    let mut store = CanvasStore::new(Graph::new());
    let assembly_node = store
        .add_node_with_ports(
            Node::new(
                "solidworks_input",
                CanvasPoint::new(100.0, 100.0),
                NodeData::input(PathBuf::from("root.SLDASM")),
            )
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    let mut tole = component("tole", "tole@Root", false, vec![]);
    tole.file_path = Some(r"G:\SW\tole.SLDPRT".to_owned());
    tole.sheet_metal = sw_file_direct_acces::SheetMetalInfo {
        is_sheet_metal: true,
        thickness: Some(2.0),
        bends: Some(1),
        flat_bounds: None,
    };
    add_bom_nodes(
        &mut store,
        assembly_node,
        sw_file_direct_acces::Assembly {
            name: "Root".to_owned(),
            configuration: "Default".to_owned(),
            configurations: vec!["Default".to_owned()],
            properties: CustomProperties::new(),
            components: vec![tole, component("Bolt", "bolt@Root", false, vec![])],
        },
        CanvasPoint::new(500.0, 100.0),
    )
    .unwrap();
    // An Extraction à plat operation node wired from the assembly's purple port.
    let operation = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(900.0, 100.0),
                NodeData::Operation {
                    include_children: false,
                    label: "Creation Dxf".to_owned(),
                    source_paths: vec![PathBuf::from("root.SLDASM")],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
            operation_node_ports(NodeId::new()),
        )
        .unwrap();
    let source_port = store
        .graph()
        .ports
        .values()
        .find(|port| port.node == assembly_node && port.key == OPERATION_PORT_KEY)
        .unwrap()
        .id;
    let target_port = store
        .graph()
        .ports
        .values()
        .find(|port| port.node == operation && port.key == INPUT_PORT_KEY)
        .unwrap()
        .id;
    store
        .transaction(|transaction| {
            transaction.add_edge(
                Edge::between_ports(assembly_node, source_port, operation, target_port)
                    .with_kind(EdgeKind::Flow),
            )
        })
        .unwrap();

    // Only the sheet-metal component's document path comes back.
    assert_eq!(
        sheet_metal_paths_under(store.graph(), operation),
        vec![r"G:\SW\tole.SLDPRT".to_owned()]
    );

    // The same tôle referenced by a second node still yields a single path:
    // one DXF per unique part file, not one per occurrence.
    store
        .add_node_with_ports(
            Node::new(
                "bom_component",
                CanvasPoint::new(500.0, 300.0),
                NodeData::BomComponent {
                    name: "tole copie".to_owned(),
                    path: "tole-copie@Root".to_owned(),
                    file_path: Some(r"G:\SW\tole.SLDPRT".to_owned()),
                    is_assembly: false,
                    suppressed: false,
                    hidden: false,
                    quantity: 1,
                    properties: CustomProperties::new(),
                    sheet_metal: sw_file_direct_acces::SheetMetalInfo {
                        is_sheet_metal: true,
                        thickness: Some(2.0),
                        bends: Some(1),
                        flat_bounds: None,
                    },
                },
            )
            .with_fixed_size(CanvasSize::new(BOM_NODE_WIDTH, BOM_NODE_HEIGHT))
            .with_branch_parent(assembly_node, 99),
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    assert_eq!(
        sheet_metal_paths_under(store.graph(), operation),
        vec![r"G:\SW\tole.SLDPRT".to_owned()]
    );

    // An operation node with no incoming wire has no source to scan.
    let lonely = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(900.0, 300.0),
                NodeData::Operation {
                    include_children: false,
                    label: "Creation Dxf".to_owned(),
                    source_paths: vec![PathBuf::from("root.SLDASM")],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            ),
            operation_node_ports(NodeId::new()),
        )
        .unwrap();
    assert!(sheet_metal_paths_under(store.graph(), lonely).is_empty());
}

#[test]
fn sheet_metal_paths_under_includes_a_sheet_metal_part_source() {
    let mut store = CanvasStore::new(Graph::new());
    // A sheet-metal part imported directly, wired as the operation's source:
    // the DXF operation on a part is the same command as on an assembly.
    let mut data = NodeData::input(PathBuf::from(r"G:\SW\tole.SLDPRT"));
    data.set_sheet_metal(sw_file_direct_acces::SheetMetalInfo {
        is_sheet_metal: true,
        thickness: Some(2.0),
        bends: Some(1),
        flat_bounds: None,
    });
    let part = store
        .add_node_with_ports(
            Node::new("solidworks_input", CanvasPoint::new(100.0, 100.0), data).with_fixed_size(
                CanvasSize::new(SOLIDWORKS_NODE_WIDTH, SOLIDWORKS_NODE_HEIGHT),
            ),
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    let operation = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(500.0, 100.0),
                NodeData::Operation {
                    include_children: false,
                    label: "Creation Dxf".to_owned(),
                    source_paths: vec![PathBuf::from(r"G:\SW\tole.SLDPRT")],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
            operation_node_ports(NodeId::new()),
        )
        .unwrap();
    let source_port = store
        .graph()
        .ports
        .values()
        .find(|port| port.node == part && port.key == OPERATION_PORT_KEY)
        .unwrap()
        .id;
    let target_port = store
        .graph()
        .ports
        .values()
        .find(|port| port.node == operation && port.key == INPUT_PORT_KEY)
        .unwrap()
        .id;
    store
        .transaction(|transaction| {
            transaction.add_edge(
                Edge::between_ports(part, source_port, operation, target_port)
                    .with_kind(EdgeKind::Flow),
            )
        })
        .unwrap();

    // The part itself is the only sheet-metal path.
    assert_eq!(
        sheet_metal_paths_under(store.graph(), operation),
        vec![r"G:\SW\tole.SLDPRT".to_owned()]
    );
}

/// Process on an operation node whose label matches no known operation
/// kind still opens the not-implemented notice. Safety: the unknown label
/// can never dispatch to a real COM run, which no headless test may launch.
#[gpui_kit::test]
fn process_button_shows_not_implemented_dialog_for_unknown_operation(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    // An operation node with a label no OperationKind matches.
    let operation = ui.update(|_window, cx| {
        let store = {
            let editor = editor.read(cx);
            editor.entity_graph_store.clone()
        };
        store.update(cx, |store, _| {
            store
                .add_node_with_ports(
                    Node::new(
                        "operation",
                        CanvasPoint::new(100.0, 100.0),
                        NodeData::Operation {
                            include_children: false,
                            label: "Operation future".to_owned(),
                            source_paths: vec![PathBuf::from("piece.SLDPRT")],
                            printer_a4_a3: None,
                            printer_a2_a0: None,
                        },
                    )
                    .with_fixed_size(CanvasSize::new(
                        OPERATION_NODE_WIDTH,
                        OPERATION_NODE_HEIGHT,
                    )),
                    operation_node_ports(NodeId::new()),
                )
                .unwrap()
        })
    });
    ui.refresh().unwrap();

    // The Process button is painted on the operation card; click it.
    let position = ui
        .update_window(window_handle, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .find(|snapshot| snapshot.label() == Some("Process"))
                .expect("Process button is painted")
                .bounds()
                .center()
        })
        .unwrap();
    ui.simulate_mouse_down(
        position,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.simulate_mouse_up(
        position,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.refresh().unwrap();
    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // The not-implemented notice opens, and the node is untouched.
    let dialog_open = ui
        .update_window(window_handle, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .any(|snapshot| snapshot.label() == Some("Fermer"))
        })
        .unwrap();
    assert!(dialog_open, "the not-implemented dialog opens");
    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        assert!(store.graph().nodes.contains_key(&operation));
    });
}

/// Process on a PDF operation node dispatches to the PDF export, not to the
/// not-implemented notice: with no source path the export returns before
/// any COM work, so no dialog opens and no stage is set. Safety: the empty
/// source list is what keeps this headless — with sources, Process would
/// launch a real SolidWorks export on the test machine.
#[gpui_kit::test]
fn pdf_process_dispatches_to_the_export_with_empty_sources(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    let operation = ui.update(|_window, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        store.update(cx, |store, _| {
            store
                .add_node_with_ports(
                    Node::new(
                        "operation",
                        CanvasPoint::new(100.0, 100.0),
                        NodeData::Operation {
                            include_children: false,
                            label: OperationKind::Pdf.label().to_owned(),
                            source_paths: vec![],
                            printer_a4_a3: None,
                            printer_a2_a0: None,
                        },
                    )
                    .with_fixed_size(CanvasSize::new(
                        OPERATION_NODE_WIDTH,
                        OPERATION_NODE_HEIGHT,
                    )),
                    operation_node_ports(NodeId::new()),
                )
                .unwrap()
        })
    });
    ui.refresh().unwrap();

    ui.update(|window, cx| {
        editor.update(cx, |this, cx| {
            this.process_operation(operation, window, cx);
        });
    });
    ui.refresh().unwrap();
    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // No not-implemented dialog: the PDF export accepted the dispatch and
    // returned early on the empty source list.
    let dialog_open = ui
        .update_window(window_handle, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .any(|snapshot| snapshot.label() == Some("Fermer"))
        })
        .unwrap();
    assert!(!dialog_open, "no dialog opens for an empty PDF export");
    ui.read(|cx| {
        assert!(
            editor.read(cx).operation_stage(operation).is_none(),
            "no export run started on an empty source list"
        );
    });
}

/// The plan search picks the `.slddrw` files sharing the source file's stem
/// in the same directory, case-insensitively, and nothing else.
#[test]
fn find_plan_files_matches_same_stem_drawings_case_insensitively() {
    let directory =
        std::env::temp_dir().join(format!("sw_flow_plans_search_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("Piece.SLDPRT"), b"part").unwrap();
    std::fs::write(directory.join("piece.SLDDRW"), b"drawing").unwrap();
    std::fs::write(directory.join("Piece.dxf"), b"dxf").unwrap();
    std::fs::write(directory.join("Other.SLDDRW"), b"other").unwrap();
    // A drawing in a subdirectory must not be picked up.
    std::fs::create_dir_all(directory.join("sub")).unwrap();
    std::fs::write(directory.join("sub").join("Piece.SLDDRW"), b"nested").unwrap();

    let plans = find_plan_files(&directory.join("Piece.SLDPRT"));
    assert_eq!(plans, vec![directory.join("piece.SLDDRW")]);

    let _ = std::fs::remove_dir_all(&directory);
}

/// The plan search returns nothing when no drawing matches or the source
/// directory cannot be read.
#[test]
fn find_plan_files_returns_empty_without_matching_drawing() {
    let directory = std::env::temp_dir().join(format!("sw_flow_plans_none_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("piece.SLDPRT"), b"part").unwrap();
    std::fs::write(directory.join("piece.SLDASM"), b"assembly").unwrap();

    assert!(find_plan_files(&directory.join("piece.SLDPRT")).is_empty());
    assert!(
        find_plan_files(&directory.join("missing").join("piece.SLDPRT")).is_empty(),
        "an unreadable directory yields no plans"
    );

    let _ = std::fs::remove_dir_all(&directory);
}

#[gpui_kit::test]
fn plans_operation_attaches_found_plans_as_child_nodes(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let directory =
        std::env::temp_dir().join(format!("sw_flow_plans_attach_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let part_path = directory.join("piece.SLDPRT");
    let plan_path = directory.join("piece.SLDDRW");
    std::fs::write(&part_path, b"part").unwrap();
    std::fs::write(&plan_path, b"drawing").unwrap();

    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    // A Plans operation node whose source is the temporary part file.
    let operation = ui.update(|_window, cx| {
        let store = {
            let editor = editor.read(cx);
            editor.entity_graph_store.clone()
        };
        store.update(cx, |store, _| {
            store
                .add_node_with_ports(
                    Node::new(
                        "operation",
                        CanvasPoint::new(100.0, 100.0),
                        NodeData::Operation {
                            include_children: false,
                            label: OperationKind::Plans.label().to_owned(),
                            source_paths: vec![part_path.clone()],
                            printer_a4_a3: None,
                            printer_a2_a0: None,
                        },
                    )
                    .with_fixed_size(CanvasSize::new(
                        OPERATION_NODE_WIDTH,
                        OPERATION_NODE_HEIGHT,
                    )),
                    operation_node_ports(NodeId::new()),
                )
                .unwrap()
        })
    });
    ui.refresh().unwrap();

    // The Process button is painted on the operation card; click it.
    let position = ui
        .update_window(window_handle, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .find(|snapshot| snapshot.label() == Some("Process"))
                .expect("Process button is painted")
                .bounds()
                .center()
        })
        .unwrap();
    ui.simulate_mouse_down(
        position,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.simulate_mouse_up(
        position,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.refresh().unwrap();

    // The found plan is attached as a branch child of the operation node, in
    // the column to its right, with its purple operations connector.
    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        let graph = store.graph();
        let plans: Vec<&Node<NodeData>> = graph
            .nodes
            .values()
            .filter(|node| matches!(node.data, NodeData::Plan { .. }))
            .collect();
        assert_eq!(plans.len(), 1, "exactly one plan node is attached");
        let plan = plans[0];
        match &plan.data {
            NodeData::Plan { path } => assert_eq!(path, &plan_path),
            _ => unreachable!(),
        }
        assert_eq!(plan.branch_parent, Some(operation));
        assert_eq!(
            plan.pos,
            CanvasPoint::new(100.0 + OPERATION_NODE_WIDTH + BOM_HORIZONTAL_GAP, 100.0)
        );
        assert!(
            graph
                .ports
                .values()
                .any(|port| port.node == plan.id && port.key == OPERATION_PORT_KEY),
            "the plan node carries the purple operations connector"
        );
    });

    // The confirmation dialog opens.
    let dialog_open = ui
        .update_window(window_handle, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .any(|snapshot| snapshot.label() == Some("Fermer"))
        })
        .unwrap();
    assert!(dialog_open, "the confirmation dialog opens");

    // Running Process again must not duplicate the plan node.
    ui.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.process_operation(operation, window, cx);
        });
    });
    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        let count = store
            .graph()
            .nodes
            .values()
            .filter(|node| matches!(node.data, NodeData::Plan { .. }))
            .count();
        assert_eq!(count, 1, "re-running Process does not duplicate the plan");
    });

    let _ = std::fs::remove_dir_all(&directory);
}

/// Plans operation nodes carry the orange connector (grouped operations on
/// their children); other operation nodes keep the input port only. Checked
/// through the port migration that runs when a graph is loaded.
#[test]
fn plans_operation_nodes_carry_the_orange_connector() {
    let mut graph: Graph<NodeData, (), ()> = Graph::new();
    let (plans, step) = {
        let mut add_operation = |label: &str| {
            let node = graph.add_node(
                Node::new(
                    "operation",
                    CanvasPoint::new(0.0, 0.0),
                    NodeData::Operation {
                        include_children: false,
                        label: label.to_owned(),
                        source_paths: vec![PathBuf::from("piece.SLDPRT")],
                        printer_a4_a3: None,
                        printer_a2_a0: None,
                    },
                )
                .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
            );
            graph.add_port(
                Port::new(node, INPUT_PORT_KEY, PortDirection::In)
                    .with_side(HandlePosition::Left),
            );
            node
        };
        (
            add_operation(OperationKind::Plans.label()),
            add_operation(OperationKind::Step.label()),
        )
    };

    migrate_operation_ports(&mut graph);

    let has_port = |node: NodeId, key: &str| {
        graph
            .ports
            .values()
            .any(|port| port.node == node && port.key == key)
    };
    assert!(
        has_port(plans, OPERATION_ORANGE_PORT_KEY),
        "Plans operation node gains the orange connector"
    );
    assert!(
        !has_port(step, OPERATION_ORANGE_PORT_KEY),
        "other operation nodes keep no orange connector"
    );
    for node in [plans, step] {
        assert!(
            has_port(node, INPUT_PORT_KEY),
            "the input port is preserved on {node:?}"
        );
    }
}

/// Loading an older graph drops the hierarchy ports of group frames: only
/// the orange connector remains. Operation input ports are untouched.
#[test]
fn migrate_operation_ports_drops_group_hierarchy_ports() {
    let mut graph: Graph<NodeData, (), ()> = Graph::new();
    let group = graph.add_node(Node::container_frame(
        "group",
        CanvasRect::new(CanvasPoint::new(0.0, 0.0), CanvasSize::new(400.0, 300.0)),
        NodeData::Group {
            label: group_title(0),
            source_paths: vec![],
        },
    ));
    for (key, direction, side) in [
        (INPUT_PORT_KEY, PortDirection::In, HandlePosition::Left),
        (OUTPUT_PORT_KEY, PortDirection::Out, HandlePosition::Right),
        (
            OPERATION_ORANGE_PORT_KEY,
            PortDirection::Out,
            HandlePosition::Right,
        ),
    ] {
        graph.add_port(Port::new(group, key, direction).with_side(side));
    }
    // An operation node keeps its input port through the migration.
    let operation = graph.add_node(
        Node::new(
            "operation",
            CanvasPoint::new(0.0, 400.0),
            NodeData::Operation {
                include_children: false,
                label: OperationKind::Step.label().to_owned(),
                source_paths: vec![],
                printer_a4_a3: None,
                printer_a2_a0: None,
            },
        )
        .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
    );
    graph.add_port(
        Port::new(operation, INPUT_PORT_KEY, PortDirection::In).with_side(HandlePosition::Left),
    );

    migrate_operation_ports(&mut graph);

    let group_keys: Vec<&str> = graph
        .ports
        .values()
        .filter(|port| port.node == group)
        .map(|port| port.key.as_str())
        .collect();
    assert_eq!(
        group_keys,
        vec![OPERATION_ORANGE_PORT_KEY],
        "a group frame keeps only its orange connector"
    );
    assert!(
        graph
            .ports
            .values()
            .any(|port| port.node == operation && port.key == INPUT_PORT_KEY),
        "the operation input port is preserved"
    );
}

/// Newly created operation nodes get their ports from their kind: Plans
/// operations carry the orange connector, the others the input port only.
#[test]
fn operation_ports_follow_the_operation_kind() {
    let plans_ports = operation_ports_for_kind(NodeId::new(), OperationKind::Plans);
    assert_eq!(plans_ports.len(), 2);
    assert!(plans_ports.iter().any(|port| port.key == INPUT_PORT_KEY));
    assert!(
        plans_ports
            .iter()
            .any(|port| port.key == OPERATION_ORANGE_PORT_KEY)
    );
    for kind in [OperationKind::Step, OperationKind::Dxf, OperationKind::FlatListCreation] {
        let ports = operation_ports_for_kind(NodeId::new(), kind);
        assert_eq!(ports.len(), 1, "{kind:?} keeps the input port only");
        assert_eq!(ports[0].key, INPUT_PORT_KEY);
    }
}

/// An operation node's orange connector applies to its children only, never
/// to the operation's own source files; a file node's orange connector still
/// covers the node and its children.
#[test]
fn operation_orange_connector_targets_the_operation_children() {
    let mut graph: Graph<NodeData, (), ()> = Graph::new();
    let file = graph.add_node(
        Node::new(
            "solidworks_input",
            CanvasPoint::new(0.0, 0.0),
            NodeData::input(PathBuf::from("a.SLDPRT")),
        )
        .with_fixed_size(CanvasSize::new(SOLIDWORKS_NODE_WIDTH, SOLIDWORKS_NODE_HEIGHT)),
    );
    let file_child = graph.add_node(
        Node::new(
            "solidworks_input",
            CanvasPoint::new(300.0, 0.0),
            NodeData::input(PathBuf::from("b.SLDPRT")),
        )
        .with_branch_parent(file, 0)
        .with_fixed_size(CanvasSize::new(SOLIDWORKS_NODE_WIDTH, SOLIDWORKS_NODE_HEIGHT)),
    );
    let _ = file_child;
    let operation = graph.add_node(
        Node::new(
            "operation",
            CanvasPoint::new(0.0, 200.0),
            NodeData::Operation {
                include_children: false,
                label: OperationKind::Plans.label().to_owned(),
                source_paths: vec![PathBuf::from("piece.SLDPRT")],
                printer_a4_a3: None,
                printer_a2_a0: None,
            },
        )
        .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
    );
    let _plan = graph.add_node(
        Node::new(
            "plan",
            CanvasPoint::new(300.0, 200.0),
            NodeData::Plan {
                path: PathBuf::from("piece.SLDDRW"),
            },
        )
        .with_branch_parent(operation, 0)
        .with_fixed_size(CanvasSize::new(SOLIDWORKS_NODE_WIDTH, SOLIDWORKS_NODE_HEIGHT)),
    );

    // Orange drag from the operation node: the children's files only.
    assert_eq!(
        operation_source_paths(&graph, operation, true),
        vec![PathBuf::from("piece.SLDDRW")]
    );
    // A file node's orange drag still covers the node and its children.
    assert_eq!(
        operation_source_paths(&graph, file, true),
        vec![PathBuf::from("a.SLDPRT"), PathBuf::from("b.SLDPRT")]
    );
    assert_eq!(
        operation_source_paths(&graph, file, false),
        vec![PathBuf::from("a.SLDPRT")]
    );
}

#[gpui_kit::test]
fn plans_operation_node_paints_yellow_junction_and_orange_connectors(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    let plans = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(100.0, 100.0),
                NodeData::Operation {
                    include_children: false,
                    label: OperationKind::Plans.label().to_owned(),
                    source_paths: vec![PathBuf::from("piece.SLDPRT")],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(
                OPERATION_NODE_WIDTH,
                operation_node_height(OperationKind::Plans),
            )),
            operation_ports_for_kind(NodeId::new(), OperationKind::Plans),
        )
        .unwrap();
    let step = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(500.0, 100.0),
                NodeData::Operation {
                    include_children: false,
                    label: OperationKind::Step.label().to_owned(),
                    source_paths: vec![PathBuf::from("piece.SLDPRT")],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(
                OPERATION_NODE_WIDTH,
                operation_node_height(OperationKind::Step),
            )),
            operation_ports_for_kind(NodeId::new(), OperationKind::Step),
        )
        .unwrap();
    // A plan child below the Plans node, so the junction dot has a branch.
    let _plan = store
        .add_node_with_ports(
            Node::new(
                "plan",
                CanvasPoint::new(100.0, 250.0),
                NodeData::Plan {
                    path: PathBuf::from("piece.SLDDRW"),
                },
            )
            .with_branch_parent(plans, 0)
            .with_fixed_size(CanvasSize::new(SOLIDWORKS_NODE_WIDTH, SOLIDWORKS_NODE_HEIGHT)),
            file_node_ports(NodeId::new()),
        )
        .unwrap();

    let store = cx.new(|_| store);
    let rects = Rc::new(RefCell::new(HashMap::new()));
    let captured_rects = rects.clone();
    let renderer = jellyflow_gpui_kit::node_renderer_mut(move |store, ctx, window, cx| {
        captured_rects
            .borrow_mut()
            .insert(ctx.item.id, ctx.item.screen_rect());
        create_node_renderer(None)(store, ctx, window, cx)
    });
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(1200.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new("plans-connectors", store.clone(), renderer, cx)
                .with_appearance(canvas_appearance())
        },
    );
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();
    let rects = rects.borrow().clone();

    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        let quads = window.painted_quads();
        // A small painted dot of `color` inside the given rect, on its right
        // side when `right_side` is set.
        let dot_near = |x: f32, y: f32, w: f32, h: f32, color: gpui::Hsla, right_side: bool| {
            quads.iter().any(|quad| {
                let bounds = painted_quad_bounds(quad, scale);
                let center = bounds_center(&bounds);
                bounds.size.width >= 5.0
                    && bounds.size.width <= 16.0
                    && bounds.size.height >= 5.0
                    && bounds.size.height <= 16.0
                    && center.0 >= x - 2.0
                    && center.0 <= x + w + 2.0
                    && center.1 >= y - 2.0
                    && center.1 <= y + h + 2.0
                    && (!right_side || center.0 >= x + w - 20.0)
                    && quad.background.as_solid() == Some(color)
            })
        };
        let yellow: gpui::Hsla = gpui_kit::rgb(0xF2C94C).into();
        let orange: gpui::Hsla = gpui_kit::rgb(0xE67E22).into();
        let plans_rect = rects.get(&plans).copied().expect("plans rect captured");
        let step_rect = rects.get(&step).copied().expect("step rect captured");
        assert!(
            dot_near(
                plans_rect.origin.x,
                plans_rect.origin.y,
                plans_rect.size.width,
                plans_rect.size.height,
                yellow,
                true
            ),
            "yellow junction dot missing on the Plans node"
        );
        assert!(
            dot_near(
                plans_rect.origin.x,
                plans_rect.origin.y,
                plans_rect.size.width,
                plans_rect.size.height,
                orange,
                true
            ),
            "orange connector dot missing on the Plans node"
        );
        assert!(
            !dot_near(
                step_rect.origin.x,
                step_rect.origin.y,
                step_rect.size.width,
                step_rect.size.height,
                yellow,
                true
            ),
            "no yellow junction dot on a plain operation node"
        );
        assert!(
            !dot_near(
                step_rect.origin.x,
                step_rect.origin.y,
                step_rect.size.width,
                step_rect.size.height,
                orange,
                true
            ),
            "no orange connector dot on a plain operation node"
        );
    });
}

/// The selection bar's open action targets file nodes with a real document
/// path only: parts, assemblies, drawings, attached plans, and BOM
/// components whose document path was resolved.
#[test]
fn openable_file_path_covers_file_nodes_only() {
    assert_eq!(
        NodeData::input(PathBuf::from("piece.SLDPRT")).openable_file_path(),
        Some(Path::new("piece.SLDPRT"))
    );
    assert_eq!(
        NodeData::input(PathBuf::from("assemblage.SLDASM")).openable_file_path(),
        Some(Path::new("assemblage.SLDASM"))
    );
    assert_eq!(
        NodeData::input(PathBuf::from("plan.SLDDRW")).openable_file_path(),
        Some(Path::new("plan.SLDDRW"))
    );
    assert_eq!(
        NodeData::Plan {
            path: PathBuf::from("piece.SLDDRW"),
        }
        .openable_file_path(),
        Some(Path::new("piece.SLDDRW"))
    );
    // A BOM component opens only when its document path was resolved.
    assert_eq!(
        part_node("P", "Part", 1).openable_file_path(),
        Some(Path::new(r"G:\SW\P.SLDPRT"))
    );
    let unresolved = NodeData::BomComponent {
        name: "P".to_owned(),
        path: "P@Root".to_owned(),
        file_path: None,
        is_assembly: false,
        suppressed: false,
        hidden: false,
        quantity: 1,
        properties: CustomProperties::new(),
        sheet_metal: Default::default(),
    };
    assert_eq!(unresolved.openable_file_path(), None);
    // Operation and group nodes stand for no document.
    let operation = NodeData::Operation {
        label: OperationKind::Plans.label().to_owned(),
        source_paths: vec![PathBuf::from("piece.SLDPRT")],
        include_children: false,
        printer_a4_a3: None,
        printer_a2_a0: None,
    };
    assert_eq!(operation.openable_file_path(), None);
    let group = NodeData::Group {
        label: group_title(2),
        source_paths: vec![PathBuf::from("a.SLDPRT")],
    };
    assert_eq!(group.openable_file_path(), None);
}

/// The selection bar offers "Ouvrir" on file nodes: the button paints with
/// its tooltip, and stays inert on nodes without a document path — clicking
/// it on an operation node must do nothing and never reach SolidWorks.
#[gpui_kit::test]
fn selection_bar_offers_open_for_file_nodes(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    let (part, operation) = ui.update(|_window, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        let part = store.update(cx, |store, _| {
            store
                .add_node(Node::new(
                    "solidworks_input",
                    CanvasPoint::new(100.0, 100.0),
                    NodeData::input(PathBuf::from("piece.SLDPRT")),
                ))
                .unwrap()
        });
        let operation = store.update(cx, |store, _| {
            store
                .add_node_with_ports(
                    Node::new(
                        "operation",
                        CanvasPoint::new(600.0, 400.0),
                        NodeData::Operation {
                            include_children: false,
                            label: OperationKind::Step.label().to_owned(),
                            source_paths: vec![PathBuf::from("piece.SLDPRT")],
                            printer_a4_a3: None,
                            printer_a2_a0: None,
                        },
                    )
                    .with_fixed_size(CanvasSize::new(
                        OPERATION_NODE_WIDTH,
                        OPERATION_NODE_HEIGHT,
                    )),
                    operation_node_ports(NodeId::new()),
                )
                .unwrap()
        });
        (part, operation)
    });
    ui.refresh().unwrap();

    fn click(
        ui: &mut gpui_kit::VisualTestContext,
        position: gpui_kit::Point<gpui_kit::Pixels>,
    ) {
        ui.simulate_mouse_down(
            position,
            gpui_kit::MouseButton::Left,
            gpui_kit::Modifiers::default(),
        );
        ui.simulate_mouse_up(
            position,
            gpui_kit::MouseButton::Left,
            gpui_kit::Modifiers::default(),
        );
        ui.refresh().unwrap();
    }
    fn item_position(
        ui: &mut gpui_kit::VisualTestContext,
        window: gpui_kit::AnyWindowHandle,
        label: &str,
    ) -> gpui_kit::Point<gpui_kit::Pixels> {
        ui.update_window(window, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .find(|snapshot| snapshot.label() == Some(label))
                .expect("bar button is painted")
                .bounds()
                .center()
        })
        .unwrap()
    }

    // Select the part node: the bar floats above it with the open button.
    let part_position = ui.read(|cx| {
        editor
            .read(cx)
            .canvas
            .read(cx)
            .node_screen_bounds(part, cx)
            .unwrap()
            .center()
    });
    click(&mut ui, part_position);
    let open_position = item_position(&mut ui, window_handle, "Ouvrir");

    // Hovering the open button records its tooltip label; leaving clears it.
    ui.simulate_mouse_move(open_position, None, gpui_kit::Modifiers::default());
    ui.refresh().unwrap();
    ui.read(|cx| {
        assert_eq!(
            editor.read(cx).hovered_selection_label.as_deref(),
            Some("Ouvrir"),
            "hovering the open button did not record the hovered item"
        );
    });
    ui.simulate_mouse_move(
        gpui_kit::Point::new(gpui_kit::px(10.0), gpui_kit::px(600.0)),
        None,
        gpui_kit::Modifiers::default(),
    );
    ui.refresh().unwrap();
    ui.read(|cx| {
        assert_eq!(editor.read(cx).hovered_selection_label, None);
    });

    // Select the operation node through its title band (away from the
    // Process button): the open button is still painted but disabled, and
    // clicking it must do nothing — no dialog, graph untouched.
    let operation_position = ui.read(|cx| {
        let bounds = editor
            .read(cx)
            .canvas
            .read(cx)
            .node_screen_bounds(operation, cx)
            .unwrap();
        gpui_kit::Point::new(
            bounds.origin.x + gpui_kit::px(30.0),
            bounds.origin.y + gpui_kit::px(15.0),
        )
    });
    click(&mut ui, operation_position);
    let open_position = item_position(&mut ui, window_handle, "Ouvrir");
    click(&mut ui, open_position);
    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let dialog_open = ui
        .update_window(window_handle, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .any(|snapshot| snapshot.label() == Some("Fermer"))
        })
        .unwrap();
    assert!(
        !dialog_open,
        "clicking the disabled open button opened a dialog"
    );
    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        assert!(store.graph().nodes.contains_key(&operation));
        assert!(store.graph().nodes.contains_key(&part));
    });
}

/// The reload action targets assembly nodes with a resolvable document path
/// only: assembly file nodes and BOM sub-assemblies with a known file.
#[test]
fn reloadable_assembly_path_covers_assembly_nodes_only() {
    assert_eq!(
        NodeData::input(PathBuf::from("assembly.SLDASM")).reloadable_assembly_path(),
        Some(Path::new("assembly.SLDASM"))
    );
    assert_eq!(
        NodeData::input(PathBuf::from("piece.SLDPRT")).reloadable_assembly_path(),
        None
    );
    assert_eq!(
        NodeData::input(PathBuf::from("plan.SLDDRW")).reloadable_assembly_path(),
        None
    );
    assert_eq!(
        NodeData::Plan {
            path: PathBuf::from("piece.SLDDRW"),
        }
        .reloadable_assembly_path(),
        None
    );
    let bom_node = |is_assembly: bool, file_path: Option<&str>| NodeData::BomComponent {
        name: "Node".to_owned(),
        path: "node@Root".to_owned(),
        file_path: file_path.map(str::to_owned),
        is_assembly,
        suppressed: false,
        hidden: false,
        quantity: 1,
        properties: CustomProperties::new(),
        sheet_metal: Default::default(),
    };
    assert_eq!(
        bom_node(true, Some(r"C:\components\Sub.SLDASM")).reloadable_assembly_path(),
        Some(Path::new(r"C:\components\Sub.SLDASM"))
    );
    assert_eq!(bom_node(true, None).reloadable_assembly_path(), None);
    assert_eq!(
        bom_node(false, Some(r"C:\components\Part.SLDPRT")).reloadable_assembly_path(),
        None
    );
}

/// Reloading the children of an assembly node rebuilds the BOM subtree from
/// the freshly read file, re-attaches the operation wires that were anchored
/// in the old subtree to the reloaded node with the same document path, and
/// lands in a single undo step.
#[gpui_kit::test]
fn apply_reload_rebuilds_children_and_reattaches_operation_wires(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    let assembly_v1 = || sw_file_direct_acces::Assembly {
        name: "Root".to_owned(),
        configuration: "Default".to_owned(),
        configurations: vec!["Default".to_owned()],
        properties: CustomProperties::new(),
        components: vec![
            component("Part1", "part1@Root", false, vec![]),
            component(
                "Sub",
                "sub@Root",
                true,
                vec![component("Part2", "part2@Sub/sub@Root", false, vec![])],
            ),
        ],
    };

    let (assembly_node, operation, old_part1, old_part1_pos) = ui.update(|_window, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        let assembly_node = store.update(cx, |store, _| {
            store
                .add_node_with_ports(
                    Node::new(
                        "solidworks_input",
                        CanvasPoint::new(100.0, 100.0),
                        NodeData::input(PathBuf::from("assembly.SLDASM")),
                    )
                    .with_fixed_size(CanvasSize::new(
                        SOLIDWORKS_NODE_WIDTH,
                        SOLIDWORKS_NODE_HEIGHT,
                    )),
                    assembly_node_ports(NodeId::new()),
                )
                .unwrap()
        });
        store.update(cx, |store, _| {
            add_bom_nodes(
                store,
                assembly_node,
                assembly_v1(),
                CanvasPoint::new(100.0 + BOM_NODE_WIDTH + BOM_HORIZONTAL_GAP, 100.0),
            )
            .unwrap();
        });
        let operation = store.update(cx, |store, _| {
            store
                .add_node_with_ports(
                    Node::new(
                        "operation",
                        CanvasPoint::new(1200.0, 600.0),
                        NodeData::Operation {
                            include_children: false,
                            label: OperationKind::Step.label().to_owned(),
                            source_paths: vec![],
                            printer_a4_a3: None,
                            printer_a2_a0: None,
                        },
                    )
                    .with_fixed_size(CanvasSize::new(
                        OPERATION_NODE_WIDTH,
                        OPERATION_NODE_HEIGHT,
                    )),
                    operation_node_ports(NodeId::new()),
                )
                .unwrap()
        });
        // Wire the operation to the Part1 child, like a drag from its purple
        // connector would.
        let (old_part1, old_part1_pos) = store.update(cx, |store, _| {
            let graph = store.graph();
            let part1 = graph
                .nodes
                .values()
                .find(|node| {
                    node.data.openable_file_path().is_some_and(|path| {
                        path.to_string_lossy().ends_with("Part1.SLDPRT")
                    })
                })
                .unwrap()
                .id;
            let source_port = graph
                .ports
                .values()
                .find(|port| port.node == part1 && port.key == OPERATION_PORT_KEY)
                .unwrap()
                .id;
            let target_port = graph
                .ports
                .values()
                .find(|port| port.node == operation && port.key == INPUT_PORT_KEY)
                .unwrap()
                .id;
            store
                .transaction(|transaction| {
                    transaction.add_edge(
                        Edge::between_ports(part1, source_port, operation, target_port)
                            .with_kind(EdgeKind::Flow),
                    )
                })
                .unwrap();
            let pos = store.graph().nodes.get(&part1).unwrap().pos;
            (part1, pos)
        });
        (assembly_node, operation, old_part1, old_part1_pos)
    });
    ui.refresh().unwrap();

    // Reload with a file that gained a component: the subtree is rebuilt.
    let assembly_v2 = {
        let mut assembly = assembly_v1();
        assembly
            .components
            .push(component("Part3", "part3@Root", false, vec![]));
        assembly
    };
    ui.update(|window, cx| {
        editor.update(cx, |this, cx| {
            this.apply_reload(assembly_node, assembly_v2, window, cx);
        });
    });
    ui.refresh().unwrap();

    let new_part1 = ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        let graph = store.graph();
        // The old subtree is gone, the operation node survives.
        assert!(!graph.nodes.contains_key(&old_part1));
        assert!(graph.nodes.contains_key(&operation));
        // The rebuilt subtree has the three old components plus Part3.
        let subtree: Vec<NodeId> = branch_lineage(graph, assembly_node)
            .into_iter()
            .filter(|id| *id != assembly_node)
            .collect();
        assert_eq!(subtree.len(), 4, "reloaded subtree has every component");
        // The reloaded Part1 sits where the old one was and carries the wire.
        let part1 = subtree
            .iter()
            .find(|id| {
                graph.nodes.get(*id).unwrap().data.openable_file_path().is_some_and(
                    |path| path.to_string_lossy().ends_with("Part1.SLDPRT"),
                )
            })
            .copied()
            .expect("reloaded Part1 node");
        assert_eq!(graph.nodes.get(&part1).unwrap().pos, old_part1_pos);
        assert!(
            graph
                .edges
                .values()
                .any(|edge| edge.source == part1 && edge.target == operation),
            "the operation wire is re-attached to the reloaded Part1"
        );
        assert!(
            !graph.edges.values().any(|edge| edge.source == old_part1),
            "the old wire is gone with the old node"
        );
        part1
    });

    // One undo step restores the previous children and their wire.
    ui.dispatch_keystroke(
        window_handle,
        gpui_kit::Keystroke::parse("ctrl-z").unwrap(),
    );
    ui.refresh().unwrap();
    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        let graph = store.graph();
        assert!(
            graph.nodes.contains_key(&old_part1),
            "undo restores the old subtree"
        );
        assert!(
            !graph.nodes.contains_key(&new_part1),
            "undo removes the reloaded nodes"
        );
        assert!(
            graph
                .edges
                .values()
                .any(|edge| edge.source == old_part1 && edge.target == operation),
            "undo restores the old wire"
        );
    });
}

/// Reloading keeps the group frames: the rebuilt children land inside the
/// frames that encompassed the old ones, and membership and titles are
/// re-derived geometrically.
#[gpui_kit::test]
fn apply_reload_keeps_group_frames_and_memberships(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    let assembly_v1 = || sw_file_direct_acces::Assembly {
        name: "Root".to_owned(),
        configuration: "Default".to_owned(),
        configurations: vec!["Default".to_owned()],
        properties: CustomProperties::new(),
        components: vec![
            component("Part1", "part1@Root", false, vec![]),
            component(
                "Sub",
                "sub@Root",
                true,
                vec![component("Part2", "part2@Sub/sub@Root", false, vec![])],
            ),
        ],
    };

    let (assembly_node, frame, old_children) = ui.update(|_window, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        let assembly_node = store.update(cx, |store, _| {
            store
                .add_node_with_ports(
                    Node::new(
                        "solidworks_input",
                        CanvasPoint::new(100.0, 100.0),
                        NodeData::input(PathBuf::from("assembly.SLDASM")),
                    )
                    .with_fixed_size(CanvasSize::new(
                        SOLIDWORKS_NODE_WIDTH,
                        SOLIDWORKS_NODE_HEIGHT,
                    )),
                    assembly_node_ports(NodeId::new()),
                )
                .unwrap()
        });
        store.update(cx, |store, _| {
            add_bom_nodes(
                store,
                assembly_node,
                assembly_v1(),
                CanvasPoint::new(100.0 + BOM_NODE_WIDTH + BOM_HORIZONTAL_GAP, 100.0),
            )
            .unwrap();
        });
        // A group frame encompassing the whole BOM cluster.
        let frame = store.update(cx, |store, _| {
            store
                .add_node_with_ports(
                    Node::container_frame(
                        "group",
                        CanvasRect::new(
                            CanvasPoint::new(370.0, 80.0),
                            CanvasSize::new(900.0, 500.0),
                        ),
                        NodeData::Group {
                            label: group_title(0),
                            source_paths: vec![],
                        },
                    ),
                    workflow_ports(NodeId::new()),
                )
                .unwrap()
        });
        let old_children = store.update(cx, |store, _| {
            sync_group_memberships(store);
            branch_lineage(store.graph(), assembly_node)
                .into_iter()
                .filter(|id| *id != assembly_node)
                .collect::<Vec<_>>()
        });
        (assembly_node, frame, old_children)
    });
    ui.refresh().unwrap();

    // The frame gathered the three children before the reload.
    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        let graph = store.graph();
        for id in &old_children {
            assert_eq!(
                graph.nodes.get(id).unwrap().container,
                Some(frame),
                "child {id:?} joined the frame before the reload"
            );
        }
        match &graph.nodes.get(&frame).unwrap().data {
            NodeData::Group { label, .. } => assert_eq!(label, "Groupe de 3 fichiers"),
            _ => panic!("frame data changed kind"),
        }
    });

    // Reload with a file that gained a component.
    let assembly_v2 = {
        let mut assembly = assembly_v1();
        assembly
            .components
            .push(component("Part3", "part3@Root", false, vec![]));
        assembly
    };
    ui.update(|window, cx| {
        editor.update(cx, |this, cx| {
            this.apply_reload(assembly_node, assembly_v2, window, cx);
        });
    });
    ui.refresh().unwrap();

    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        let graph = store.graph();
        // The frame survives, the old children are gone.
        assert!(graph.nodes.contains_key(&frame));
        for id in &old_children {
            assert!(!graph.nodes.contains_key(id));
        }
        // Every rebuilt child — including the new Part3 — is back inside the
        // frame, and the title follows the member count.
        let subtree: Vec<NodeId> = branch_lineage(graph, assembly_node)
            .into_iter()
            .filter(|id| *id != assembly_node)
            .collect();
        assert_eq!(subtree.len(), 4);
        for id in &subtree {
            assert_eq!(
                graph.nodes.get(id).unwrap().container,
                Some(frame),
                "reloaded child {id:?} rejoined the frame"
            );
        }
        match &graph.nodes.get(&frame).unwrap().data {
            NodeData::Group { label, .. } => assert_eq!(label, "Groupe de 4 fichiers"),
            _ => panic!("frame data changed kind"),
        }
    });
}

/// Reloading a sub-assembly directly keeps the global layout invariant: the
/// BomComponent parent stays centered on its direct children, so reloading
/// unchanged content moves nothing. The reload used to top-align the new
/// children on the parent's y, making the whole subtree jump down by half
/// its span and leaving the parent top-aligned instead of centered.
#[gpui_kit::test]
fn apply_reload_on_subassembly_keeps_the_parent_centered(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();

    // Root -> [Part1, Sub -> [Sub1, Sub2]].
    let root_assembly = || {
        assembly(
            "Root",
            vec![
                component("Part1", "part1@Root", false, vec![]),
                component(
                    "Sub",
                    "sub@Root",
                    true,
                    vec![
                        component("Sub1", "sub1@Sub", false, vec![]),
                        component("Sub2", "sub2@Sub", false, vec![]),
                    ],
                ),
            ],
        )
    };
    let sub_assembly = |extra: bool| {
        let mut children = vec![
            component("Sub1", "sub1@Sub", false, vec![]),
            component("Sub2", "sub2@Sub", false, vec![]),
        ];
        if extra {
            children.push(component("Sub3", "sub3@Sub", false, vec![]));
        }
        assembly("Sub", children)
    };

    let (sub_node, before) = ui.update(|_window, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        let root_node = store.update(cx, |store, _| {
            store
                .add_node_with_ports(
                    Node::new(
                        "solidworks_input",
                        CanvasPoint::new(100.0, 100.0),
                        NodeData::input(PathBuf::from("root.SLDASM")),
                    )
                    .with_fixed_size(CanvasSize::new(
                        SOLIDWORKS_NODE_WIDTH,
                        SOLIDWORKS_NODE_HEIGHT,
                    )),
                    assembly_node_ports(NodeId::new()),
                )
                .unwrap()
        });
        store.update(cx, |store, _| {
            add_bom_nodes(
                store,
                root_node,
                root_assembly(),
                CanvasPoint::new(100.0 + BOM_NODE_WIDTH + BOM_HORIZONTAL_GAP, 100.0),
            )
            .unwrap();
        });
        store.update(cx, |store, _| {
            let graph = store.graph();
            let mut positions = HashMap::new();
            let mut sub_node = None;
            for node in graph.nodes.values() {
                if let NodeData::BomComponent { name, .. } = &node.data {
                    positions.insert(name.clone(), node.pos);
                    if name == "Sub" {
                        sub_node = Some(node.id);
                    }
                }
            }
            (sub_node.expect("Sub node"), positions)
        })
    });
    ui.refresh().unwrap();

    // Reload the sub-assembly directly with unchanged content: nothing moves.
    ui.update(|window, cx| {
        editor.update(cx, |this, cx| {
            this.apply_reload(sub_node, sub_assembly(false), window, cx);
        });
    });
    ui.refresh().unwrap();

    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        let graph = store.graph();
        for node in graph.nodes.values() {
            if let NodeData::BomComponent { name, .. } = &node.data {
                assert_eq!(
                    node.pos, before[name.as_str()],
                    "node {name} moved on an unchanged reload"
                );
            }
        }
    });

    // Reload with a gained child: the children move, but the parent stays
    // centered on its direct children like the global layout does.
    ui.update(|window, cx| {
        editor.update(cx, |this, cx| {
            this.apply_reload(sub_node, sub_assembly(true), window, cx);
        });
    });
    ui.refresh().unwrap();

    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        let graph = store.graph();
        let sub_pos = graph.nodes.get(&sub_node).unwrap().pos;
        assert_eq!(sub_pos, before["Sub"], "the reloaded parent itself never moves");
        let children_y: Vec<f32> = graph
            .nodes
            .values()
            .filter(|node| node.branch_parent == Some(sub_node))
            .map(|node| node.pos.y)
            .collect();
        assert_eq!(children_y.len(), 3, "the gained child is there");
        let min_y = children_y.iter().copied().fold(f32::INFINITY, f32::min);
        let max_y = children_y
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        assert_eq!(
            sub_pos.y,
            (min_y + max_y) / 2.0,
            "the parent stays centered on its direct children"
        );
        // Part1, outside the reloaded subtree, is untouched.
        let part1 = graph
            .nodes
            .values()
            .find(|node| matches!(&node.data, NodeData::BomComponent { name, .. } if name == "Part1"))
            .unwrap();
        assert_eq!(part1.pos, before["Part1"]);
    });
}

/// A plan node source offers no DXF entry in the operation menu; other
/// sources keep their entries untouched.
#[test]
fn plan_source_menu_drops_the_dxf_entry() {
    let drawing_entries: Vec<(OperationKind, &'static str)> = SolidWorksFileKind::Drawing
        .operations()
        .iter()
        .map(|kind| (*kind, kind.label()))
        .collect();
    let mut entries = drawing_entries.clone();
    drop_plan_dxf_entry(&mut entries, true);
    assert!(!entries.iter().any(|(kind, _)| *kind == OperationKind::Dxf));
    assert!(entries.iter().any(|(kind, _)| *kind == OperationKind::Pdf));
    assert!(
        entries
            .iter()
            .any(|(kind, _)| *kind == OperationKind::Print)
    );
    let mut entries = drawing_entries;
    drop_plan_dxf_entry(&mut entries, false);
    assert!(entries.iter().any(|(kind, _)| *kind == OperationKind::Dxf));
}

/// A plan card keeps its left hierarchy dot (where the parent wire lands)
/// and its purple operations connector, but paints no dot on its right
/// side: a plan cannot have children.
#[gpui_kit::test]
fn plan_node_paints_no_right_side_dot(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    let plan = store
        .add_node_with_ports(
            Node::new(
                "plan",
                CanvasPoint::new(100.0, 100.0),
                NodeData::Plan {
                    path: PathBuf::from("piece.SLDDRW"),
                },
            )
            .with_fixed_size(CanvasSize::new(SOLIDWORKS_NODE_WIDTH, SOLIDWORKS_NODE_HEIGHT)),
            file_node_ports(NodeId::new()),
        )
        .unwrap();

    let store = cx.new(|_| store);
    let rects = Rc::new(RefCell::new(HashMap::new()));
    let captured_rects = rects.clone();
    let renderer = jellyflow_gpui_kit::node_renderer_mut(move |store, ctx, window, cx| {
        captured_rects
            .borrow_mut()
            .insert(ctx.item.id, ctx.item.screen_rect());
        create_node_renderer(None)(store, ctx, window, cx)
    });
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(1200.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new("plan-dots", store.clone(), renderer, cx)
                .with_appearance(canvas_appearance())
        },
    );
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();
    let rects = rects.borrow().clone();

    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        let quads = window.painted_quads();
        // A small painted dot of `color` inside the given rect; `side` -1
        // restricts to the left edge, 1 to the right edge, 0 to anywhere.
        let dot_near = |x: f32, y: f32, w: f32, h: f32, color: gpui::Hsla, side: i32| {
            quads.iter().any(|quad| {
                let bounds = painted_quad_bounds(quad, scale);
                let center = bounds_center(&bounds);
                bounds.size.width >= 5.0
                    && bounds.size.width <= 16.0
                    && bounds.size.height >= 5.0
                    && bounds.size.height <= 16.0
                    && center.0 >= x - 2.0
                    && center.0 <= x + w + 2.0
                    && center.1 >= y - 2.0
                    && center.1 <= y + h + 2.0
                    && match side {
                        -1 => center.0 <= x + 20.0,
                        1 => center.0 >= x + w - 20.0,
                        _ => true,
                    }
                    && quad.background.as_solid() == Some(color)
            })
        };
        let yellow: gpui::Hsla = gpui_kit::rgb(0xF2C94C).into();
        let purple: gpui::Hsla = gpui_kit::rgb(0xB07AFF).into();
        let rect = rects.get(&plan).copied().expect("plan rect captured");
        let (x, y, w, h) = (
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        );
        assert!(
            dot_near(x, y, w, h, yellow, -1),
            "left hierarchy dot missing on the plan card"
        );
        assert!(
            !dot_near(x, y, w, h, yellow, 1),
            "no yellow dot on the right side of a plan card"
        );
        assert!(
            dot_near(x, y, w, h, purple, 1),
            "purple operations connector missing on the plan card"
        );
    });
}

/// A part card keeps its left hierarchy dot (where the parent wire lands)
/// and its purple operations connector, but paints no dot on its right
/// side: a part cannot have children. Assemblies keep both dots (covered by
/// file_node_keeps_hierarchy_dots_without_in_out_ports).
#[gpui_kit::test]
fn part_node_paints_no_right_side_dot(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    let part = store
        .add_node_with_ports(
            Node::new(
                "bom",
                CanvasPoint::new(100.0, 100.0),
                NodeData::BomComponent {
                    name: "Piece1".to_owned(),
                    path: "piece1@Root".to_owned(),
                    file_path: Some(r"G:\SW\Piece1.SLDPRT".to_owned()),
                    is_assembly: false,
                    suppressed: false,
                    hidden: false,
                    quantity: 1,
                    properties: CustomProperties::new(),
                    sheet_metal: Default::default(),
                },
            )
            .with_fixed_size(CanvasSize::new(BOM_NODE_WIDTH, BOM_NODE_HEIGHT)),
            file_node_ports(NodeId::new()),
        )
        .unwrap();

    let store = cx.new(|_| store);
    let rects = Rc::new(RefCell::new(HashMap::new()));
    let captured_rects = rects.clone();
    let renderer = jellyflow_gpui_kit::node_renderer_mut(move |store, ctx, window, cx| {
        captured_rects
            .borrow_mut()
            .insert(ctx.item.id, ctx.item.screen_rect());
        create_node_renderer(None)(store, ctx, window, cx)
    });
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(1200.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new("part-dots", store.clone(), renderer, cx)
                .with_appearance(canvas_appearance())
        },
    );
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();
    let rects = rects.borrow().clone();

    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        let quads = window.painted_quads();
        // Same dot probe as the plan card test: a small painted dot of
        // `color` inside the given rect; `side` -1 restricts to the left
        // edge, 1 to the right edge.
        let dot_near = |x: f32, y: f32, w: f32, h: f32, color: gpui::Hsla, side: i32| {
            quads.iter().any(|quad| {
                let bounds = painted_quad_bounds(quad, scale);
                let center = bounds_center(&bounds);
                bounds.size.width >= 5.0
                    && bounds.size.width <= 16.0
                    && bounds.size.height >= 5.0
                    && bounds.size.height <= 16.0
                    && center.0 >= x - 2.0
                    && center.0 <= x + w + 2.0
                    && center.1 >= y - 2.0
                    && center.1 <= y + h + 2.0
                    && match side {
                        -1 => center.0 <= x + 20.0,
                        1 => center.0 >= x + w - 20.0,
                        _ => true,
                    }
                    && quad.background.as_solid() == Some(color)
            })
        };
        let blue: gpui::Hsla = gpui_kit::rgb(0x42C6F8).into();
        let purple: gpui::Hsla = gpui_kit::rgb(0xB07AFF).into();
        let rect = rects.get(&part).copied().expect("part rect captured");
        let (x, y, w, h) = (
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        );
        assert!(
            dot_near(x, y, w, h, blue, -1),
            "left hierarchy dot missing on the part card"
        );
        assert!(
            !dot_near(x, y, w, h, blue, 1),
            "no blue dot on the right side of a part card"
        );
        assert!(
            dot_near(x, y, w, h, purple, 1),
            "purple operations connector missing on the part card"
        );
    });
}

/// Plans operation nodes are taller than the standard operation nodes: their
/// green junction dot is painted at mid-height and must clear the title band.
/// Print operation nodes are taller still: their card carries two printer
/// combobox rows below the Process row.
#[test]
fn plans_operation_nodes_are_taller() {
    assert!(operation_node_height(OperationKind::Plans) > OPERATION_NODE_HEIGHT);
    assert!(
        operation_node_height(OperationKind::Print) > operation_node_height(OperationKind::Plans)
    );
    for kind in [
        OperationKind::Step,
        OperationKind::Dxf,
        OperationKind::Pdf,
        OperationKind::DxfCreation,
        OperationKind::FlatListCreation,
        OperationKind::MissingPlans,
    ] {
        assert_eq!(operation_node_height(kind), OPERATION_NODE_HEIGHT);
    }
}

/// On a Plans operation node created at its (taller) height, the yellow
/// junction dot is painted fully below the title band.
#[gpui_kit::test]
fn plans_operation_node_junction_dot_clears_the_title_band(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let mut store = CanvasStore::new(Graph::new());
    let plans = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(100.0, 100.0),
                NodeData::Operation {
                    include_children: false,
                    label: OperationKind::Plans.label().to_owned(),
                    source_paths: vec![PathBuf::from("piece.SLDPRT")],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(
                OPERATION_NODE_WIDTH,
                operation_node_height(OperationKind::Plans),
            )),
            operation_ports_for_kind(NodeId::new(), OperationKind::Plans),
        )
        .unwrap();

    let store = cx.new(|_| store);
    let rects = Rc::new(RefCell::new(HashMap::new()));
    let captured_rects = rects.clone();
    let renderer = jellyflow_gpui_kit::node_renderer_mut(move |store, ctx, window, cx| {
        captured_rects
            .borrow_mut()
            .insert(ctx.item.id, ctx.item.screen_rect());
        create_node_renderer(None)(store, ctx, window, cx)
    });
    let window = cx.open_window(
        gpui_kit::size(gpui_kit::px(1200.0), gpui_kit::px(700.0)),
        move |_, cx| {
            jellyflow_gpui_kit::FlowCanvas::new("plans-height", store.clone(), renderer, cx)
                .with_appearance(canvas_appearance())
        },
    );
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();
    let rects = rects.borrow().clone();

    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        let quads = window.painted_quads();
        let rect = rects.get(&plans).copied().expect("plans rect captured");
        // The title band: the purple header quad near the top of the card.
        let band_bottom = quads
            .iter()
            .filter_map(|quad| {
                let bounds = painted_quad_bounds(quad, scale);
                (quad.background.as_solid() == Some(gpui_kit::rgb(0x58347E).into())
                    && bounds.origin.x >= rect.origin.x
                    && bounds.origin.y >= rect.origin.y
                    && bounds.origin.y < rect.origin.y + 40.0
                    && bounds.size.width > rect.size.width - 20.0
                    && bounds.size.height > 8.0
                    && bounds.size.height < 40.0)
                    .then_some(bounds.origin.y + bounds.size.height)
            })
            .next()
            .expect("title band painted");
        // The yellow junction dot on the right side of the card.
        let dot = quads
            .iter()
            .filter_map(|quad| {
                let bounds = painted_quad_bounds(quad, scale);
                let center = bounds_center(&bounds);
                (quad.background.as_solid() == Some(gpui_kit::rgb(0xF2C94C).into())
                    && bounds.size.width >= 5.0
                    && bounds.size.width <= 16.0
                    && bounds.size.height >= 5.0
                    && bounds.size.height <= 16.0
                    && center.0 >= rect.origin.x + rect.size.width - 20.0
                    && center.1 >= rect.origin.y
                    && center.1 <= rect.origin.y + rect.size.height)
                    .then_some(bounds)
            })
            .next()
            .expect("yellow junction dot painted");
        assert!(
            dot.origin.y > band_bottom + 4.0,
            "junction dot top {} must clear the title band bottom {band_bottom}",
            dot.origin.y
        );
    });
}

/// A BOM part node with a reference and designation.
fn part_node(reference: &str, designation: &str, quantity: u32) -> NodeData {
    let mut properties = CustomProperties::new();
    properties.insert("Référence".to_owned(), Some(reference.to_owned()));
    properties.insert("Description".to_owned(), Some(designation.to_owned()));
    NodeData::BomComponent {
        name: reference.to_owned(),
        path: format!("{reference}@Root"),
        file_path: Some(format!(r"G:\SW\{reference}.SLDPRT")),
        is_assembly: false,
        suppressed: false,
        hidden: false,
        quantity,
        properties,
        sheet_metal: Default::default(),
    }
}

#[test]
fn flat_part_rows_include_parts_and_assemblies() {
    let mut store = CanvasStore::new(Graph::new());
    // The main assembly input node counts once.
    let mut main_properties = CustomProperties::new();
    main_properties.insert("Référence".to_owned(), Some("REF-000".to_owned()));
    main_properties.insert("Description".to_owned(), Some("Assemblage principal".to_owned()));
    store
        .add_node(Node::new(
            "solidworks_input",
            CanvasPoint::new(0.0, 0.0),
            NodeData::SolidWorksInput {
                path: PathBuf::from(r"G:\SW\root.SLDASM"),
                file_kind: SolidWorksFileKind::Assembly,
                properties: main_properties,
                sheet_metal: Default::default(),
            },
        ))
        .unwrap();
    // The same part reference in two "assemblies": quantities must sum.
    store
        .add_node(Node::new(
            "bom_component",
            CanvasPoint::new(0.0, 0.0),
            part_node("REF-001", "Support", 2),
        ))
        .unwrap();
    store
        .add_node(Node::new(
            "bom_component",
            CanvasPoint::new(0.0, 0.0),
            part_node("REF-001", "Support", 3),
        ))
        .unwrap();
    store
        .add_node(Node::new(
            "bom_component",
            CanvasPoint::new(0.0, 0.0),
            part_node("REF-002", "Equerre", 1),
        ))
        .unwrap();
    store
        .add_node(Node::new(
            "bom_component",
            CanvasPoint::new(0.0, 0.0),
            part_node("REF-003", "Axe", 7),
        ))
        .unwrap();
    // A sub-assembly is listed too, with its own quantity.
    let mut sub = part_node("REF-004", "Sous-ensemble", 4);
    if let NodeData::BomComponent { is_assembly, .. } = &mut sub {
        *is_assembly = true;
    }
    store
        .add_node(Node::new("bom_component", CanvasPoint::new(0.0, 0.0), sub))
        .unwrap();

    // Parts, sub-assemblies and the main assembly are all listed, one row
    // per reference, quantities summed.
    let rows = collect_flat_part_rows_from(store.graph().nodes.values());
    assert_eq!(
        rows,
        vec![
            FlatPartRow {
                reference: "REF-000".to_owned(),
                designation: "Assemblage principal".to_owned(),
                quantity: 1,
            },
            FlatPartRow {
                reference: "REF-001".to_owned(),
                designation: "Support".to_owned(),
                quantity: 5,
            },
            FlatPartRow {
                reference: "REF-002".to_owned(),
                designation: "Equerre".to_owned(),
                quantity: 1,
            },
            FlatPartRow {
                reference: "REF-003".to_owned(),
                designation: "Axe".to_owned(),
                quantity: 7,
            },
            FlatPartRow {
                reference: "REF-004".to_owned(),
                designation: "Sous-ensemble".to_owned(),
                quantity: 4,
            },
        ]
    );
}

#[test]
fn flat_parts_excel_file_is_written() {
    let rows = vec![
        FlatPartRow {
            reference: "REF-001".to_owned(),
            designation: "Support".to_owned(),
            quantity: 5,
        },
        FlatPartRow {
            reference: "REF-002".to_owned(),
            designation: "Equerre".to_owned(),
            quantity: 1,
        },
    ];
    let path = std::env::temp_dir().join(format!("sw_flow_flatlist_{}.xlsx", std::process::id()));
    write_flat_parts_excel(&rows, &path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).ok();
    // A real xlsx is a zip archive with substantial content.
    assert_eq!(&bytes[0..2], b"PK", "xlsx is a zip archive");
    assert!(bytes.len() > 500, "workbook has content ({} bytes)", bytes.len());
}

#[test]
fn missing_plan_candidates_cover_parts_and_assemblies_only() {
    let mut store = CanvasStore::new(Graph::new());
    // A part input and an assembly input are candidates.
    store
        .add_node(Node::new(
            "solidworks_input",
            CanvasPoint::new(0.0, 0.0),
            NodeData::input(PathBuf::from(r"G:\SW\Piece.SLDPRT")),
        ))
        .unwrap();
    store
        .add_node(Node::new(
            "solidworks_input",
            CanvasPoint::new(0.0, 100.0),
            NodeData::input(PathBuf::from(r"G:\SW\Root.SLDASM")),
        ))
        .unwrap();
    // A drawing input is a plan itself, never a candidate.
    store
        .add_node(Node::new(
            "solidworks_input",
            CanvasPoint::new(0.0, 200.0),
            NodeData::input(PathBuf::from(r"G:\SW\Root.SLDDRW")),
        ))
        .unwrap();
    // BOM components with a resolved file path are candidates, parts and
    // sub-assemblies alike.
    store
        .add_node(Node::new(
            "bom_component",
            CanvasPoint::new(300.0, 0.0),
            part_node("REF-001", "Support", 1),
        ))
        .unwrap();
    let mut sub = part_node("REF-002", "Sous-ensemble", 1);
    if let NodeData::BomComponent {
        is_assembly,
        file_path,
        ..
    } = &mut sub
    {
        *is_assembly = true;
        *file_path = Some(r"G:\SW\Sub.SLDASM".to_owned());
    }
    store
        .add_node(Node::new(
            "bom_component",
            CanvasPoint::new(300.0, 100.0),
            sub,
        ))
        .unwrap();
    // An unresolved component (no file path) cannot be checked on disk.
    let mut virtual_component = part_node("REF-003", "Virtuel", 1);
    if let NodeData::BomComponent { file_path, .. } = &mut virtual_component {
        *file_path = None;
    }
    store
        .add_node(Node::new(
            "bom_component",
            CanvasPoint::new(300.0, 200.0),
            virtual_component,
        ))
        .unwrap();
    // Plan, operation and group nodes are never candidates.
    store
        .add_node(Node::new(
            "plan",
            CanvasPoint::new(600.0, 0.0),
            NodeData::Plan {
                path: PathBuf::from(r"G:\SW\Root.SLDDRW"),
            },
        ))
        .unwrap();
    store
        .add_node(Node::new(
            "operation",
            CanvasPoint::new(600.0, 100.0),
            NodeData::Operation {
                include_children: false,
                label: OperationKind::Plans.label().to_owned(),
                source_paths: vec![],
                printer_a4_a3: None,
                printer_a2_a0: None,
            },
        ))
        .unwrap();
    store
        .add_node(Node::container_frame(
            "group",
            CanvasRect::new(CanvasPoint::new(0.0, 400.0), CanvasSize::new(900.0, 600.0)),
            NodeData::Group {
                label: group_title(0),
                source_paths: vec![],
            },
        ))
        .unwrap();
    // A second node carrying the same file path yields a single row.
    store
        .add_node(Node::new(
            "bom_component",
            CanvasPoint::new(300.0, 300.0),
            part_node("REF-001", "Support", 2),
        ))
        .unwrap();

    let rows = collect_missing_plan_candidates_from(store.graph().nodes.values());
    // Sorted by reference; the input nodes have no properties, so their
    // reference falls back to the file stem.
    let files: Vec<&str> = rows.iter().map(|row| row.file.as_str()).collect();
    assert_eq!(
        files,
        vec![
            r"G:\SW\Piece.SLDPRT",
            r"G:\SW\REF-001.SLDPRT",
            r"G:\SW\Sub.SLDASM",
            r"G:\SW\Root.SLDASM",
        ]
    );
    assert_eq!(rows[0].reference, "Piece");
    let support = rows
        .iter()
        .find(|row| row.reference == "REF-001")
        .unwrap();
    assert_eq!(support.designation, "Support");
}

#[test]
fn missing_plan_rows_keep_only_files_without_a_plan() {
    let candidates = vec![
        MissingPlanRow {
            reference: "REF-001".to_owned(),
            designation: "Support".to_owned(),
            file: r"G:\SW\A_AvecPlan.SLDPRT".to_owned(),
        },
        MissingPlanRow {
            reference: "REF-002".to_owned(),
            designation: "Equerre".to_owned(),
            file: r"G:\SW\B_SansPlan.SLDPRT".to_owned(),
        },
    ];
    // The predicate answers whether a plan exists next to the file.
    let rows = missing_plan_rows(candidates, |path| {
        path.to_string_lossy().contains("AvecPlan")
    });
    assert_eq!(
        rows,
        vec![MissingPlanRow {
            reference: "REF-002".to_owned(),
            designation: "Equerre".to_owned(),
            file: r"G:\SW\B_SansPlan.SLDPRT".to_owned(),
        }]
    );
}

#[test]
fn missing_plans_excel_file_is_written() {
    let rows = vec![
        MissingPlanRow {
            reference: "REF-001".to_owned(),
            designation: "Support".to_owned(),
            file: r"G:\SW\Support.SLDPRT".to_owned(),
        },
        MissingPlanRow {
            reference: "REF-002".to_owned(),
            designation: "Equerre".to_owned(),
            file: r"G:\SW\Equerre.SLDASM".to_owned(),
        },
    ];
    let path = std::env::temp_dir().join(format!(
        "sw_flow_missing_plans_{}.xlsx",
        std::process::id()
    ));
    write_missing_plans_excel(&rows, &path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).ok();
    // A real xlsx is a zip archive with substantial content.
    assert_eq!(&bytes[0..2], b"PK", "xlsx is a zip archive");
    assert!(bytes.len() > 500, "workbook has content ({} bytes)", bytes.len());
}

/// The missing-plans operation hangs off the Plans node's orange connector:
/// its document scope is resolved by walking up past the Plans operation to
/// the searched file node, then taking that node's whole scope.
#[test]
fn operation_document_scope_walks_past_operation_nodes() {
    let mut store = CanvasStore::new(Graph::new());
    // Assembly A with a BOM child P.
    let a = store
        .add_node_with_ports(
            Node::new(
                "solidworks_input",
                CanvasPoint::new(0.0, 0.0),
                NodeData::input(PathBuf::from(r"G:\SW\Root.SLDASM")),
            )
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
            assembly_node_ports(NodeId::new()),
        )
        .unwrap();
    let p = store
        .add_node(
            Node::new(
                "bom_component",
                CanvasPoint::new(300.0, 0.0),
                part_node("P", "Part", 1),
            )
            .with_branch_parent(a, 0)
            .with_fixed_size(CanvasSize::new(BOM_NODE_WIDTH, BOM_NODE_HEIGHT)),
        )
        .unwrap();
    // A Plans operation wired from A's purple port.
    let plans = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(600.0, 0.0),
                NodeData::Operation {
                    include_children: false,
                    label: OperationKind::Plans.label().to_owned(),
                    source_paths: vec![PathBuf::from(r"G:\SW\Root.SLDASM")],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(
                OPERATION_NODE_WIDTH,
                operation_node_height(OperationKind::Plans),
            )),
            operation_ports_for_kind(NodeId::new(), OperationKind::Plans),
        )
        .unwrap();
    // The missing-plans operation wired from the Plans node's orange port.
    let missing = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(900.0, 0.0),
                NodeData::Operation {
                    include_children: true,
                    label: OperationKind::MissingPlans.label().to_owned(),
                    source_paths: vec![],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
            operation_ports_for_kind(NodeId::new(), OperationKind::MissingPlans),
        )
        .unwrap();
    let add_wire = |store: &mut CanvasStore, from: NodeId, from_key: &str, to: NodeId| {
        let source_port = store
            .graph()
            .ports
            .values()
            .find(|port| port.node == from && port.key == from_key)
            .unwrap()
            .id;
        let target_port = store
            .graph()
            .ports
            .values()
            .find(|port| port.node == to && port.key == INPUT_PORT_KEY)
            .unwrap()
            .id;
        store
            .transaction(|transaction| {
                transaction.add_edge(
                    Edge::between_ports(from, source_port, to, target_port)
                        .with_kind(EdgeKind::Flow),
                )
            })
            .unwrap();
    };
    add_wire(&mut store, a, OPERATION_PORT_KEY, plans);
    add_wire(&mut store, plans, OPERATION_ORANGE_PORT_KEY, missing);

    // Both operation nodes resolve to the assembly's whole scope.
    assert_eq!(operation_document_scope(store.graph(), plans), vec![a, p]);
    assert_eq!(operation_document_scope(store.graph(), missing), vec![a, p]);
    // A node with no incoming wire has no document scope.
    assert!(operation_document_scope(store.graph(), p).is_empty());
}

/// Add an operation node wired from `source`'s purple operations port.
fn wired_operation(store: &mut CanvasStore, source: NodeId, label: &str) -> NodeId {
    let operation = store
        .add_node_with_ports(
            Node::new(
                "operation",
                CanvasPoint::new(900.0, 100.0),
                NodeData::Operation {
                    include_children: false,
                    label: label.to_owned(),
                    source_paths: vec![],
                    printer_a4_a3: None,
                    printer_a2_a0: None,
                },
            )
            .with_fixed_size(CanvasSize::new(OPERATION_NODE_WIDTH, OPERATION_NODE_HEIGHT)),
            operation_node_ports(NodeId::new()),
        )
        .unwrap();
    let source_port = store
        .graph()
        .ports
        .values()
        .find(|port| port.node == source && port.key == OPERATION_PORT_KEY)
        .unwrap()
        .id;
    let target_port = store
        .graph()
        .ports
        .values()
        .find(|port| port.node == operation && port.key == INPUT_PORT_KEY)
        .unwrap()
        .id;
    store
        .transaction(|transaction| {
            transaction.add_edge(
                Edge::between_ports(source, source_port, operation, target_port)
                    .with_kind(EdgeKind::Flow),
            )
        })
        .unwrap();
    operation
}

#[test]
fn sheet_metal_quantity_rows_sum_quantities_per_unique_part() {
    let mut store = CanvasStore::new(Graph::new());
    let assembly_node = store
        .add_node_with_ports(
            Node::new(
                "solidworks_input",
                CanvasPoint::new(100.0, 100.0),
                NodeData::input(PathBuf::from("root.SLDASM")),
            )
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    let bom = |name: &str,
               file_path: &str,
               quantity: u32,
               reference: &str,
               is_assembly: bool,
               is_sheet_metal: bool| {
        let mut properties = CustomProperties::new();
        properties.insert("Référence".to_owned(), Some(reference.to_owned()));
        properties.insert(
            "Description".to_owned(),
            Some(format!("Designation {reference}")),
        );
        NodeData::BomComponent {
            name: name.to_owned(),
            path: format!("{name}@Root"),
            file_path: Some(file_path.to_owned()),
            is_assembly,
            suppressed: false,
            hidden: false,
            quantity,
            properties,
            sheet_metal: sw_file_direct_acces::SheetMetalInfo {
                is_sheet_metal,
                thickness: Some(2.0),
                bends: Some(1),
                flat_bounds: None,
            },
        }
    };
    // Two occurrences of the same tôle file, a second tôle, a plain part
    // and a sheet-metal sub-assembly (excluded: only parts are exported).
    for (index, data) in [
        bom("toleA", r"G:\SW\toleA.SLDPRT", 3, "REF-A", false, true),
        bom("toleA bis", r"G:\SW\toleA.SLDPRT", 2, "REF-A", false, true),
        bom("toleB", r"G:\SW\toleB.SLDPRT", 4, "REF-B", false, true),
        bom("bolt", r"G:\SW\bolt.SLDPRT", 10, "REF-C", false, false),
        bom("sub", r"G:\SW\sub.SLDASM", 1, "REF-D", true, true),
    ]
    .into_iter()
    .enumerate()
    {
        store
            .add_node(
                Node::new(
                    "bom_component",
                    CanvasPoint::new(500.0, 100.0 + index as f32 * 120.0),
                    data,
                )
                .with_branch_parent(assembly_node, index as i64)
                .with_fixed_size(CanvasSize::new(BOM_NODE_WIDTH, BOM_NODE_HEIGHT)),
            )
            .unwrap();
    }
    let operation = wired_operation(
        &mut store,
        assembly_node,
        OperationKind::DxfCreation.label(),
    );

    // The export set is unchanged: one path per unique tôle file (sorted
    // here because sibling traversal order is not guaranteed).
    let mut paths = sheet_metal_paths_under(store.graph(), operation);
    paths.sort();
    assert_eq!(
        paths,
        vec![
            r"G:\SW\toleA.SLDPRT".to_owned(),
            r"G:\SW\toleB.SLDPRT".to_owned()
        ]
    );
    // The recap sums the quantities of every occurrence of each file and
    // excludes plain parts and sub-assemblies.
    assert_eq!(
        sheet_metal_quantity_rows_under(store.graph(), operation),
        vec![
            DxfQuantityRow {
                reference: "REF-A".to_owned(),
                designation: "Designation REF-A".to_owned(),
                quantity: 5,
                file: r"G:\SW\toleA.SLDPRT".to_owned(),
            },
            DxfQuantityRow {
                reference: "REF-B".to_owned(),
                designation: "Designation REF-B".to_owned(),
                quantity: 4,
                file: r"G:\SW\toleB.SLDPRT".to_owned(),
            },
        ]
    );
}

#[test]
fn sheet_metal_quantity_rows_cover_a_lone_part_source() {
    let mut store = CanvasStore::new(Graph::new());
    // A sheet-metal part input wired directly as the operation's source:
    // the export yields its own flat pattern, the recap one row of quantity
    // one, with the reference falling back to the file stem.
    let part = store
        .add_node_with_ports(
            Node::new(
                "solidworks_input",
                CanvasPoint::new(100.0, 100.0),
                NodeData::SolidWorksInput {
                    path: PathBuf::from(r"G:\SW\seule.SLDPRT"),
                    file_kind: SolidWorksFileKind::Part,
                    properties: CustomProperties::new(),
                    sheet_metal: sw_file_direct_acces::SheetMetalInfo {
                        is_sheet_metal: true,
                        thickness: Some(1.0),
                        bends: Some(1),
                        flat_bounds: None,
                    },
                },
            )
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
            file_node_ports(NodeId::new()),
        )
        .unwrap();
    let operation = wired_operation(&mut store, part, OperationKind::DxfCreation.label());

    assert_eq!(
        sheet_metal_quantity_rows_under(store.graph(), operation),
        vec![DxfQuantityRow {
            reference: "seule".to_owned(),
            designation: "Description non renseignée".to_owned(),
            quantity: 1,
            file: r"G:\SW\seule.SLDPRT".to_owned(),
        }]
    );
}

#[test]
fn exported_quantity_rows_drop_failed_parts() {
    let row_a = DxfQuantityRow {
        reference: "REF-A".to_owned(),
        designation: "Support".to_owned(),
        quantity: 5,
        file: r"G:\SW\toleA.SLDPRT".to_owned(),
    };
    let row_b = DxfQuantityRow {
        reference: "REF-B".to_owned(),
        designation: "Equerre".to_owned(),
        quantity: 4,
        file: r"G:\SW\toleB.SLDPRT".to_owned(),
    };
    let row_c = DxfQuantityRow {
        reference: "REF-C".to_owned(),
        designation: "Equerre bis".to_owned(),
        quantity: 1,
        file: r"G:\SW\toleB2.SLDPRT".to_owned(),
    };
    let rows = vec![row_a.clone(), row_b.clone(), row_c.clone()];
    // Failure messages start with the part path, as the exporter formats
    // them; the prefix must not swallow the similarly named toleB2.
    let failures = vec![r"G:\SW\toleB.SLDPRT : export impossible".to_owned()];
    assert_eq!(
        exported_quantity_rows(rows.clone(), &failures),
        vec![row_a.clone(), row_c.clone()]
    );
    // No failures: every row is kept.
    assert_eq!(
        exported_quantity_rows(rows, &[]),
        vec![row_a, row_b, row_c]
    );
}

#[test]
fn dxf_quantities_excel_file_is_written() {
    let rows = vec![DxfQuantityRow {
        reference: "REF-A".to_owned(),
        designation: "Support".to_owned(),
        quantity: 5,
        file: r"G:\SW\toleA.SLDPRT".to_owned(),
    }];
    let path = std::env::temp_dir().join(format!(
        "sw_flow_dxf_quantities_{}.xlsx",
        std::process::id()
    ));
    write_dxf_quantities_excel(&rows, &path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).ok();
    // A real xlsx is a zip archive with substantial content.
    assert_eq!(&bytes[0..2], b"PK", "xlsx is a zip archive");
    assert!(bytes.len() > 500, "workbook has content ({} bytes)", bytes.len());
}

#[gpui_kit::test]
fn clicking_the_search_field_focuses_it(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(1440.0), gpui_kit::px(900.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    let field = ui.update(|window, cx| {
        window.draw(cx).clear(cx);
        let scale = window.scale_factor();
        window
            .painted_quads()
            .into_iter()
            .map(|quad| quad.bounds.map(|value| value.as_f32() / scale))
            .find(|bounds| {
                // The search field wrapper: 200x26 at the right end of the
                // 40px top strip.
                (bounds.size.width - 200.0).abs() < 2.0
                    && (bounds.size.height - 26.0).abs() < 2.0
                    && bounds.origin.y < 40.0
            })
            .expect("search field quad painted")
    });
    let position = gpui_kit::Point::new(
        gpui_kit::px(field.origin.x + field.size.width / 2.0),
        gpui_kit::px(field.origin.y + field.size.height / 2.0),
    );
    ui.simulate_mouse_down(
        position,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.simulate_mouse_up(
        position,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.refresh().unwrap();

    let focused = ui.update(|window, cx| {
        let input = editor.read(cx).search_input.clone();
        input.read(cx).focus_handle(cx).is_focused(window)
    });
    assert!(focused, "clicking the search field did not focus it");
    // Note: the caret itself only paints when the window is active at the OS
    // level, which headless test windows never are — its visibility comes
    // from the light field background against the light theme's dark caret.
}

/// Collision helper: a rect already clear of every obstacle is not moved,
/// an overlapping one lands `gap` below the obstacle, and chained obstacles
/// are cleared one pass at a time.
#[test]
fn downward_shift_to_clear_moves_only_overlapping_rects() {
    let obstacle = (50.0, 50.0, 220.0, 90.0);
    // Clear rect: no shift.
    assert_eq!(
        downward_shift_to_clear((50.0, 200.0, 220.0, 90.0), &[obstacle], 40.0),
        0.0
    );
    // Disjoint horizontally: no shift even at the same height.
    assert_eq!(
        downward_shift_to_clear((400.0, 50.0, 220.0, 90.0), &[obstacle], 40.0),
        0.0
    );
    // Exact overlap: lands gap below the obstacle.
    assert_eq!(
        downward_shift_to_clear((50.0, 50.0, 220.0, 90.0), &[obstacle], 40.0),
        130.0
    );
    // Chained obstacles: the first pass lands on the second one, and the
    // scan repeats until the rect is fully clear.
    let stacked = [obstacle, (50.0, 180.0, 220.0, 90.0)];
    assert_eq!(
        downward_shift_to_clear((50.0, 50.0, 220.0, 90.0), &stacked, 40.0),
        260.0
    );
}

/// A newly imported file node is shifted down when its requested spot is
/// already occupied, and keeps the requested spot when it is free.
#[test]
fn free_import_position_avoids_existing_nodes() {
    let mut store = CanvasStore::new(Graph::new());
    store
        .add_node(
            Node::new(
                "solidworks_input",
                CanvasPoint::new(50.0, 50.0),
                NodeData::input(PathBuf::from("first.SLDASM")),
            )
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
        )
        .unwrap();
    // Occupied spot: shifted below the existing card, gap included.
    let shifted = free_import_position(&store, CanvasPoint::new(50.0, 50.0));
    assert_eq!(shifted.x, 50.0);
    assert_eq!(
        shifted.y,
        50.0 + SOLIDWORKS_NODE_HEIGHT + BOM_VERTICAL_GAP
    );
    // Free spot: kept as requested.
    let free = free_import_position(&store, CanvasPoint::new(600.0, 400.0));
    assert_eq!(free.x, 600.0);
    assert_eq!(free.y, 400.0);
}

/// BOM children are shifted down as a whole when their layout would land
/// on nodes already in the store; the requested origin is kept when the
/// area is free (covered by every other add_bom_nodes test).
#[test]
fn add_bom_nodes_shifts_the_layout_clear_of_existing_nodes() {
    let mut store = CanvasStore::new(Graph::new());
    let assembly_node = store
        .add_node(Node::new(
            "solidworks_input",
            CanvasPoint::new(0.0, 0.0),
            NodeData::input(PathBuf::from("assembly.sldasm")),
        ))
        .unwrap();
    // Obstacle sitting exactly where the first child card would land.
    store
        .add_node(
            Node::new(
                "solidworks_input",
                CanvasPoint::new(300.0, 50.0),
                NodeData::input(PathBuf::from("other.SLDPRT")),
            )
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
        )
        .unwrap();
    let assembly = sw_file_direct_acces::Assembly {
        name: "Root".to_owned(),
        configuration: "Default".to_owned(),
        configurations: vec!["Default".to_owned()],
        properties: CustomProperties::new(),
        components: vec![component("Bolt", "bolt@Root", false, vec![])],
    };
    add_bom_nodes(
        &mut store,
        assembly_node,
        assembly,
        CanvasPoint::new(300.0, 50.0),
    )
    .unwrap();
    let child = store
        .graph()
        .nodes
        .values()
        .find(|node| matches!(node.data, NodeData::BomComponent { .. }))
        .expect("BOM child missing");
    // Pushed below the obstacle, gap included, x unchanged.
    assert_eq!(child.pos.x, 300.0);
    assert_eq!(
        child.pos.y,
        50.0 + SOLIDWORKS_NODE_HEIGHT + BOM_VERTICAL_GAP
    );
}

/// The orange connector of an assembly always offers the multi-DXF export
/// and the flat parts list, even when the per-file-kind intersection would
/// drop the DXF entry; other sources get the flat list only. Existing
/// entries are never duplicated.
#[test]
fn orange_connector_entries_offers_dxf_and_flat_list_on_assemblies() {
    let step = (OperationKind::Step, OperationKind::Step.label());
    let plans = (OperationKind::Plans, OperationKind::Plans.label());
    // Assembly source: both entries appended, DXF before the flat list.
    let mut entries = vec![step, plans];
    orange_connector_entries(&mut entries, true);
    assert_eq!(
        entries.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
        vec![
            OperationKind::Step,
            OperationKind::Plans,
            OperationKind::DxfCreation,
            OperationKind::FlatListCreation,
        ]
    );
    assert_eq!(entries[2].1, "Creation des DXF");
    // Non-assembly source (group, part): flat list only.
    let mut entries = vec![step, plans];
    orange_connector_entries(&mut entries, false);
    assert_eq!(
        entries.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
        vec![
            OperationKind::Step,
            OperationKind::Plans,
            OperationKind::FlatListCreation,
        ]
    );
    // An existing DXF entry (tôle intersection) is kept, not duplicated.
    let mut entries = vec![step, (OperationKind::DxfCreation, "Creation DXF unique")];
    orange_connector_entries(&mut entries, true);
    assert_eq!(
        entries
            .iter()
            .filter(|(kind, _)| *kind == OperationKind::DxfCreation)
            .count(),
        1
    );
    assert_eq!(entries[1].1, "Creation DXF unique");
}

/// `is_assembly_node` recognizes assembly file nodes and BOM sub-assemblies,
/// and rejects parts, drawings, groups and operation nodes.
#[test]
fn is_assembly_node_distinguishes_assembly_nodes() {
    assert!(NodeData::input(PathBuf::from("asm.SLDASM")).is_assembly_node());
    assert!(!NodeData::input(PathBuf::from("part.SLDPRT")).is_assembly_node());
    assert!(!NodeData::input(PathBuf::from("draw.SLDDRW")).is_assembly_node());
    let mut store = CanvasStore::new(Graph::new());
    let root = store
        .add_node(Node::new(
            "solidworks_input",
            CanvasPoint::new(0.0, 0.0),
            NodeData::input(PathBuf::from("asm.SLDASM")),
        ))
        .unwrap();
    add_bom_nodes(
        &mut store,
        root,
        sw_file_direct_acces::Assembly {
            name: "Root".to_owned(),
            configuration: "Default".to_owned(),
            configurations: vec!["Default".to_owned()],
            properties: CustomProperties::new(),
            components: vec![
                component("Sub", "sub@Root", true, vec![]),
                component("Bolt", "bolt@Root", false, vec![]),
            ],
        },
        CanvasPoint::new(300.0, 0.0),
    )
    .unwrap();
    let sub = store
        .graph()
        .nodes
        .values()
        .find(|node| node.data.display_name() == "Sub")
        .expect("sub-assembly missing");
    assert!(sub.data.is_assembly_node());
    let bolt = store
        .graph()
        .nodes
        .values()
        .find(|node| node.data.display_name() == "Bolt")
        .expect("part missing");
    assert!(!bolt.data.is_assembly_node());
    // Groups and operation nodes are never assemblies.
    assert!(!NodeData::Group {
        label: "G".to_owned(),
        source_paths: vec![],
    }
    .is_assembly_node());
    assert!(!NodeData::Operation {
        include_children: false,
        label: "OP".to_owned(),
        source_paths: vec![],
        printer_a4_a3: None,
        printer_a2_a0: None,
    }
    .is_assembly_node());
}

/// The top-strip checkbox mirrors its state into the canvas profile's
/// `carry_branch_subtree` gesture, both ways, and starts disabled.
#[gpui_kit::test]
fn move_children_checkbox_toggles_the_canvas_profile(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();

    // On by default, in the editor flag and in the canvas profile.
    ui.read(|cx| {
        assert!(editor.read(cx).move_children_with_parent);
        assert!(
            editor
                .read(cx)
                .canvas
                .read(cx)
                .profile()
                .gestures
                .carry_branch_subtree
        );
    });

    // Toggling off clears the flag and the profile.
    ui.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.toggle_move_children_with_parent(window, cx);
        });
    });
    ui.read(|cx| {
        assert!(!editor.read(cx).move_children_with_parent);
        assert!(
            !editor
                .read(cx)
                .canvas
                .read(cx)
                .profile()
                .gestures
                .carry_branch_subtree
        );
    });

    // Toggling back on restores both.
    ui.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.toggle_move_children_with_parent(window, cx);
        });
    });
    ui.read(|cx| {
        assert!(editor.read(cx).move_children_with_parent);
        assert!(
            editor
                .read(cx)
                .canvas
                .read(cx)
                .profile()
                .gestures
                .carry_branch_subtree
        );
    });
}

/// The "Afficher après opération" checkbox starts on and toggles the flag
/// both ways. The OS opening itself is not exercised here: it would launch
/// real applications on the test machine.
#[gpui_kit::test]
fn show_after_operation_checkbox_toggles_the_flag(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();

    // On by default.
    ui.read(|cx| {
        assert!(editor.read(cx).show_after_operation);
    });

    // Toggling off, then back on.
    ui.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.toggle_show_after_operation(window, cx);
        });
    });
    ui.read(|cx| {
        assert!(!editor.read(cx).show_after_operation);
    });
    ui.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.toggle_show_after_operation(window, cx);
        });
    });
    ui.read(|cx| {
        assert!(editor.read(cx).show_after_operation);
    });
}

/// Deep refresh: a child assembly's snapshot children are replaced by a
/// fresh read of that sub-assembly's own file, and the recursion continues
/// into the fresh children. Part components are never re-read.
#[test]
fn refresh_child_assemblies_reloads_subassemblies_recursively() {
    let mut root = assembly(
        "Root",
        vec![{
            let mut a = component(
                "A",
                "a@Root",
                true,
                vec![component("old-part", "old@A", false, vec![])],
            );
            a.file_path = Some(r"C:\SW\A.SLDASM".to_owned());
            a
        }],
    );

    let read = |path: &Path| -> Result<sw_file_direct_acces::Assembly, String> {
        match path.to_string_lossy().as_ref() {
            r"C:\SW\A.SLDASM" => Ok(assembly(
                "A",
                vec![
                    {
                        let mut b = component(
                            "B",
                            "b@A",
                            true,
                            vec![component("b-stale", "bs@B", false, vec![])],
                        );
                        b.file_path = Some(r"C:\SW\B.SLDASM".to_owned());
                        b
                    },
                    component("a-part", "a-part@A", false, vec![]),
                ],
            )),
            r"C:\SW\B.SLDASM" => Ok(assembly(
                "B",
                vec![component("b-part", "b-part@B", false, vec![])],
            )),
            other => Err(format!("no file {other}")),
        }
    };

    let mut ancestors = vec![normalized_path_key(Path::new(r"C:\SW\Root.SLDASM"))];
    refresh_child_assemblies(&mut root.components, &mut ancestors, &read);

    // A's snapshot children are replaced by the fresh read of A.SLDASM.
    let a = &root.components[0];
    assert_eq!(a.children.len(), 2);
    assert_eq!(a.children[0].name, "B");
    assert_eq!(a.children[1].name, "a-part");
    // The recursion refreshed B from its own file, not from A's snapshot.
    let b = &a.children[0];
    assert_eq!(b.children.len(), 1);
    assert_eq!(b.children[0].name, "b-part");
    // Part components are left untouched.
    assert!(a.children[1].children.is_empty());
    assert!(b.children[0].children.is_empty());
}

/// A sub-assembly that references an ancestor file (cycle across files)
/// keeps its snapshot children instead of recursing forever.
#[test]
fn refresh_child_assemblies_cuts_cycles_across_files() {
    let mut root = assembly(
        "Root",
        vec![{
            let mut a = component("A", "a@Root", true, vec![]);
            a.file_path = Some(r"C:\SW\A.SLDASM".to_owned());
            a
        }],
    );

    let read = |path: &Path| -> Result<sw_file_direct_acces::Assembly, String> {
        match path.to_string_lossy().as_ref() {
            r"C:\SW\A.SLDASM" => Ok(assembly(
                "A",
                vec![{
                    let mut b = component("B", "b@A", true, vec![]);
                    b.file_path = Some(r"C:\SW\B.SLDASM".to_owned());
                    b
                }],
            )),
            r"C:\SW\B.SLDASM" => Ok(assembly(
                "B",
                vec![{
                    // Points back to A.SLDASM, already on the branch.
                    let mut a_bis = component(
                        "A-bis",
                        "a@B",
                        true,
                        vec![component("a2-stale", "a2s@B", false, vec![])],
                    );
                    a_bis.file_path = Some(r"C:\SW\A.SLDASM".to_owned());
                    a_bis
                }],
            )),
            other => Err(format!("no file {other}")),
        }
    };

    let mut ancestors = vec![normalized_path_key(Path::new(r"C:\SW\Root.SLDASM"))];
    refresh_child_assemblies(&mut root.components, &mut ancestors, &read);

    // A and B are refreshed; A-bis (back to ancestor A) keeps its snapshot.
    let a = &root.components[0];
    assert_eq!(a.children.len(), 1);
    let b = &a.children[0];
    assert_eq!(b.name, "B");
    assert_eq!(b.children.len(), 1);
    let a_bis = &b.children[0];
    assert_eq!(a_bis.name, "A-bis");
    assert_eq!(a_bis.children.len(), 1);
    assert_eq!(a_bis.children[0].name, "a2-stale");
}

/// A sub-assembly file that cannot be read keeps its snapshot children.
#[test]
fn refresh_child_assemblies_keeps_snapshot_when_read_fails() {
    let mut root = assembly(
        "Root",
        vec![{
            let mut a = component(
                "A",
                "a@Root",
                true,
                vec![component("old-part", "old@A", false, vec![])],
            );
            a.file_path = Some(r"C:\SW\A.SLDASM".to_owned());
            a
        }],
    );

    let read = |_path: &Path| -> Result<sw_file_direct_acces::Assembly, String> {
        Err("fichier illisible".to_owned())
    };

    let mut ancestors = vec![normalized_path_key(Path::new(r"C:\SW\Root.SLDASM"))];
    refresh_child_assemblies(&mut root.components, &mut ancestors, &read);

    let a = &root.components[0];
    assert_eq!(a.children.len(), 1);
    assert_eq!(a.children[0].name, "old-part");
}

/// Two instances of the same sub-assembly file are both refreshed: the
/// ancestor stack pops between branches, so repeated references are not
/// mistaken for cycles.
#[test]
fn refresh_child_assemblies_refreshes_repeated_references() {
    let mut root = assembly(
        "Root",
        vec![
            {
                let mut first = component(
                    "A-1",
                    "a1@Root",
                    true,
                    vec![component("stale-1", "s1@A", false, vec![])],
                );
                first.file_path = Some(r"C:\SW\A.SLDASM".to_owned());
                first
            },
            {
                let mut second = component(
                    "A-2",
                    "a2@Root",
                    true,
                    vec![component("stale-2", "s2@A", false, vec![])],
                );
                second.file_path = Some(r"C:\SW\A.SLDASM".to_owned());
                second
            },
        ],
    );

    let read = |path: &Path| -> Result<sw_file_direct_acces::Assembly, String> {
        match path.to_string_lossy().as_ref() {
            r"C:\SW\A.SLDASM" => Ok(assembly(
                "A",
                vec![component("fresh-part", "fp@A", false, vec![])],
            )),
            other => Err(format!("no file {other}")),
        }
    };

    let mut ancestors = vec![normalized_path_key(Path::new(r"C:\SW\Root.SLDASM"))];
    refresh_child_assemblies(&mut root.components, &mut ancestors, &read);

    for instance in &root.components {
        assert_eq!(instance.children.len(), 1);
        assert_eq!(instance.children[0].name, "fresh-part");
    }
}

/// Deleting the selected node with the bar's cross clears the hovered
/// tooltip label: the button is destroyed without its hover-end ever
/// firing, which used to leave the "Supprimer" tooltip stuck on screen.
#[gpui_kit::test]
fn deleting_with_the_cross_clears_the_tooltip(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    let node = ui.update(|_window, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        store.update(cx, |store, _| {
            store
                .add_node(Node::new(
                    "solidworks_input",
                    CanvasPoint::new(100.0, 100.0),
                    NodeData::input(PathBuf::from("piece.SLDPRT")),
                ))
                .unwrap()
        })
    });
    ui.refresh().unwrap();

    // Select the node: the bar floats above it.
    let center = ui.read(|cx| {
        editor
            .read(cx)
            .canvas
            .read(cx)
            .node_screen_bounds(node, cx)
            .unwrap()
            .center()
    });
    ui.simulate_mouse_down(
        center,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.simulate_mouse_up(
        center,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.refresh().unwrap();

    // Hover the cross: the tooltip label is recorded.
    let cross = ui
        .update_window(window_handle, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .find(|snapshot| snapshot.label() == Some("Supprimer"))
                .expect("cross button is painted")
                .bounds()
                .center()
        })
        .unwrap();
    ui.simulate_mouse_move(cross, None, gpui_kit::Modifiers::default());
    ui.refresh().unwrap();
    ui.read(|cx| {
        assert_eq!(
            editor.read(cx).hovered_selection_label.as_deref(),
            Some("Supprimer"),
            "hovering the cross did not record the tooltip label"
        );
    });

    // Click the cross: the node goes away and the tooltip label with it.
    ui.simulate_mouse_down(
        cross,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.simulate_mouse_up(
        cross,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.refresh().unwrap();
    ui.read(|cx| {
        assert_eq!(
            editor.read(cx).hovered_selection_label, None,
            "the tooltip label stayed stuck after the delete"
        );
        let store = editor.read(cx).entity_graph_store.read(cx);
        assert!(
            !store.graph().nodes.contains_key(&node),
            "the node was not deleted"
        );
    });
}

/// Hovering a selection bar button records its label in the editor state and
/// paints the tooltip (extra quads); moving away clears both.
#[gpui_kit::test]
fn selection_bar_hover_shows_the_tooltip(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    // One assembly node with one child, selected so the bar floats above it.
    let node = ui.update(|_window, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        let assembly_node = store.update(cx, |store, _| {
            store
                .add_node(Node::new(
                    "solidworks_input",
                    CanvasPoint::new(100.0, 100.0),
                    NodeData::input(PathBuf::from("assembly.sldasm")),
                ))
                .unwrap()
        });
        store.update(cx, |store, _| {
            add_bom_nodes(
                store,
                assembly_node,
                sw_file_direct_acces::Assembly {
                    name: "Root".to_owned(),
                    configuration: "Default".to_owned(),
                    configurations: vec!["Default".to_owned()],
                    properties: CustomProperties::new(),
                    components: vec![component("Bolt", "bolt@Root", false, vec![])],
                },
                CanvasPoint::new(400.0, 100.0),
            )
            .unwrap();
        });
        assembly_node
    });
    ui.refresh().unwrap();
    let position = ui.read(|cx| {
        editor
            .read(cx)
            .canvas
            .read(cx)
            .node_screen_bounds(node, cx)
            .unwrap()
            .center()
    });
    ui.simulate_mouse_down(
        position,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.simulate_mouse_up(
        position,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.refresh().unwrap();

    // Locate the delete button through its accessibility snapshot.
    let delete_position = ui
        .update_window(window_handle, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .find(|snapshot| snapshot.label() == Some("Supprimer"))
                .expect("bar button is painted")
                .bounds()
                .center()
        })
        .unwrap();

    // Painted quad count at rest: the bar background, no tooltip.
    fn quad_count(ui: &mut gpui_kit::VisualTestContext) -> usize {
        ui.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.rendered_scene().quads.len()
        })
    }
    let resting = quad_count(&mut ui);

    // Headless hover, dispatched through GPUI's normal event path.
    ui.simulate_mouse_move(delete_position, None, gpui_kit::Modifiers::default());
    ui.refresh().unwrap();
    ui.read(|cx| {
        assert_eq!(
            editor.read(cx).hovered_selection_label.as_deref(),
            Some("Supprimer"),
            "hovering the delete button did not record the hovered item"
        );
    });
    // The tooltip paints while hovered: more quads than at rest (tooltip
    // background plus the button hover background).
    assert!(
        quad_count(&mut ui) > resting,
        "no tooltip painted while hovering the delete button"
    );

    // Moving the mouse away clears the hovered item and the tooltip.
    ui.simulate_mouse_move(
        gpui_kit::Point::new(gpui_kit::px(10.0), gpui_kit::px(600.0)),
        None,
        gpui_kit::Modifiers::default(),
    );
    ui.refresh().unwrap();
    ui.read(|cx| {
        assert_eq!(editor.read(cx).hovered_selection_label, None);
    });
    assert_eq!(
        quad_count(&mut ui),
        resting,
        "tooltip still painted after the mouse left"
    );
}

/// Group titles pluralize the distinct member file count.
#[test]
fn group_title_pluralizes_file_count() {
    assert_eq!(group_title(0), "Groupe de 0 fichier");
    assert_eq!(group_title(1), "Groupe de 1 fichier");
    assert_eq!(group_title(3), "Groupe de 3 fichiers");
}

/// Group membership and titles follow geometry: nodes fully inside a frame
/// belong to it, members moved or resized out are released, and each sync
/// rewrites the title and file list from the current members.
#[test]
fn group_membership_syncs_geometrically() {
    let mut store = CanvasStore::new(Graph::new());
    let frame = CanvasRect::new(CanvasPoint::new(0.0, 0.0), CanvasSize::new(700.0, 300.0));
    let group = store
        .add_node(Node::container_frame(
            "group",
            frame,
            NodeData::Group {
                label: "old title".to_owned(),
                source_paths: vec![],
            },
        ))
        .unwrap();
    let mut add = |store: &mut CanvasStore, x: f32, y: f32, file: &str| {
        store
            .add_node(
                Node::new(
                    "solidworks_input",
                    CanvasPoint::new(x, y),
                    NodeData::input(PathBuf::from(file)),
                )
                .with_fixed_size(CanvasSize::new(
                    SOLIDWORKS_NODE_WIDTH,
                    SOLIDWORKS_NODE_HEIGHT,
                )),
            )
            .unwrap()
    };
    let a = add(&mut store, 100.0, 100.0, "a.SLDPRT");
    let b = add(&mut store, 400.0, 100.0, "b.SLDPRT");
    let c = add(&mut store, 1000.0, 100.0, "c.SLDPRT");
    // Mimic creation: members linked explicitly.
    store
        .transaction(|tx| {
            tx.set_container(a, Some(group))?;
            tx.set_container(b, Some(group))?;
            Ok(())
        })
        .unwrap();

    // First sync rewrites the stale title and file list; membership already
    // matches the geometry.
    assert!(sync_group_memberships(&mut store));
    {
        let graph = store.graph();
        match &graph.nodes.get(&group).unwrap().data {
            NodeData::Group { label, source_paths } => {
                assert_eq!(label, "Groupe de 2 fichiers");
                assert_eq!(source_paths.len(), 2);
            }
            _ => unreachable!(),
        }
        assert_eq!(graph.nodes.get(&a).unwrap().container, Some(group));
        assert_eq!(graph.nodes.get(&b).unwrap().container, Some(group));
        assert_eq!(graph.nodes.get(&c).unwrap().container, None);
    }
    // Idempotent: a second sync changes nothing.
    assert!(!sync_group_memberships(&mut store));

    // Moving a member out releases it and shrinks the title.
    store
        .transaction(|tx| {
            tx.move_nodes([(b, CanvasPoint::new(1000.0, 500.0))])?;
            Ok(())
        })
        .unwrap();
    assert!(sync_group_memberships(&mut store));
    {
        let graph = store.graph();
        assert_eq!(graph.nodes.get(&b).unwrap().container, None);
        match &graph.nodes.get(&group).unwrap().data {
            NodeData::Group { label, source_paths } => {
                assert_eq!(label, "Groupe de 1 fichier");
                assert_eq!(source_paths.len(), 1);
            }
            _ => unreachable!(),
        }
    }

    // Resizing the frame to exclude the last member empties the group.
    store
        .transaction(|tx| {
            tx.resize_node(group, NodeSizing::fixed(300.0, 300.0))?;
            Ok(())
        })
        .unwrap();
    assert!(sync_group_memberships(&mut store));
    {
        let graph = store.graph();
        assert_eq!(graph.nodes.get(&a).unwrap().container, None);
        match &graph.nodes.get(&group).unwrap().data {
            NodeData::Group { label, source_paths } => {
                assert_eq!(label, "Groupe de 0 fichier");
                assert!(source_paths.is_empty());
            }
            _ => unreachable!(),
        }
    }
    assert!(!sync_group_memberships(&mut store));
}

/// Dragging a member out of a group frame releases it and updates the
/// title through the committed-change subscription.
#[gpui_kit::test]
fn group_membership_updates_after_dragging_a_member_out(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let mut ui = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    ui.refresh().unwrap();

    let (a, b) = ui.update(|window, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        let (a, b) = store.update(cx, |store, _| {
            let mut add = |store: &mut CanvasStore, x: f32, file: &str| {
                store
                    .add_node(
                        Node::new(
                            "solidworks_input",
                            CanvasPoint::new(x, 100.0),
                            NodeData::input(PathBuf::from(file)),
                        )
                        .with_fixed_size(CanvasSize::new(
                            SOLIDWORKS_NODE_WIDTH,
                            SOLIDWORKS_NODE_HEIGHT,
                        )),
                    )
                    .unwrap()
            };
            (add(store, 100.0, "a.SLDPRT"), add(store, 400.0, "b.SLDPRT"))
        });
        editor.update(cx, |editor, cx| editor.group_nodes(&[a, b], window, cx));
        (a, b)
    });
    ui.refresh().unwrap();

    // The group starts with both files.
    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        let graph = store.graph();
        let group = graph
            .nodes
            .values()
            .find(|node| matches!(node.data, NodeData::Group { .. }))
            .expect("group frame created");
        match &group.data {
            NodeData::Group { label, .. } => assert_eq!(label, "Groupe de 2 fichiers"),
            _ => unreachable!(),
        }
        assert_eq!(graph.nodes.get(&b).unwrap().container, Some(group.id));
    });

    // Drag the second member below the frame.
    let b_center = ui.read(|cx| {
        editor
            .read(cx)
            .canvas
            .read(cx)
            .node_screen_bounds(b, cx)
            .unwrap()
            .center()
    });
    ui.simulate_mouse_down(
        b_center,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    let dragged = gpui_kit::Point::new(b_center.x, b_center.y + gpui_kit::px(300.0));
    ui.simulate_mouse_move(dragged, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::default());
    ui.simulate_mouse_up(
        dragged,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.refresh().unwrap();

    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        let graph = store.graph();
        let group = graph
            .nodes
            .values()
            .find(|node| matches!(node.data, NodeData::Group { .. }))
            .expect("group frame still there");
        assert_eq!(
            graph.nodes.get(&b).unwrap().container,
            None,
            "dragged member was not released"
        );
        assert_eq!(graph.nodes.get(&a).unwrap().container, Some(group.id));
        match &group.data {
            NodeData::Group { label, .. } => assert_eq!(label, "Groupe de 1 fichier"),
            _ => unreachable!(),
        }
    });
}

/// The group orange connector ratio targets a fixed distance below the
/// frame top (just under the title band) whatever the frame height, and
/// stays inside the card for degenerate heights.
#[test]
fn group_orange_port_ratio_targets_the_title_band() {
    // A 200 px frame at scale 1 (track 10) puts the dot center at the
    // requested 38 px from the top.
    let ratio = ratio_for_top(200.0, 10.0, 38.0);
    let center = (200.0 - 10.0) * ratio + 10.0 / 2.0;
    assert!((center - 38.0).abs() < 0.001);
    // Ratios stay within [0, 1] for very short or very tall frames.
    assert!((0.0..=1.0).contains(&ratio_for_top(20.0, 10.0, 38.0)));
    assert!((0.0..=1.0).contains(&ratio_for_top(5000.0, 10.0, 38.0)));
    // Degenerate frame heights fall back to a centered dot.
    assert_eq!(ratio_for_top(8.0, 10.0, 38.0), 0.5);
}

/// The operation scope covers the source's branch lineage and its container
/// members, recursively — group sources include nested groups' members.
#[test]
fn operation_scope_covers_branch_and_container_members() {
    let mut store = CanvasStore::new(Graph::new());
    // Assembly A with a BOM child P (branch link).
    let a = store
        .add_node(
            Node::new(
                "solidworks_input",
                CanvasPoint::new(0.0, 0.0),
                NodeData::input(PathBuf::from("A.SLDASM")),
            )
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
        )
        .unwrap();
    let p = store
        .add_node(
            Node::new(
                "bom_component",
                CanvasPoint::new(300.0, 0.0),
                part_node("P", "Part", 1),
            )
            .with_branch_parent(a, 0)
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
        )
        .unwrap();
    // Group G with member M, and a nested group G2 with member M2.
    let g = store
        .add_node(Node::container_frame(
            "group",
            CanvasRect::new(CanvasPoint::new(0.0, 400.0), CanvasSize::new(900.0, 600.0)),
            NodeData::Group {
                label: group_title(0),
                source_paths: vec![],
            },
        ))
        .unwrap();
    let g2 = store
        .add_node(Node::container_frame(
            "group",
            CanvasRect::new(CanvasPoint::new(100.0, 500.0), CanvasSize::new(400.0, 300.0)),
            NodeData::Group {
                label: group_title(0),
                source_paths: vec![],
            },
        ))
        .unwrap();
    let m = store
        .add_node(
            Node::new(
                "bom_component",
                CanvasPoint::new(600.0, 500.0),
                part_node("M", "Member", 1),
            )
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
        )
        .unwrap();
    let m2 = store
        .add_node(
            Node::new(
                "bom_component",
                CanvasPoint::new(200.0, 600.0),
                part_node("M2", "Member two", 1),
            )
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
        )
        .unwrap();
    store
        .transaction(|tx| {
            tx.set_container(m, Some(g))?;
            tx.set_container(g2, Some(g))?;
            tx.set_container(m2, Some(g2))?;
            Ok(())
        })
        .unwrap();

    assert_eq!(operation_scope(store.graph(), a), vec![a, p]);
    let scope_g = operation_scope(store.graph(), g);
    assert_eq!(scope_g.len(), 4);
    for id in [g, m, g2, m2] {
        assert!(scope_g.contains(&id), "scope missing {id:?}");
    }
}

/// Flat list rows are collected from the operation's source subtree only:
/// an operation wired from assembly A never sees assembly B's parts.
#[test]
fn flat_part_rows_scope_to_the_operation_source() {
    let mut store = CanvasStore::new(Graph::new());
    let a = store
        .add_node(
            Node::new(
                "solidworks_input",
                CanvasPoint::new(0.0, 0.0),
                NodeData::input(PathBuf::from("A.SLDASM")),
            )
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
        )
        .unwrap();
    let _p1 = store
        .add_node(
            Node::new(
                "bom_component",
                CanvasPoint::new(300.0, 0.0),
                part_node("P1", "Part one", 2),
            )
            .with_branch_parent(a, 0)
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
        )
        .unwrap();
    let b = store
        .add_node(
            Node::new(
                "solidworks_input",
                CanvasPoint::new(0.0, 500.0),
                NodeData::input(PathBuf::from("B.SLDASM")),
            )
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
        )
        .unwrap();
    let _p3 = store
        .add_node(
            Node::new(
                "bom_component",
                CanvasPoint::new(300.0, 500.0),
                part_node("P3", "Part three", 1),
            )
            .with_branch_parent(b, 0)
            .with_fixed_size(CanvasSize::new(
                SOLIDWORKS_NODE_WIDTH,
                SOLIDWORKS_NODE_HEIGHT,
            )),
        )
        .unwrap();

    let scope = operation_scope(store.graph(), a);
    let rows = collect_flat_part_rows_from(
        scope
            .iter()
            .filter_map(|id| store.graph().nodes.get(id)),
    );
    let references: Vec<&str> = rows.iter().map(|row| row.reference.as_str()).collect();
    assert!(references.contains(&"P1"), "missing P1: {references:?}");
    assert!(!references.contains(&"P3"), "leaked P3: {references:?}");
    let p1 = rows.iter().find(|row| row.reference == "P1").unwrap();
    assert_eq!(p1.quantity, 2);
    // The unscoped collection still sees every assembly on the graph.
    let all = collect_flat_part_rows_from(store.graph().nodes.values());
    assert!(all.iter().any(|row| row.reference == "P3"));
}

/// A flat-list operation with no source wire shows the empty-source notice
/// instead of extracting from the whole graph (the graph here contains a
/// part, which the old whole-graph behavior would have exported).
#[gpui_kit::test]
fn flat_list_operation_without_source_shows_notice(cx: &mut gpui_kit::TestAppContext) {
    cx.update(gpui_kit::init);
    let editor = Rc::new(RefCell::new(None));
    let window = cx.open_window(gpui_kit::size(gpui_kit::px(900.0), gpui_kit::px(700.0)), {
        let editor = editor.clone();
        move |window, cx| {
            let view = cx.new(|cx| SwFlowEditor::new(window, cx));
            *editor.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let editor = editor.borrow_mut().take().unwrap();
    let window_handle = window.into();
    let mut ui = gpui_kit::VisualTestContext::from_window(window_handle, cx);
    ui.refresh().unwrap();

    let operation = ui.update(|_window, cx| {
        let store = editor.read(cx).entity_graph_store.clone();
        store.update(cx, |store, _| {
            // A part on the graph: whole-graph extraction would find it.
            store
                .add_node(Node::new(
                    "bom_component",
                    CanvasPoint::new(500.0, 400.0),
                    part_node("P1", "Part one", 1),
                ))
                .unwrap();
            store
                .add_node_with_ports(
                    Node::new(
                        "operation",
                        CanvasPoint::new(100.0, 100.0),
                        NodeData::Operation {
                            include_children: true,
                            label: OperationKind::FlatListCreation.label().to_owned(),
                            source_paths: vec![PathBuf::from("A.SLDASM")],
                            printer_a4_a3: None,
                            printer_a2_a0: None,
                        },
                    )
                    .with_fixed_size(CanvasSize::new(
                        OPERATION_NODE_WIDTH,
                        OPERATION_NODE_HEIGHT,
                    )),
                    operation_node_ports(NodeId::new()),
                )
                .unwrap()
        })
    });
    ui.refresh().unwrap();

    // Click the operation card's Process button.
    let position = ui
        .update_window(window_handle, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .find(|snapshot| snapshot.label() == Some("Process"))
                .expect("Process button is painted")
                .bounds()
                .center()
        })
        .unwrap();
    ui.simulate_mouse_down(
        position,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.simulate_mouse_up(
        position,
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::default(),
    );
    ui.refresh().unwrap();
    ui.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // The empty-source notice opens (no save prompt despite the part on the
    // graph), and the operation node is untouched.
    let dialog_open = ui
        .update_window(window_handle, |_, window, _| {
            gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .any(|snapshot| snapshot.label() == Some("Fermer"))
        })
        .unwrap();
    assert!(dialog_open, "the empty-source notice did not open");
    ui.read(|cx| {
        let store = editor.read(cx).entity_graph_store.read(cx);
        assert!(store.graph().nodes.contains_key(&operation));
    });
}
