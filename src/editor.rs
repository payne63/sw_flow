use crate::bom::{add_bom_layout, add_bom_nodes, plan_bom_layout, plan_bom_layout_centered};
use crate::flatlist::{
    MissingPlanRow, collect_flat_part_rows_from, collect_missing_plan_candidates_from,
    missing_plan_rows, write_flat_parts_excel, write_missing_plans_excel,
};
use crate::node_data::{CustomProperties, NodeData, OperationKind, SolidWorksFileKind, group_title};
use crate::operations::{
    DxfCreationOutcome, PdfOutcome, PrintOutcome, StepCreationOutcome, available_printers,
    find_plan_files, open_with_os, run_dxf_creation, run_open_file, run_pdf_export,
    run_print_drawings, run_step_creation,
};
use crate::persistence::{SavedGraph, load_graph_from_path};
use crate::renderer::{
    canvas_appearance, create_node_renderer_with_derived_branches, edge_style,
};
use crate::workflow::{
    assembly_node_ports, branch_lineage, collision_obstacles, downward_shift_to_clear,
    file_node_ports, free_import_position, is_operation_port_key, migrate_operation_ports,
    node_collision_rect, operation_document_scope, operation_node_height, operation_ports_for_kind,
    operation_scope,
    sheet_metal_paths_under, sheet_metal_quantity_rows_under, sync_group_memberships,
    workflow_ports, BOM_HORIZONTAL_GAP,
    BOM_NODE_WIDTH, BOM_VERTICAL_GAP, CanvasStore, INPUT_PORT_KEY, OPERATION_NODE_WIDTH,
    OPERATION_ORANGE_PORT_KEY, OPERATION_PORT_KEY, SOLIDWORKS_NODE_HEIGHT, SOLIDWORKS_NODE_WIDTH,
};
use gpui_kit::base::StyledExt;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::base::input::{Input, InputEditorStyle, InputEvent, InputState};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::{DialogClose, DialogContent, DialogFooter};
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::{Scrollable, ScrollableElement};
use gpui_kit::*;
use jellyflow::*;
use jellyflow_gpui_kit::*;
use rfd::AsyncFileDialog;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Extensions offered by the "Ouvrir un document…" native file picker.
/// Keep this list aligned with `SolidWorksFileKind::from_path`.
pub(crate) const SOLIDWORKS_DOCUMENT_EXTENSIONS: &[&str] = &["sldprt", "sldasm", "slddrw"];

#[derive(Action, Clone, PartialEq)]
#[action(namespace = sw_flow, no_json, no_register)]
struct CreateOperationNode {
    source: NodeId,
    /// Operations port the wire was dragged from (purple or orange): the
    /// created wire anchors at this exact port, not at a looked-up one.
    source_port: PortId,
    /// True when the drag came from the orange connector: the operation
    /// covers the source node and all its children, and the created node
    /// wears the orange palette.
    include_children: bool,
    position: CanvasPoint,
    operation: OperationKind,
    /// Menu label of the operation, which varies with the source (a lone tôle
    /// exports one DXF, an assembly one per component). Stored on the created
    /// node so the card shows the same name as the menu.
    label: &'static str,
}

/// Paper-size group served by one printer combobox of a Print operation
/// node: small formats (A4-A3) or large formats (A2-A1-A0).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PrinterSlot {
    A4A3,
    A2A0,
}

/// Printer-picker menu action: store the chosen printer on a Print
/// operation node, for one paper-size group. An empty `printer` clears the
/// selection.
#[derive(Action, Clone, PartialEq)]
#[action(namespace = sw_flow, no_json, no_register)]
pub(crate) struct SelectOperationPrinter {
    pub(crate) node: NodeId,
    pub(crate) slot: PrinterSlot,
    pub(crate) printer: String,
}

/// Files an operation created from `source` applies to: the source node's own
/// paths, plus every branch descendant's paths when the drag came from the
/// orange connector (source node + all children). An operation node's orange
/// connector is the exception: it covers the operation's children only (the
/// nodes it produced), never its own source files. Duplicate files are kept
/// once, case-insensitively.
pub(crate) fn operation_source_paths(
    graph: &Graph<NodeData, (), ()>,
    source: NodeId,
    include_children: bool,
) -> Vec<PathBuf> {
    let source_is_operation = graph
        .nodes
        .get(&source)
        .is_some_and(|node| matches!(node.data, NodeData::Operation { .. }));
    let nodes: Vec<NodeId> = if include_children {
        let lineage = branch_lineage(graph, source);
        if source_is_operation {
            lineage.into_iter().filter(|id| *id != source).collect()
        } else {
            lineage
        }
    } else {
        vec![source]
    };
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    for id in nodes {
        let Some(node) = graph.nodes.get(&id) else {
            continue;
        };
        for path in node.data.source_paths() {
            if seen.insert(path.to_string_lossy().to_lowercase()) {
                paths.push(path.to_path_buf());
            }
        }
    }
    paths
}

/// Case- and separator-insensitive key of a document path: used to match a
/// reloaded node to the old node a wire was anchored on, and to detect
/// cycles across assembly files during deep reads.
pub(crate) fn normalized_path_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").to_lowercase()
}

/// Read an assembly file and refresh every child assembly from its own
/// file, recursively. The instance tree embedded in a parent file is a
/// snapshot from the parent's last save, so the children of a sub-assembly
/// can be stale; re-reading each sub-assembly file replaces those snapshot
/// children with the sub-assembly's current components. Used both for the
/// initial tree creation and for "Recharger les enfants", so a reload
/// refreshes every descendant assembly, not just the target's direct
/// children. Runs on the background executor (blocking file I/O).
fn read_assembly_deep(path: &Path) -> Result<sw_file_direct_acces::Assembly, String> {
    let mut assembly =
        sw_file_direct_acces::assembly_from_path(path).map_err(|error| error.to_string())?;
    let mut ancestors = vec![normalized_path_key(path)];
    refresh_child_assemblies(&mut assembly.components, &mut ancestors, &|child_path| {
        sw_file_direct_acces::assembly_from_path(child_path).map_err(|error| error.to_string())
    });
    Ok(assembly)
}

/// Replace the snapshot children of every child assembly with a fresh read
/// of that sub-assembly's own file, recursively. `ancestors` holds the
/// normalized paths of the files on the current branch: a sub-assembly that
/// references an ancestor is a cycle across files, and its snapshot children
/// are kept so the recursion stays finite. A sub-assembly file that cannot
/// be read keeps its snapshot children and is reported on stderr. `read` is
/// injectable so the recursion is unit-testable without real SolidWorks
/// files.
pub(crate) fn refresh_child_assemblies(
    components: &mut [sw_file_direct_acces::Component],
    ancestors: &mut Vec<String>,
    read: &impl Fn(&Path) -> Result<sw_file_direct_acces::Assembly, String>,
) {
    for component in components {
        if !component.is_assembly {
            continue;
        }
        let Some(file_path) = component.file_path.clone() else {
            continue;
        };
        let path = Path::new(&file_path);
        let key = normalized_path_key(path);
        if ancestors.contains(&key) {
            continue;
        }
        match read(path) {
            Ok(child) => {
                ancestors.push(key);
                component.children = child.components;
                refresh_child_assemblies(&mut component.children, ancestors, read);
                ancestors.pop();
            }
            Err(error) => {
                eprintln!("Impossible de relire le sous-assemblage {file_path} : {error}");
            }
        }
    }
}

/// Drop the DXF entry from the operation menu of a plan node source: a
/// drawing has no flat pattern to export, so the entry would only lead to
/// an empty-result dialog.
pub(crate) fn drop_plan_dxf_entry(
    entries: &mut Vec<(OperationKind, &'static str)>,
    source_is_plan: bool,
) {
    if source_is_plan {
        entries.retain(|(kind, _)| *kind != OperationKind::Dxf);
    }
}

/// Menu entries that belong to the orange connector (source node + all
/// children) only, never to the purple node-only one: the multi-DXF export
/// of an assembly — always offered there even when the intersection with
/// plain-part children would drop it — and the flat parts list, which is
/// built from the whole graph. Existing entries are kept as they are.
pub(crate) fn orange_connector_entries(
    entries: &mut Vec<(OperationKind, &'static str)>,
    source_is_assembly: bool,
) {
    if source_is_assembly
        && !entries
            .iter()
            .any(|(kind, _)| *kind == OperationKind::DxfCreation)
    {
        entries.push((
            OperationKind::DxfCreation,
            OperationKind::DxfCreation.label(),
        ));
    }
    if !entries
        .iter()
        .any(|(kind, _)| *kind == OperationKind::FlatListCreation)
    {
        entries.push((
            OperationKind::FlatListCreation,
            OperationKind::FlatListCreation.label(),
        ));
    }
}

#[derive(Action, Clone, PartialEq)]
#[action(namespace = sw_flow, no_json, no_register)]
struct Undo;

/// Triggered by the "Ouvrir un document…" button of the top strip.
#[derive(Action, Clone, PartialEq)]
#[action(namespace = sw_flow, no_json, no_register)]
struct OpenDocument;

#[derive(Action, Clone, PartialEq)]
#[action(namespace = sw_flow, no_json, no_register)]
struct Redo;

/// Triggered by the Delete/Backspace keys: routes the current selection
/// through `delete_nodes`, exactly like the selection bar's "Supprimer"
/// button, so the keyboard removes whole lineages instead of orphaning
/// children. The bindings carry a `!Input` context predicate: while the
/// search field holds focus its own "Input"-context bindings keep editing
/// text instead of deleting nodes.
#[derive(Action, Clone, PartialEq)]
#[action(namespace = sw_flow, no_json, no_register)]
struct DeleteSelection;

/// Triggered by the "Sauvegarder graph…" button of the top strip.
#[derive(Action, Clone, PartialEq)]
#[action(namespace = sw_flow, no_json, no_register)]
struct SaveGraph;

/// Triggered by the "Charger graph…" button of the top strip.
#[derive(Action, Clone, PartialEq)]
#[action(namespace = sw_flow, no_json, no_register)]
struct LoadGraph;

/// Actions offered by the selection bar, mirroring the study-canvas demo's
/// `StudyAction` rows.
#[derive(Clone, Copy)]
enum SelectionBarAction {
    Properties,
    Open,
    ReloadChildren,
    ToggleFold,
    Group,
    Delete,
}

/// Stage message shared between the COM worker thread of a running operation
/// and the UI task that forwards it to the operation node's card.
struct OperationRunProgress {
    stage: String,
    finished: bool,
}

pub(crate) struct SwFlowEditor {
    pub(crate) entity_graph_store: Entity<CanvasStore>,
    pub(crate) canvas: Entity<FlowCanvas<CanvasStore>>,
    pub(crate) search_input: Entity<InputState>,
    pub(crate) search_hits: usize,
    /// Top-strip checkbox (on by default): when enabled, dragging a node
    /// carries its whole branch subtree (children, grandchildren…). Mirrored
    /// into the canvas profile's `gestures.carry_branch_subtree`.
    pub(crate) move_children_with_parent: bool,
    /// Top-strip checkbox (on by default): when an operation finishes, open
    /// the files and folders it created — Excel workbooks and output
    /// folders — with the OS default handler, but never the DXF files.
    pub(crate) show_after_operation: bool,
    /// Label of the selection bar button currently hovered, if any: the
    /// editor renders its tooltip near the cursor. The tooltip cannot live
    /// inside the canvas selection overlay — jellyflow wraps that overlay in
    /// an `overflow_hidden` container sized to the bar, which clips anything
    /// outside the bar bounds.
    pub(crate) hovered_selection_label: Option<String>,
    /// Open operation-creation menu: the popup entity, its anchor position in
    /// window coordinates, and the subscription that clears this state when
    /// the menu dismisses (dropped with the state, which unsubscribes).
    pub(crate) operation_menu: Option<(Entity<PopupMenu>, Point<Pixels>, Subscription)>,
    /// Open printer-picker menu of a Print operation node: same shape as the
    /// operation-creation menu (popup entity, anchor position, dismiss
    /// subscription that clears the state).
    pub(crate) printer_menu: Option<(Entity<PopupMenu>, Point<Pixels>, Subscription)>,
    /// Current stage message of each running operation node, shown on the
    /// node's card while its Process action runs on a worker thread.
    operation_stages: HashMap<NodeId, String>,
    focus_handle: FocusHandle,
}

/// One name/value row of the properties dialog.
fn property_row(name: String, value: String) -> Div {
    div()
        .flex()
        .flex_col()
        .py_1()
        .child(div().text_size(px(12.)).font_medium().child(name))
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(0xB8C2CC))
                .child(value),
        )
}

/// French-style measure formatting: at most two decimals, trailing zeros
/// trimmed, decimal comma ("2" for 2.0, "164,1" for 164.1).
pub(crate) fn format_measure(value: f64) -> String {
    format!("{value:.2}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .replace('.', ",")
}

/// "Tôlerie" block of the properties dialog: thickness, bend count and flat
/// dimensions of a sheet-metal part, one row per known fact.
fn sheet_metal_content(sheet_metal: &sw_file_direct_acces::SheetMetalInfo) -> Div {
    let mut rows: Vec<Div> = Vec::new();
    if let Some(thickness) = sheet_metal.thickness {
        rows.push(property_row(
            "Épaisseur".to_owned(),
            format!("{} mm", format_measure(thickness)),
        ));
    }
    if let Some(bends) = sheet_metal.bends {
        rows.push(property_row("Plis".to_owned(), bends.to_string()));
    }
    if let Some(bounds) = sheet_metal.flat_bounds {
        rows.push(property_row(
            "Dimensions à plat".to_owned(),
            format!(
                "{} × {} mm",
                format_measure(bounds.length),
                format_measure(bounds.width)
            ),
        ));
    }
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().font_semibold().text_size(px(14.)).child("Tôlerie"))
        .children(if rows.is_empty() {
            vec![div()
                .text_color(rgb(0xB8C2CC))
                .child("Détails de tôlerie indisponibles")]
        } else {
            rows
        })
}

fn node_properties_content(
    properties: CustomProperties,
    sheet_metal: sw_file_direct_acces::SheetMetalInfo,
) -> Scrollable<Div> {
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
                        property_row(
                            name.clone(),
                            value.clone().unwrap_or_else(|| "—".to_owned()),
                        )
                    })
                    .collect::<Vec<_>>(),
            )
        })
        // The Tôlerie block only appears on sheet-metal part nodes.
        .children(
            sheet_metal
                .is_sheet_metal
                .then(|| sheet_metal_content(&sheet_metal)),
        )
}

/// Message dialog with a single "Fermer" button: load errors, operation
/// results, not-yet-implemented notices. Each line is its own div so
/// multi-line messages render predictably.
pub(crate) fn show_message_dialog(
    window: &mut Window,
    cx: &mut App,
    title: &'static str,
    lines: Vec<String>,
) {
    window.open_dialog(cx, move |dialog, _, _| {
        // Popup background matched to the dark Windows menu the
        // operation-creation menu renders with (#2C2C2C on this machine),
        // rather than the theme's near-black background.
        dialog
            .bg(rgb(0x2C2C2C))
            .title(title)
            .child(DialogContent::new().child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(lines.iter().map(|line| div().child(line.clone()))),
            ))
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().trigger(|button: Button| button.label("Fermer"))),
            )
    });
}

impl SwFlowEditor {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Undo/redo stay available wherever the focus sits in the window: the
        // keymap dispatches these actions before the canvas sees the raw key,
        // and the editor handler consumes them, so the canvas built-in
        // shortcut never fires twice. Delete/Backspace take the same path so
        // the keyboard deletes whole lineages like the selection bar's
        // "Supprimer" button; their `!Input` predicate keeps the search
        // field's own text-editing bindings winning while it holds focus.
        // `gpui_kit::KeyBinding` is qualified because jellyflow exports a
        // KeyBinding of its own.
        cx.bind_keys([
            gpui_kit::KeyBinding::new("ctrl-z", Undo, None),
            gpui_kit::KeyBinding::new("cmd-z", Undo, None),
            gpui_kit::KeyBinding::new("ctrl-shift-z", Redo, None),
            gpui_kit::KeyBinding::new("cmd-shift-z", Redo, None),
            gpui_kit::KeyBinding::new("ctrl-y", Redo, None),
            gpui_kit::KeyBinding::new("cmd-y", Redo, None),
            gpui_kit::KeyBinding::new("delete", DeleteSelection, Some("!Input")),
            gpui_kit::KeyBinding::new("backspace", DeleteSelection, Some("!Input")),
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
        // Wheel zoom well below the preset default (0.005): one wheel notch
        // should nudge the zoom, not jump it.
        canvas_profile.bindings.wheel_zoom_sensitivity = 0.001;
        // Pan the canvas with the right mouse button instead of the middle
        // one (the workflow preset defaults to PanButtons::Middle).
        canvas_profile.bindings.pan_button = PanButtons::Right;
        // Dragging a parent carries its whole branch subtree by default (the
        // top-strip checkbox can turn it off); the checkbox updates the
        // profile at runtime through set_profile.
        canvas_profile.gestures.carry_branch_subtree = true;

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
            FlowCanvas::new(
                "id",
                xgraph_store.clone(),
                create_node_renderer_with_derived_branches(Some(weak_self.clone()), true),
                cx,
            )
                .with_profile(canvas_profile)
                .with_appearance(canvas_appearance())
                // Wires arriving at an operation node are drawn dashed purple.
                .with_edge_style_resolver(edge_style_resolver(edge_style))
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
                    // The bar is rebuilt on every selection change: the hovered
                    // button may have been destroyed (deleted node, moved
                    // frame) without its hover-end ever firing, which would
                    // leave its tooltip stuck on screen.
                    this.hovered_selection_label = None;
                }
                // A committed canvas change (drag, resize…) may have moved
                // nodes in or out of group frames: recompute membership and
                // group titles geometrically.
                FlowCanvasEvent::DocumentCommitted { .. } => {
                    this.refresh_group_memberships(cx);
                }
                _ => {}
            },
        )
        .detach();

        // The strip's search field, wired like the study-canvas demo's card
        // search: every change re-filters the canvas through an emphasis mode.
        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Rechercher un nœud…")
                .context_menu(false)
        });
        // The strip is dark but the palette is light. The placeholder and the
        // blinking caret come from this projected editor style; the typed text
        // inherits the wrapper's text color above. Unset fields keep resolving
        // from the palette, as before.
        search_input.update(cx, |state, _| {
            state.set_editor_style(InputEditorStyle {
                muted_foreground: rgb(0x9FB3C8).into(),
                caret: rgb(0xFAFAFA).into(),
                ..InputEditorStyle::default()
            });
        });
        cx.subscribe_in(
            &search_input,
            window,
            |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refresh_search(cx);
                }
            },
        )
        .detach();

        Self {
            entity_graph_store: xgraph_store,
            canvas,
            search_input,
            search_hits: 0,
            move_children_with_parent: true,
            show_after_operation: true,
            hovered_selection_label: None,
            operation_menu: None,
            printer_menu: None,
            operation_stages: HashMap::new(),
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
        sheet_metal: sw_file_direct_acces::SheetMetalInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("Propriétés du nœud")
                .child(DialogContent::new().child(node_properties_content(
                    properties.clone(),
                    sheet_metal.clone(),
                )))
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|button: Button| button.label("Fermer"))),
                )
        });
        cx.notify();
    }

    /// Selection bar "Ouvrir": open the node's file in SolidWorks and bring
    /// its window to the foreground. The COM call runs on a worker thread
    /// and SolidWorks is left running with the document open; a failure
    /// opens a dialog. Nodes without a document path do nothing (the button
    /// is disabled there anyway).
    fn open_file_in_solidworks(
        &mut self,
        node: NodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = {
            let store = self.entity_graph_store.read(cx);
            store
                .graph()
                .nodes
                .get(&node)
                .and_then(|node| node.data.openable_file_path().map(Path::to_path_buf))
        };
        let Some(path) = path else {
            return;
        };
        let file_path = path.to_string_lossy().into_owned();
        window
            .spawn(cx, async move |cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { run_open_file(&file_path) })
                    .await;
                let _ = cx.update(|window, cx| {
                    if let Err(error) = result {
                        show_message_dialog(window, cx, "Ouverture impossible", vec![error]);
                    }
                });
            })
            .detach();
    }

    /// Selection bar "Recharger les enfants": re-read the assembly file of
    /// the selected node and rebuild its children from disk. The read runs
    /// on a worker thread; a failure opens a dialog and leaves the current
    /// children untouched.
    fn reload_children(&mut self, node: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        let path = {
            let store = self.entity_graph_store.read(cx);
            store
                .graph()
                .nodes
                .get(&node)
                .and_then(|node| node.data.reloadable_assembly_path().map(Path::to_path_buf))
        };
        let Some(path) = path else {
            return;
        };
        let display_path = path.display().to_string();
        let host = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        read_assembly_deep(&path)
                    })
                    .await;
                let _ = cx.update(|window, cx| {
                    let _ = host.update(cx, |this, cx| match result {
                        Ok(assembly) => this.apply_reload(node, assembly, window, cx),
                        Err(error) => show_message_dialog(
                            window,
                            cx,
                            "Rechargement impossible",
                            vec![format!("Impossible de relire {display_path} : {error}")],
                        ),
                    });
                });
            })
            .detach();
    }

    /// Rebuild the children of `node` from a freshly read assembly: delete
    /// the old branch subtree, add the new BOM layout where the old children
    /// were, and re-attach the operation wires that were anchored in the old
    /// subtree to the reloaded node carrying the same document path.
    /// Operation nodes and group frames are not branch children, so they
    /// survive; group memberships are re-derived geometrically afterwards.
    /// The delete, the additions and the re-attached wires land in one
    /// transaction: one undo step restores the previous children.
    pub(crate) fn apply_reload(
        &mut self,
        node: NodeId,
        assembly: sw_file_direct_acces::Assembly,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self.entity_graph_store.update(cx, |store, cx| {
            let graph = store.graph();
            let Some(target) = graph.nodes.get(&node) else {
                return Ok(());
            };
            // Same horizontal origin as the original import. Vertically the
            // two node kinds follow their layout invariant: the
            // SolidWorksInput root is not part of the layout, its children
            // flow from its own y as at import; a BomComponent parent is
            // centered on its direct children by the global layout, and the
            // reload keeps it centered so an unchanged reload moves nothing.
            let origin = CanvasPoint::new(
                target.pos.x + BOM_NODE_WIDTH + BOM_HORIZONTAL_GAP,
                target.pos.y,
            );
            // The old children only: the node itself survives the reload.
            let old_subtree: Vec<NodeId> = branch_lineage(graph, node)
                .into_iter()
                .filter(|id| *id != node)
                .collect();
            if old_subtree.is_empty() {
                return Ok(());
            }
            // Operation wires anchored in the old subtree, to re-attach to
            // the reloaded node carrying the same document path. Every wire
            // this app creates is a Flow wire to an operation node.
            let mut rewires: Vec<(NodeId, String, String)> = Vec::new();
            for edge in graph.edges.values() {
                if !old_subtree.contains(&edge.source) {
                    continue;
                }
                let Some(source) = graph.nodes.get(&edge.source) else {
                    continue;
                };
                let Some(path) = source.data.openable_file_path() else {
                    continue;
                };
                let EdgeAnchor::Port(port_id) = &edge.source_anchor else {
                    continue;
                };
                let Some(port) = graph.ports.get(port_id) else {
                    continue;
                };
                rewires.push((edge.target, normalized_path_key(path), port.key.clone()));
            }
            // Obstacles exclude the old subtree and the group frames: the
            // reloaded children land exactly where the old ones were,
            // including inside the frames that encompassed them.
            let obstacles: Vec<(f32, f32, f32, f32)> = graph
                .nodes
                .values()
                .filter(|candidate| {
                    !old_subtree.contains(&candidate.id)
                        && !matches!(candidate.data, NodeData::Group { .. })
                })
                .filter_map(node_collision_rect)
                .collect();
            let layout = match &target.data {
                NodeData::BomComponent { .. } => {
                    plan_bom_layout_centered(assembly, origin, target.pos.y, &obstacles)
                }
                _ => plan_bom_layout(assembly, origin, &obstacles),
            };
            let result = store.transaction(|transaction| {
                let _ = transaction.delete(
                    old_subtree.iter().copied(),
                    std::iter::empty::<EdgeId>(),
                );
                add_bom_layout(transaction, node, &layout)?;
                // Re-attach the recorded wires to the reloaded equivalents.
                let edges: Vec<Edge<()>> = {
                    let graph = transaction.graph();
                    let new_subtree: Vec<NodeId> = branch_lineage(graph, node)
                        .into_iter()
                        .filter(|id| *id != node)
                        .collect();
                    let mut edges = Vec::new();
                    for (target, path, port_key) in &rewires {
                        let new_source = new_subtree.iter().find(|id| {
                            graph
                                .nodes
                                .get(*id)
                                .and_then(|candidate| candidate.data.openable_file_path())
                                .is_some_and(|candidate_path| {
                                    normalized_path_key(candidate_path) == *path
                                })
                        });
                        let Some(new_source) = new_source else {
                            continue;
                        };
                        let source_port = graph
                            .ports
                            .values()
                            .find(|port| port.node == *new_source && port.key == *port_key)
                            .or_else(|| {
                                graph.ports.values().find(|port| {
                                    port.node == *new_source && port.key == OPERATION_PORT_KEY
                                })
                            })
                            .map(|port| port.id);
                        let target_port = graph
                            .ports
                            .values()
                            .find(|port| port.node == *target && port.key == INPUT_PORT_KEY)
                            .map(|port| port.id);
                        let (Some(source_port), Some(target_port)) = (source_port, target_port)
                        else {
                            continue;
                        };
                        edges.push(
                            Edge::between_ports(*new_source, source_port, *target, target_port)
                                .with_kind(EdgeKind::Flow),
                        );
                    }
                    edges
                };
                for edge in edges {
                    transaction.add_edge(edge)?;
                }
                Ok(())
            });
            if result.is_ok() {
                // App-driven mutation: re-derive group memberships and
                // titles geometrically, like the import and delete paths.
                sync_group_memberships(store);
            }
            cx.notify();
            cx.refresh_windows();
            result
        });
        if let Err(error) = result {
            eprintln!("Impossible de recharger les enfants : {error}");
        }
        // Keep keystrokes (Ctrl+Z included) dispatched to the canvas, like
        // the delete path.
        let focus = self.canvas.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    fn delete_nodes(
        &mut self,
        nodes: &[NodeId],
        edges: &[EdgeId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The bar (and its hovered button) is destroyed with the selection:
        // drop the tooltip label now — its hover-end will never fire.
        self.hovered_selection_label = None;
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
            let mut changes: Vec<GraphChange> = Vec::new();
            // Deleting a group frame releases its members instead of deleting
            // them: clear their container link in the same undoable batch.
            for node in store.graph().nodes.values() {
                if node.container.is_some_and(|container| lineage.contains(&container))
                    && !lineage.contains(&node.id)
                {
                    changes.push(GraphChange::SetContainer {
                        node: node.id,
                        container: None,
                    });
                }
            }
            // Explicitly selected edges ride along in the same change; the
            // store ignores edges already removed with their nodes.
            changes.push(GraphChange::Delete {
                nodes: lineage,
                edges: edges.to_vec(),
            });
            let result = store.apply_changes(&changes);
            // Surviving groups lose the deleted members: refresh their
            // titles and file lists.
            sync_group_memberships(store);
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

    /// Groups a multi-selection into an encompassing frame node. The frame
    /// carries the purple operations port like any node, and its data holds
    /// every member file path, so an operation created from it applies to the
    /// whole group. Frame creation and membership links land in a single
    /// transaction: one undo step ungroups everything.
    /// Recomputes group membership geometrically after a committed change:
    /// nodes encompassed by a group frame join it, members dragged out leave
    /// it, and each group's title and file list follow its members.
    fn refresh_group_memberships(&mut self, cx: &mut Context<Self>) {
        let changed = self.entity_graph_store.update(cx, |store, cx| {
            let changed = sync_group_memberships(store);
            if changed {
                cx.notify();
            }
            changed
        });
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn group_nodes(&mut self, nodes: &[NodeId], window: &mut Window, cx: &mut Context<Self>) {
        if nodes.len() < 2 {
            return;
        }
        // The bar moves to the new frame: the hovered button is destroyed
        // without its hover-end firing — drop the tooltip label now.
        self.hovered_selection_label = None;
        let (frame, mut source_paths) = {
            let store = self.entity_graph_store.read(cx);
            let graph = store.graph();
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            let mut source_paths: Vec<PathBuf> = Vec::new();
            for id in nodes {
                let Some(node) = graph.nodes.get(id) else {
                    continue;
                };
                if let Some(size) = node.sizing.explicit_size() {
                    min_x = min_x.min(node.pos.x);
                    min_y = min_y.min(node.pos.y);
                    max_x = max_x.max(node.pos.x + size.width);
                    max_y = max_y.max(node.pos.y + size.height);
                }
                source_paths.extend(
                    node.data
                        .source_paths()
                        .into_iter()
                        .map(Path::to_path_buf),
                );
            }
            if !min_x.is_finite() || source_paths.is_empty() {
                return;
            }
            // Padding around the members, plus extra room at the top for the
            // frame title.
            let padding = 24.0;
            let title_room = 34.0;
            let frame = CanvasRect::new(
                CanvasPoint::new(min_x - padding, min_y - padding - title_room),
                CanvasSize::new(
                    (max_x - min_x) + 2.0 * padding,
                    (max_y - min_y) + 2.0 * padding + title_room,
                ),
            );
            (frame, source_paths)
        };

        let member_ids: Vec<NodeId> = nodes.to_vec();
        // The title counts distinct member files, not nodes: deduplicate the
        // collected paths case-insensitively.
        let mut seen = HashSet::new();
        source_paths.retain(|path| seen.insert(path.to_string_lossy().to_lowercase()));
        let title = group_title(source_paths.len());
        let result = self.entity_graph_store.update(cx, |store, cx| {
            let result = store.transaction(|transaction| {
                let group = transaction.add_node_with_ports(
                    Node::container_frame(
                        "group",
                        frame,
                        NodeData::Group {
                            label: title,
                            source_paths,
                        },
                    ),
                    workflow_ports(NodeId::new()),
                )?;
                for id in &member_ids {
                    transaction.set_container(*id, Some(group))?;
                }
                Ok(group)
            });
            cx.notify();
            cx.refresh_windows();
            result
        });

        match result {
            Ok(group) => {
                // Select the new frame so its own selection bar (and purple
                // port) is immediately available.
                self.canvas.update(cx, |canvas, cx| {
                    canvas.select_node(Some(group), cx);
                });
                let focus = self.canvas.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            }
            Err(error) => eprintln!("Impossible de grouper les nœuds: {}", error),
        }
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

    /// Delete/Backspace on the canvas: same deletion as the selection bar's
    /// "Supprimer" button — the whole lineage of every selected node goes in
    /// one undoable step, and selected edges ride along in the same change.
    fn delete_selection(
        &mut self,
        _action: &DeleteSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (nodes, edges) = {
            let canvas = self.canvas.read(cx);
            let selection = canvas.selection();
            (
                selection.nodes.iter().copied().collect::<Vec<_>>(),
                selection.edges.iter().copied().collect::<Vec<_>>(),
            )
        };
        if nodes.is_empty() && edges.is_empty() {
            return;
        }
        self.delete_nodes(&nodes, &edges, window, cx);
    }

    fn on_wire_dropped(&mut self, drop: &WireDrop, window: &mut Window, cx: &mut Context<Self>) {
        if drop.reconnecting_edge.is_some() {
            return;
        }

        // Only the operations ports (purple and orange) open the operation
        // menu: a wire dragged from the hierarchy-side `out` dot or anywhere
        // else keeps doing nothing, so the connectors stay independent. The
        // created wire keeps anchoring at the port the drag started from.
        let from_port = {
            let store = self.entity_graph_store.read(cx);
            match drop.from.anchor {
                EdgeAnchor::Port(port_id) => store
                    .graph()
                    .ports
                    .values()
                    .find(|port| port.id == port_id && is_operation_port_key(&port.key))
                    .map(|port| port.id),
                _ => None,
            }
        };
        let Some(from_port) = from_port else {
            return;
        };

        // The orange connector covers the source node and all its children;
        // the purple one covers the source node alone. An operation node's
        // orange connector covers its children only (see
        // operation_source_paths), so the orange-only menu extras — built for
        // file sources — do not apply there.
        let (
            source_paths,
            include_children,
            source_is_assembly,
            source_is_operation,
            source_is_plan,
            source_is_plans_operation,
        ) = {
            let store = self.entity_graph_store.read(cx);
            let graph = store.graph();
            let include_children = graph
                .ports
                .get(&from_port)
                .is_some_and(|port| port.key == OPERATION_ORANGE_PORT_KEY);
            let source_is_assembly = graph
                .nodes
                .get(&drop.from.node)
                .is_some_and(|node| node.data.is_assembly_node());
            let source_is_operation = graph
                .nodes
                .get(&drop.from.node)
                .is_some_and(|node| matches!(node.data, NodeData::Operation { .. }));
            let source_is_plan = graph
                .nodes
                .get(&drop.from.node)
                .is_some_and(|node| matches!(node.data, NodeData::Plan { .. }));
            let source_is_plans_operation = graph.nodes.get(&drop.from.node).is_some_and(|node| {
                matches!(&node.data, NodeData::Operation { label, .. } if OperationKind::from_label(label) == Some(OperationKind::Plans))
            });
            (
                operation_source_paths(graph, drop.from.node, include_children),
                include_children,
                source_is_assembly,
                source_is_operation,
                source_is_plan,
                source_is_plans_operation,
            )
        };
        // A Plans operation node keeps its menu even before any plan was
        // attached (its children paths are empty then): the missing-plans
        // list matters exactly in that state.
        if source_paths.is_empty() && !source_is_plans_operation {
            return;
        }
        // Menu entries are (kind, label) pairs: the DXF entry depends on the
        // source — none for a plain part (no flat pattern can be generated),
        // a single DXF for a sheet-metal part (tôle), one per component for an
        // assembly. A grouped source keeps the operations common to every
        // member file and exports several files, hence the plural DXF label.
        let mut entries: Vec<(OperationKind, &'static str)> = {
            let store = self.entity_graph_store.read(cx);
            let graph = store.graph();
            // Sheet-metal flag of the graph node carrying each source path.
            let sheet_metal_of = |path: &Path| -> Option<bool> {
                graph.nodes.values().find_map(|node| match &node.data {
                    NodeData::SolidWorksInput {
                        path: node_path,
                        sheet_metal,
                        ..
                    } if node_path.as_path() == path => Some(sheet_metal.is_sheet_metal),
                    NodeData::BomComponent {
                        file_path: Some(node_path),
                        sheet_metal,
                        ..
                    } if Path::new(node_path) == path => Some(sheet_metal.is_sheet_metal),
                    _ => None,
                })
            };
            let mut entries: Vec<(OperationKind, &'static str)> = Vec::new();
            for (index, path) in source_paths.iter().enumerate() {
                let Some(file_kind) = SolidWorksFileKind::from_path(path) else {
                    return;
                };
                let is_sheet_metal = sheet_metal_of(path).unwrap_or(false);
                let source_entries: Vec<(OperationKind, &'static str)> = match file_kind {
                    // A tôle exports a single DXF, inserted after Creation STEP.
                    SolidWorksFileKind::Part if is_sheet_metal => {
                        let mut entries: Vec<(OperationKind, &'static str)> = file_kind
                            .operations()
                            .iter()
                            .map(|kind| (*kind, kind.label()))
                            .collect();
                        entries.insert(1, (OperationKind::DxfCreation, "Creation DXF unique"));
                        entries
                    }
                    _ => file_kind
                        .operations()
                        .iter()
                        .map(|kind| (*kind, kind.label()))
                        .collect(),
                };
                if index == 0 {
                    entries.extend(source_entries);
                } else {
                    let kinds: Vec<OperationKind> =
                        source_entries.iter().map(|(kind, _)| *kind).collect();
                    entries.retain(|(kind, _)| kinds.contains(kind));
                }
            }
            if source_paths.len() > 1 {
                for (kind, label) in entries.iter_mut() {
                    if *kind == OperationKind::DxfCreation {
                        *label = "Creation des DXF";
                    }
                }
            }
            entries
        };
        // A plan node offers no DXF entry: a drawing has no flat pattern to
        // export, so the entry would only lead to an empty-result dialog.
        drop_plan_dxf_entry(&mut entries, source_is_plan);
        // Entries that belong to the orange connector (source node +
        // children) only, never to the purple node-only one. An operation
        // node's orange connector targets its children, so the file-source
        // extras (flat list, multi-DXF) are skipped there.
        if include_children && !source_is_operation {
            orange_connector_entries(&mut entries, source_is_assembly);
        }
        // The Plans node's orange connector always offers the missing-plans
        // list, alongside the grouped operations on its plan children.
        if source_is_plans_operation {
            entries.push((
                OperationKind::MissingPlans,
                OperationKind::MissingPlans.label(),
            ));
        }
        if entries.is_empty() {
            return;
        }

        // The menu is drawn by the app rather than natively: its text size is
        // under our control (the OS menu font capped the icon size) and it
        // sizes to its content instead of reserving emoji glyph widths.
        let focus = self.focus_handle.clone();
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu.action_context(focus);
            for (operation, label) in entries {
                // The icon sits in the item's icon slot: the label stays
                // clean, which is what the created node stores and what
                // Process dispatch matches.
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .icon(operation.icon())
                        .action(Box::new(CreateOperationNode {
                            source: drop.from.node,
                            source_port: from_port,
                            include_children,
                            position: drop.canvas_pos,
                            operation,
                            label,
                        })),
                );
            }
            menu
        });
        let subscription = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.operation_menu = None;
            cx.notify();
        });
        self.focus_handle.focus(window, cx);
        self.operation_menu = Some((menu, window.mouse_position(), subscription));
        cx.notify();
    }

    fn create_operation_node(
        &mut self,
        action: &CreateOperationNode,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source_paths = {
            let store = self.entity_graph_store.read(cx);
            operation_source_paths(store.graph(), action.source, action.include_children)
        };
        // The missing-plans list is offered on a Plans node even before any
        // plan was attached: its source paths (the plan children) are empty
        // then, and the operation resolves its scope live from the wire.
        if source_paths.is_empty() && action.operation != OperationKind::MissingPlans {
            return;
        }

        let label = action.label.to_owned();
        let result = self.entity_graph_store.update(cx, |store, cx| {
            let result = store.transaction(|transaction| {
                let node = Node::new(
                    "operation",
                    action.position,
                    NodeData::Operation {
                        label: label.clone(),
                        source_paths,
                        include_children: action.include_children,
                        printer_a4_a3: None,
                        printer_a2_a0: None,
                    },
                )
                .with_fixed_size(CanvasSize::new(
                    OPERATION_NODE_WIDTH,
                    operation_node_height(action.operation),
                ));
                let target = transaction.add_node_with_ports(
                    node,
                    operation_ports_for_kind(NodeId::new(), action.operation),
                )?;
                // The wire starts at the operations port the drag came from
                // (purple or orange), not at the hierarchy-side `out` dot.
                let source_port = action.source_port;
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

    /// Printer combobox trigger of a Print operation node: enumerate the
    /// installed printers on a worker thread (blocking spooler call), then
    /// open the picker menu anchored at the cursor. The choice lands back on
    /// the node through the SelectOperationPrinter action.
    pub(crate) fn open_printer_menu(
        &mut self,
        node: NodeId,
        slot: PrinterSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let printers = cx
                    .background_executor()
                    .spawn(async move { available_printers() })
                    .await;
                let _ = cx.update(|window, cx| {
                    let _ = host.update(cx, |this, cx| {
                        this.build_printer_menu(node, slot, printers, window, cx);
                    });
                });
            })
            .detach();
    }

    /// Build the printer picker popup: one item per installed printer, each
    /// carrying the SelectOperationPrinter action for this node and slot.
    fn build_printer_menu(
        &mut self,
        node: NodeId,
        slot: PrinterSlot,
        printers: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = self.focus_handle.clone();
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let mut menu = menu.action_context(focus);
            if printers.is_empty() {
                menu = menu.item(PopupMenuItem::new("Aucune imprimante détectée").disabled(true));
            }
            for printer in printers {
                menu = menu.item(
                    PopupMenuItem::new(printer.clone()).action(Box::new(SelectOperationPrinter {
                        node,
                        slot,
                        printer,
                    })),
                );
            }
            menu
        });
        let subscription = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.printer_menu = None;
            cx.notify();
        });
        self.focus_handle.focus(window, cx);
        self.printer_menu = Some((menu, window.mouse_position(), subscription));
        cx.notify();
    }

    /// SelectOperationPrinter action: store the picked printer on the Print
    /// operation node's data, so the choice survives graph save/load and the
    /// future printing run can read it. An empty name clears the slot.
    pub(crate) fn select_operation_printer(
        &mut self,
        action: &SelectOperationPrinter,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self.entity_graph_store.update(cx, |store, _cx| {
            store.update_node_data(action.node, |data| {
                if let NodeData::Operation {
                    printer_a4_a3,
                    printer_a2_a0,
                    ..
                } = data
                {
                    let slot = match action.slot {
                        PrinterSlot::A4A3 => printer_a4_a3,
                        PrinterSlot::A2A0 => printer_a2_a0,
                    };
                    *slot = (!action.printer.is_empty()).then(|| action.printer.clone());
                }
            })
        });
        if let Err(error) = result {
            eprintln!("Impossible de mémoriser l'imprimante : {error}");
        }
        cx.notify();
        cx.refresh_windows();
    }

    /// "Ajuster la vue": frame the whole graph in the viewport with a smooth
    /// camera transition, then hand keyboard focus back to the canvas.
    fn fit_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.update(cx, |canvas, cx| {
            canvas.fit_view(48.0, Some(ViewportTransition::SMOOTH), window, cx);
        });
        let focus = self.canvas.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Top-strip checkbox: enable or disable carrying a dragged node's whole
    /// branch subtree. The flag is mirrored into the canvas profile at
    /// runtime; while it is on, holding Alt at pointer-down still detaches a
    /// single card (jellyflow's `alt_disables_drag_carry`).
    /// Top-strip checkbox: open the files and folders an operation created
    /// (Excel workbooks, output folders — never the DXF files) with the OS
    /// default handler once it finishes.
    pub(crate) fn toggle_show_after_operation(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_after_operation = !self.show_after_operation;
        cx.notify();
    }

    pub(crate) fn toggle_move_children_with_parent(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_children_with_parent = !self.move_children_with_parent;
        let enabled = self.move_children_with_parent;
        let mut profile = self.canvas.read(cx).profile();
        profile.gestures.carry_branch_subtree = enabled;
        self.canvas
            .update(cx, |canvas, cx| canvas.set_profile(profile, cx));
        cx.notify();
    }

    /// Recompute the search hits and project them onto the canvas as an
    /// emphasis filter, like the study-canvas demo's card search: matching
    /// nodes stay bright while the rest dim. An empty query clears the filter.
    pub(crate) fn refresh_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search_input.read(cx).value();
        let hits = search_nodes(self.entity_graph_store.read(cx).graph(), &query);
        self.search_hits = hits.len();
        let mode = if query.trim().is_empty() {
            EmphasisMode::None
        } else {
            EmphasisMode::custom_nodes(hits.iter().copied())
        };
        self.canvas
            .update(cx, |canvas, cx| canvas.set_emphasis_mode(mode, cx));
        cx.notify();
    }

    /// The strip's "×" button: clear the query, drop the filter and hand
    /// keyboard focus back to the canvas.
    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.refresh_search(cx);
        let focus = self.canvas.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// The "Ouvrir un document…" strip button: the native file picker only
    /// offers supported SolidWorks documents and relays the chosen paths
    /// asynchronously, then each file goes through the same import path as a
    /// drag & drop.
    fn open_document(&mut self, _: &OpenDocument, _window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let paths = AsyncFileDialog::new()
                .set_title("Ouvrir un document SolidWorks")
                .add_filter(
                    "Documents SolidWorks (*.sldprt; *.sldasm; *.slddrw)",
                    SOLIDWORKS_DOCUMENT_EXTENSIONS,
                )
                .pick_files()
                .await;
            let Some(paths) = paths else {
                return;
            };
            let paths: Vec<PathBuf> = paths
                .into_iter()
                .map(|file| file.path().to_path_buf())
                .collect();
            if let Some(this) = this.upgrade() {
                this.update(cx, |this, cx| {
                    for (index, path) in paths.into_iter().enumerate() {
                        // Same cascade offset as a multi-file drop, so picked
                        // files don't stack on the same spot.
                        let position = CanvasPoint {
                            x: 50.0 + index as f32 * 24.0,
                            y: 50.0 + index as f32 * 24.0,
                        };
                        this.import_file(path, Some(position), cx);
                    }
                });
            }
        })
        .detach();
    }

    /// The "Sauvegarder graph…" strip button: native save dialog, then the
    /// graph and view state are serialized on the foreground and written
    /// off it, like `import_file` reads.
    fn save_graph(&mut self, _: &SaveGraph, _window: &mut Window, cx: &mut Context<Self>) {
        let directory = std::env::current_dir().unwrap_or_default();
        let receiver = cx.prompt_for_new_path(&directory, Some("graph.json"));
        let host = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(path))) = receiver.await else {
                return;
            };
            // Snapshot and serialize on the foreground; the background task
            // only writes the payload, so nothing non-Send crosses over.
            let payload = host.upgrade().and_then(|this| {
                this.update(cx, |this, cx| {
                    let store = this.entity_graph_store.read(cx);
                    let saved = SavedGraph::new(
                        store.graph().clone(),
                        this.canvas.read(cx).save_view_state(),
                    );
                    saved.to_json().ok()
                })
            });
            let Some(json) = payload else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { std::fs::write(&path, json).map_err(|error| error.to_string()) })
                .await;
            if let Err(error) = result {
                eprintln!("Impossible de sauvegarder le graphe: {error}");
            }
        })
        .detach();
    }

    /// The "Charger un graphe…" strip button: native file picker filtered to
    /// the .json graph files, then the file is read and validated off the
    /// foreground thread. The window-spawned task keeps a window context,
    /// which the confirmation dialog and the view-state restore need.
    fn load_graph(&mut self, _: &LoadGraph, window: &mut Window, cx: &mut Context<Self>) {
        let host = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                // The GPUI path prompt has no extension filter; rfd does.
                let file = AsyncFileDialog::new()
                    .set_title("Charger un graphe")
                    .add_filter("Graphe (*.json)", &["json"])
                    .pick_file()
                    .await;
                let Some(file) = file else {
                    return;
                };
                let path = file.path().to_path_buf();
                let result = cx
                    .background_executor()
                    .spawn(async move { load_graph_from_path(&path) })
                    .await;
                let saved = match result {
                    Ok(saved) => saved,
                    Err(error) => {
                        eprintln!("Impossible de charger le graphe: {error}");
                        let _ = cx.update(|window, cx| {
                            show_message_dialog(
                                window,
                                cx,
                                "Impossible de charger le graphe",
                                vec![error],
                            );
                        });
                        return;
                    }
                };
                let _ = cx.update(|window, cx| {
                    let _ = host.update(cx, |this, cx| {
                        this.apply_loaded_graph(saved, window, cx);
                    });
                });
            })
            .detach();
    }

    /// Apply a loaded save file. When the canvas already holds nodes, ask
    /// for confirmation first: replacing purges the undo/redo history.
    fn apply_loaded_graph(
        &mut self,
        saved: SavedGraph,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_empty = self.entity_graph_store.read(cx).graph().nodes.is_empty();
        if is_empty {
            self.replace_with_loaded_graph(saved, window, cx);
            return;
        }
        let host = cx.entity().downgrade();
        // The dialog builder may run again on rebuilds, so the payload and
        // the dialog id live in shared cells the button handlers take from.
        let saved = Rc::new(RefCell::new(Some(saved)));
        let dialog_id = Rc::new(RefCell::new(None));
        let id = window.open_dialog(cx, {
            let saved = saved.clone();
            let dialog_id = dialog_id.clone();
            move |dialog, _, _| {
                let host = host.clone();
                let saved = saved.clone();
                let dialog_id = dialog_id.clone();
                dialog
                    .title("Charger un graphe")
                    .child(DialogContent::new().child(
                        div().child("Le graphe à l'écran sera remplacé par celui du fichier, et l'historique Annuler/Rétablir sera perdu. Continuer ?"),
                    ))
                    .footer(
                        DialogFooter::new()
                            .child(DialogClose::new().trigger(|button: Button| button.label("Annuler")))
                            .child(
                                Button::new("confirm-load").label("Charger").on_click(
                                    move |_, window, cx| {
                                        if let Some(id) = *dialog_id.borrow() {
                                            window.close_dialog_by_id(id, cx);
                                        }
                                        if let Some(saved) = saved.borrow_mut().take() {
                                            let _ = host.update(cx, |this, cx| {
                                                this.replace_with_loaded_graph(saved, window, cx);
                                            });
                                        }
                                    },
                                ),
                            ),
                    )
            }
        });
        *dialog_id.borrow_mut() = Some(id);
    }

    /// Swap the current graph for the loaded one. `replace_graph` validates
    /// the snapshot and purges undo/redo; the saved view state is then
    /// restored (falling back to fit_view when it no longer matches) and the
    /// search field is cleared so no stale filter hides loaded nodes.
    pub(crate) fn replace_with_loaded_graph(
        &mut self,
        saved: SavedGraph,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = saved.view().cloned();
        let mut graph = saved.into_graph();
        // Save files written under older port rules carry stale connectors;
        // bring them in line with the current per-node-type rules.
        migrate_operation_ports(&mut graph);
        let result = self.entity_graph_store.update(cx, |store, cx| {
            let result = store.replace_graph(graph);
            // Save files may carry stale group titles or member lists:
            // recompute membership and titles geometrically.
            sync_group_memberships(store);
            cx.notify();
            cx.refresh_windows();
            result
        });
        if let Err(error) = result {
            eprintln!("Impossible de charger le graphe: {error}");
            show_message_dialog(
                window,
                cx,
                "Impossible de charger le graphe",
                vec![error.to_string()],
            );
            return;
        }
        let restored = view.is_some_and(|view| {
            self.canvas.update(cx, |canvas, cx| {
                canvas.try_restore_view_state(&view, window, cx).is_ok()
            })
        });
        if !restored {
            self.fit_view(window, cx);
        }
        self.clear_search(window, cx);
        cx.notify();
        cx.refresh_windows();
    }

    /// The "Process" button of an operation node: run the operation's action
    /// on its source files. Creation Dxf (also "DXF" on a part: same command),
    /// Creation STEP and Creation Liste à plat have actions; the other kinds
    /// show a not-yet-implemented notice.
    pub(crate) fn process_operation(&mut self, node: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        let data = self
            .entity_graph_store
            .read(cx)
            .graph()
            .nodes
            .get(&node)
            .map(|node| node.data.clone());
        let Some(NodeData::Operation {
            label,
            source_paths,
            printer_a4_a3,
            printer_a2_a0,
            ..
        }) = data
        else {
            return;
        };
        match OperationKind::from_label(&label) {
            Some(OperationKind::Dxf) | Some(OperationKind::DxfCreation) => {
                self.process_dxf_creation(node, &source_paths, window, cx);
            }
            Some(OperationKind::Step) => {
                self.process_step_creation(node, &source_paths, window, cx);
            }
            Some(OperationKind::Print) => {
                self.process_print(
                    node,
                    &source_paths,
                    printer_a4_a3.as_deref(),
                    printer_a2_a0.as_deref(),
                    window,
                    cx,
                );
            }
            Some(OperationKind::Pdf) => {
                self.process_pdf_export(node, &source_paths, window, cx);
            }
            Some(OperationKind::FlatListCreation) => {
                self.process_flat_parts_list(node, window, cx);
            }
            Some(OperationKind::Plans) => {
                self.process_plans(node, &source_paths, window, cx);
            }
            Some(OperationKind::MissingPlans) => {
                self.process_missing_plans(node, window, cx);
            }
            _ => show_message_dialog(
                window,
                cx,
                "Opération non implémentée",
                vec![format!("L'opération « {label} » n'est pas encore implémentée.")],
            ),
        }
    }

    /// Stage message of a running operation node, if any. Read by the node
    /// renderer to show the operation's progress on its card.
    pub(crate) fn operation_stage(&self, node: NodeId) -> Option<&str> {
        self.operation_stages.get(&node).map(String::as_str)
    }

    /// Publish a new stage message for a running operation node and repaint.
    pub(crate) fn set_operation_stage(
        &mut self,
        node: NodeId,
        stage: String,
        cx: &mut Context<Self>,
    ) {
        self.operation_stages.insert(node, stage);
        cx.notify();
        cx.refresh_windows();
    }

    /// Clear a finished operation node's stage message and repaint.
    pub(crate) fn clear_operation_stage(&mut self, node: NodeId, cx: &mut Context<Self>) {
        self.operation_stages.remove(&node);
        cx.notify();
        cx.refresh_windows();
    }

    /// Launch the flat-pattern DXF creation of an assembly operation: collect
    /// the sheet-metal component paths under the operation's source node,
    /// then run the COM export on a worker thread while the node's card
    /// shows the current stage, and report the outcome.
    fn process_dxf_creation(
        &mut self,
        node: NodeId,
        source_paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One run at a time per operation node: while a run is in flight the
        // card shows its stage instead of the Process button.
        if self.operation_stage(node).is_some() {
            return;
        }
        let Some(assembly_path) = source_paths.first() else {
            return;
        };
        let assembly_path = assembly_path.to_string_lossy().into_owned();
        let (sheet_metal_paths, quantity_rows) = {
            let store = self.entity_graph_store.read(cx);
            let graph = store.graph();
            (
                sheet_metal_paths_under(graph, node),
                sheet_metal_quantity_rows_under(graph, node),
            )
        };
        if sheet_metal_paths.is_empty() {
            show_message_dialog(
                window,
                cx,
                "Creation Dxf",
                vec!["Aucune pièce de tôlerie trouvée sous le nœud source de cette opération."
                    .to_owned()],
            );
            return;
        }
        // Immediate feedback on click, before the worker even starts.
        self.set_operation_stage(node, "Démarrage…".to_owned(), cx);
        let host = cx.entity().downgrade();
        let progress = Arc::new(Mutex::new(OperationRunProgress {
            stage: String::new(),
            finished: false,
        }));
        let worker_progress = progress.clone();
        window
            .spawn(cx, async move |cx| {
                // One synchronous block on one worker thread: the COM
                // apartment, connection, export and shutdown all happen
                // there, so no COM object ever crosses a thread boundary.
                // Stage messages cross to the UI through the shared progress.
                let worker = cx.background_executor().spawn(async move {
                    let result = run_dxf_creation(
                        &assembly_path,
                        &sheet_metal_paths,
                        quantity_rows,
                        |stage| {
                            worker_progress.lock().unwrap().stage = stage.to_owned();
                        },
                    );
                    worker_progress.lock().unwrap().finished = true;
                    result
                });
                // Forward the worker's stage messages to the node's card
                // while the export runs.
                let mut last_stage = String::new();
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(150))
                        .await;
                    let (stage, finished) = {
                        let state = progress.lock().unwrap();
                        (state.stage.clone(), state.finished)
                    };
                    if finished {
                        break;
                    }
                    if !stage.is_empty() && stage != last_stage {
                        last_stage = stage.clone();
                        let _ = cx.update(|_, cx| {
                            let _ = host.update(cx, |this, cx| {
                                this.set_operation_stage(node, stage, cx);
                            });
                        });
                    }
                }
                let result = worker.await;
                let _ = cx.update(|window, cx| {
                    let _ = host.update(cx, |this, cx| {
                        this.clear_operation_stage(node, cx);
                        this.on_dxf_creation_finished(result, window, cx);
                    });
                });
            })
            .detach();
    }

    /// Report a finished DXF creation: success summary (output folder,
    /// export count, per-file failures) or the error message.
    fn on_dxf_creation_finished(
        &mut self,
        result: Result<DxfCreationOutcome, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(outcome) => {
                let mut lines = vec![format!(
                    "{} fichier(s) exporté(s) vers « {} ».",
                    outcome.exported,
                    outcome.output_directory.display()
                )];
                match &outcome.quantity_excel {
                    Ok(path) => lines.push(format!(
                        "Récapitulatif des quantités : « {} ».",
                        path.display()
                    )),
                    Err(error) => {
                        lines.push(format!("Récapitulatif des quantités non écrit : {error}"));
                    }
                }
                if !outcome.failures.is_empty() {
                    lines.push("Échecs :".to_owned());
                    lines.extend(outcome.failures);
                }
                if self.show_after_operation {
                    // Open the recap workbook and the output folder — never
                    // the DXF files themselves.
                    if let Ok(excel) = &outcome.quantity_excel {
                        open_with_os(excel);
                    }
                    open_with_os(&outcome.output_directory);
                }
                show_message_dialog(window, cx, "Creation Dxf terminée", lines);
            }
            Err(error) => {
                eprintln!("Creation Dxf impossible : {error}");
                show_message_dialog(window, cx, "Creation Dxf impossible", vec![error]);
            }
        }
        cx.notify();
    }

    /// Launch the STEP creation of an operation node: export each source file
    /// to STEP AP214 next to its source, on a worker thread while the node's
    /// card shows the current stage, then report the outcome.
    fn process_step_creation(
        &mut self,
        node: NodeId,
        source_paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One run at a time per operation node: while a run is in flight the
        // card shows its stage instead of the Process button.
        if self.operation_stage(node).is_some() || source_paths.is_empty() {
            return;
        }
        let file_paths: Vec<String> = source_paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        // Immediate feedback on click, before the worker even starts.
        self.set_operation_stage(node, "Démarrage…".to_owned(), cx);
        let host = cx.entity().downgrade();
        let progress = Arc::new(Mutex::new(OperationRunProgress {
            stage: String::new(),
            finished: false,
        }));
        let worker_progress = progress.clone();
        window
            .spawn(cx, async move |cx| {
                // One synchronous block on one worker thread: the COM
                // apartment, connection, export and shutdown all happen
                // there, so no COM object ever crosses a thread boundary.
                // Stage messages cross to the UI through the shared progress.
                let worker = cx.background_executor().spawn(async move {
                    let result = run_step_creation(&file_paths, |stage| {
                        worker_progress.lock().unwrap().stage = stage.to_owned();
                    });
                    worker_progress.lock().unwrap().finished = true;
                    result
                });
                // Forward the worker's stage messages to the node's card
                // while the export runs.
                let mut last_stage = String::new();
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(150))
                        .await;
                    let (stage, finished) = {
                        let state = progress.lock().unwrap();
                        (state.stage.clone(), state.finished)
                    };
                    if finished {
                        break;
                    }
                    if !stage.is_empty() && stage != last_stage {
                        last_stage = stage.clone();
                        let _ = cx.update(|_, cx| {
                            let _ = host.update(cx, |this, cx| {
                                this.set_operation_stage(node, stage, cx);
                            });
                        });
                    }
                }
                let result = worker.await;
                let _ = cx.update(|window, cx| {
                    let _ = host.update(cx, |this, cx| {
                        this.clear_operation_stage(node, cx);
                        this.on_step_creation_finished(result, window, cx);
                    });
                });
            })
            .detach();
    }

    /// Report a finished STEP creation: export count and per-file failures,
    /// or the error message.
    fn on_step_creation_finished(
        &mut self,
        result: Result<StepCreationOutcome, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(outcome) => {
                let mut lines = vec![format!(
                    "{} fichier(s) exporté(s) en STEP AP214 à côté des fichiers sources.",
                    outcome.exported
                )];
                if !outcome.failures.is_empty() {
                    lines.push("Échecs :".to_owned());
                    lines.extend(outcome.failures);
                }
                show_message_dialog(window, cx, "Creation STEP terminée", lines);
            }
            Err(error) => {
                eprintln!("Creation STEP impossible : {error}");
                show_message_dialog(window, cx, "Creation STEP impossible", vec![error]);
            }
        }
        cx.notify();
    }

    /// Launch the printing of the operation's source drawings: each plan
    /// goes to the printer picked for its paper format in the node's two
    /// comboboxes (A4-A3 / A2-A1-A0). The COM run happens on a worker thread
    /// while the card shows the current stage, and the outcome is reported.
    fn process_print(
        &mut self,
        node: NodeId,
        source_paths: &[PathBuf],
        printer_a4_a3: Option<&str>,
        printer_a2_a0: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One run at a time per operation node: while a run is in flight the
        // card shows its stage instead of the Process button.
        if self.operation_stage(node).is_some() || source_paths.is_empty() {
            return;
        }
        if printer_a4_a3.is_none() && printer_a2_a0.is_none() {
            show_message_dialog(
                window,
                cx,
                "Impression impossible",
                vec![(
                    "Choisissez d'abord une imprimante dans les combobox du nœud (A4-A3 et/ou A2-A1-A0)."
                        .to_owned()
                )],
            );
            return;
        }
        let file_paths: Vec<String> = source_paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let printer_a4_a3 = printer_a4_a3.map(str::to_owned);
        let printer_a2_a0 = printer_a2_a0.map(str::to_owned);
        // Immediate feedback on click, before the worker even starts.
        self.set_operation_stage(node, "Démarrage…".to_owned(), cx);
        let host = cx.entity().downgrade();
        let progress = Arc::new(Mutex::new(OperationRunProgress {
            stage: String::new(),
            finished: false,
        }));
        let worker_progress = progress.clone();
        window
            .spawn(cx, async move |cx| {
                // One synchronous block on one worker thread: the COM
                // apartment, connection, printing and shutdown all happen
                // there, so no COM object ever crosses a thread boundary.
                // Stage messages cross to the UI through the shared progress.
                let worker = cx.background_executor().spawn(async move {
                    let result = run_print_drawings(
                        &file_paths,
                        printer_a4_a3.as_deref(),
                        printer_a2_a0.as_deref(),
                        |stage| {
                            worker_progress.lock().unwrap().stage = stage.to_owned();
                        },
                    );
                    worker_progress.lock().unwrap().finished = true;
                    result
                });
                // Forward the worker's stage messages to the node's card
                // while the printing runs.
                let mut last_stage = String::new();
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(150))
                        .await;
                    let (stage, finished) = {
                        let state = progress.lock().unwrap();
                        (state.stage.clone(), state.finished)
                    };
                    if finished {
                        break;
                    }
                    if !stage.is_empty() && stage != last_stage {
                        last_stage = stage.clone();
                        let _ = cx.update(|_, cx| {
                            let _ = host.update(cx, |this, cx| {
                                this.set_operation_stage(node, stage, cx);
                            });
                        });
                    }
                }
                let result = worker.await;
                let _ = cx.update(|window, cx| {
                    let _ = host.update(cx, |this, cx| {
                        this.clear_operation_stage(node, cx);
                        this.on_print_finished(result, window, cx);
                    });
                });
            })
            .detach();
    }

    /// Report a finished print run: printed count and per-file failures, or
    /// the error message. Nothing is opened afterwards: a print run creates
    /// no file, so the "Afficher après opération" checkbox has nothing to do.
    fn on_print_finished(
        &mut self,
        result: Result<PrintOutcome, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(outcome) => {
                let mut lines = vec![format!("{} plan(s) imprimé(s).", outcome.printed)];
                if !outcome.failures.is_empty() {
                    lines.push("Échecs :".to_owned());
                    lines.extend(outcome.failures);
                }
                show_message_dialog(window, cx, "Impression terminée", lines);
            }
            Err(error) => {
                eprintln!("Impression impossible : {error}");
                show_message_dialog(window, cx, "Impression impossible", vec![error]);
            }
        }
        cx.notify();
    }

    /// Launch the PDF export of the operation's source drawings: each plan
    /// is saved as PDF next to its source file through SolidWorks' save-as.
    /// The COM run happens on a worker thread while the card shows the
    /// current stage, and the outcome is reported.
    fn process_pdf_export(
        &mut self,
        node: NodeId,
        source_paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One run at a time per operation node: while a run is in flight the
        // card shows its stage instead of the Process button.
        if self.operation_stage(node).is_some() || source_paths.is_empty() {
            return;
        }
        let file_paths: Vec<String> = source_paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        // Immediate feedback on click, before the worker even starts.
        self.set_operation_stage(node, "Démarrage…".to_owned(), cx);
        let host = cx.entity().downgrade();
        let progress = Arc::new(Mutex::new(OperationRunProgress {
            stage: String::new(),
            finished: false,
        }));
        let worker_progress = progress.clone();
        window
            .spawn(cx, async move |cx| {
                // One synchronous block on one worker thread: the COM
                // apartment, connection, export and shutdown all happen
                // there, so no COM object ever crosses a thread boundary.
                // Stage messages cross to the UI through the shared progress.
                let worker = cx.background_executor().spawn(async move {
                    let result = run_pdf_export(&file_paths, |stage| {
                        worker_progress.lock().unwrap().stage = stage.to_owned();
                    });
                    worker_progress.lock().unwrap().finished = true;
                    result
                });
                // Forward the worker's stage messages to the node's card
                // while the export runs.
                let mut last_stage = String::new();
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(150))
                        .await;
                    let (stage, finished) = {
                        let state = progress.lock().unwrap();
                        (state.stage.clone(), state.finished)
                    };
                    if finished {
                        break;
                    }
                    if !stage.is_empty() && stage != last_stage {
                        last_stage = stage.clone();
                        let _ = cx.update(|_, cx| {
                            let _ = host.update(cx, |this, cx| {
                                this.set_operation_stage(node, stage, cx);
                            });
                        });
                    }
                }
                let result = worker.await;
                let _ = cx.update(|window, cx| {
                    let _ = host.update(cx, |this, cx| {
                        this.clear_operation_stage(node, cx);
                        this.on_pdf_export_finished(result, window, cx);
                    });
                });
            })
            .detach();
    }

    /// Report a finished PDF export: exported count and per-file failures,
    /// or the error message. The created PDFs are not opened afterwards:
    /// like the DXF files, they are left for the user to browse.
    fn on_pdf_export_finished(
        &mut self,
        result: Result<PdfOutcome, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(outcome) => {
                let mut lines = vec![format!(
                    "{} fichier(s) exporté(s) en PDF à côté des fichiers sources.",
                    outcome.exported
                )];
                if !outcome.failures.is_empty() {
                    lines.push("Échecs :".to_owned());
                    lines.extend(outcome.failures);
                }
                show_message_dialog(window, cx, "Export PDF terminé", lines);
            }
            Err(error) => {
                eprintln!("Export PDF impossible : {error}");
                show_message_dialog(window, cx, "Export PDF impossible", vec![error]);
            }
        }
        cx.notify();
    }

    /// Launch the flat parts list: collect the rows from the graph nodes,
    /// ask where to save the Excel workbook, then write it on a worker
    /// thread and report the outcome. No SolidWorks automation involved.
    /// Launch the flat parts list extraction for an operation node: rows are
    /// collected from the operation's source scope only — the assembly or
    /// group the operation was wired from, with its branch descendants and
    /// container members — never from the whole graph.
    fn process_flat_parts_list(&mut self, node: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        let rows = {
            let store = self.entity_graph_store.read(cx);
            let graph = store.graph();
            match graph
                .edges
                .values()
                .find(|edge| edge.target == node)
                .map(|edge| edge.source)
            {
                Some(source) => collect_flat_part_rows_from(
                    operation_scope(graph, source)
                        .iter()
                        .filter_map(|id| graph.nodes.get(id)),
                ),
                None => Vec::new(),
            }
        };
        if rows.is_empty() {
            show_message_dialog(
                window,
                cx,
                "Extraction à plat",
                vec!["Aucune pièce dans la source de cette opération.".to_owned()],
            );
            return;
        }
        let row_count = rows.len();
        let directory = std::env::current_dir().unwrap_or_default();
        let receiver = cx.prompt_for_new_path(&directory, Some("liste_pieces_a_plat.xlsx"));
        let host = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let Ok(Ok(Some(path))) = receiver.await else {
                    return;
                };
                let result = cx
                    .background_executor()
                    .spawn(async move { write_flat_parts_excel(&rows, &path).map(|_| path) })
                    .await;
                let _ = cx.update(|window, cx| {
                    let _ = host.update(cx, |this, cx| {
                        this.on_flat_parts_list_finished(result, row_count, window, cx);
                    });
                });
            })
            .detach();
    }

    /// Report a finished flat parts list: the written file and row count, or
    /// the error message.
    fn on_flat_parts_list_finished(
        &mut self,
        result: Result<PathBuf, String>,
        row_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(path) => {
                show_message_dialog(
                    window,
                    cx,
                    "Extraction à plat terminée",
                    vec![format!(
                        "{row_count} référence(s) écrite(s) dans « {} ».",
                        path.display()
                    )],
                );
                if self.show_after_operation {
                    open_with_os(&path);
                }
            }
            Err(error) => {
                eprintln!("Extraction à plat impossible : {error}");
                show_message_dialog(window, cx, "Extraction à plat impossible", vec![error]);
            }
        }
        cx.notify();
    }

    /// Launch the missing-plans list of a Plans operation: collect the parts
    /// and assemblies of the searched source scope, keep the ones whose file
    /// has no drawing (.slddrw) sharing its name on disk, ask where to save
    /// the Excel workbook, then write it on a worker thread and report the
    /// outcome. The on-disk check runs off the UI thread: one directory
    /// listing per candidate file.
    fn process_missing_plans(&mut self, node: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        let candidates = {
            let store = self.entity_graph_store.read(cx);
            let graph = store.graph();
            collect_missing_plan_candidates_from(
                operation_document_scope(graph, node)
                    .iter()
                    .filter_map(|id| graph.nodes.get(id)),
            )
        };
        if candidates.is_empty() {
            show_message_dialog(
                window,
                cx,
                "Liste des plans manquant",
                vec!["Aucune pièce ou assemblage dans la source de cette opération.".to_owned()],
            );
            return;
        }
        let host = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let rows = cx
                    .background_executor()
                    .spawn(async move {
                        missing_plan_rows(candidates, |path| !find_plan_files(path).is_empty())
                    })
                    .await;
                let _ = cx.update(|window, cx| {
                    let _ = host.update(cx, |this, cx| {
                        this.prompt_missing_plans_save(rows, window, cx);
                    });
                });
            })
            .detach();
    }

    /// Ask where to save the missing-plans workbook once the on-disk plan
    /// check has finished, then write it on a worker thread and report the
    /// outcome.
    fn prompt_missing_plans_save(
        &mut self,
        rows: Vec<MissingPlanRow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if rows.is_empty() {
            show_message_dialog(
                window,
                cx,
                "Liste des plans manquant",
                vec!["Tous les fichiers de la source ont un plan.".to_owned()],
            );
            return;
        }
        let row_count = rows.len();
        let directory = std::env::current_dir().unwrap_or_default();
        let receiver = cx.prompt_for_new_path(&directory, Some("plans_manquants.xlsx"));
        let host = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let Ok(Ok(Some(path))) = receiver.await else {
                    return;
                };
                let result = cx
                    .background_executor()
                    .spawn(async move { write_missing_plans_excel(&rows, &path).map(|_| path) })
                    .await;
                let _ = cx.update(|window, cx| {
                    let _ = host.update(cx, |this, cx| {
                        this.on_missing_plans_finished(result, row_count, window, cx);
                    });
                });
            })
            .detach();
    }

    /// Report a finished missing-plans list: the written file and row count,
    /// or the error message.
    fn on_missing_plans_finished(
        &mut self,
        result: Result<PathBuf, String>,
        row_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(path) => {
                show_message_dialog(
                    window,
                    cx,
                    "Liste des plans manquant terminée",
                    vec![format!(
                        "{row_count} fichier(s) sans plan écrit(s) dans « {} ».",
                        path.display()
                    )],
                );
                if self.show_after_operation {
                    open_with_os(&path);
                }
            }
            Err(error) => {
                eprintln!("Liste des plans manquant impossible : {error}");
                show_message_dialog(
                    window,
                    cx,
                    "Liste des plans manquant impossible",
                    vec![error],
                );
            }
        }
        cx.notify();
    }

    /// Run the Plans operation: search the drawings (.slddrw) sharing each
    /// source file's name in the same directory, attach the found plans as
    /// child nodes of the operation node, and confirm what was found.
    fn process_plans(
        &mut self,
        node: NodeId,
        source_paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One search per source file, deduplicated case-insensitively so two
        // sources cannot attach the same drawing twice.
        let mut seen = HashSet::new();
        let mut found: Vec<PathBuf> = Vec::new();
        for path in source_paths {
            for plan in find_plan_files(path) {
                if seen.insert(plan.to_string_lossy().to_lowercase()) {
                    found.push(plan);
                }
            }
        }
        if found.is_empty() {
            show_message_dialog(
                window,
                cx,
                "Recherche des plans",
                vec![
                    "Aucun plan (.slddrw) portant le même nom qu'un fichier source de cette opération."
                        .to_owned(),
                ],
            );
            return;
        }
        // Skip the plans already attached to this operation: clicking
        // Process again must not duplicate them.
        let already_attached: HashSet<String> = {
            let store = self.entity_graph_store.read(cx);
            store
                .graph()
                .nodes
                .values()
                .filter(|candidate| candidate.branch_parent == Some(node))
                .filter_map(|candidate| match &candidate.data {
                    NodeData::Plan { path } => Some(path.to_string_lossy().to_lowercase()),
                    _ => None,
                })
                .collect()
        };
        let plans: Vec<PathBuf> = found
            .into_iter()
            .filter(|path| !already_attached.contains(&path.to_string_lossy().to_lowercase()))
            .collect();
        if plans.is_empty() {
            show_message_dialog(
                window,
                cx,
                "Recherche des plans",
                vec!["Les plans trouvés sont déjà rattachés à cette opération.".to_owned()],
            );
            return;
        }
        self.attach_plan_nodes(node, &plans, cx);
        let mut lines = vec![format!(
            "{} plan(s) trouvé(s), rattaché(s) comme enfant(s) du nœud de l'opération :",
            plans.len()
        )];
        lines.extend(plans.iter().map(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned())
        }));
        show_message_dialog(window, cx, "Recherche des plans", lines);
    }

    /// Attach found plan files as branch children of the operation node: a
    /// column of plan cards to its right, shifted down as a block when it
    /// would collide with existing nodes. One undoable transaction.
    fn attach_plan_nodes(&mut self, operation: NodeId, plans: &[PathBuf], cx: &mut Context<Self>) {
        // Read the placement inputs before the transaction borrows the store.
        let placement = {
            let store = self.entity_graph_store.read(cx);
            store.graph().nodes.get(&operation).map(|node| {
                (
                    CanvasPoint::new(
                        node.pos.x + OPERATION_NODE_WIDTH + BOM_HORIZONTAL_GAP,
                        node.pos.y,
                    ),
                    collision_obstacles(store),
                )
            })
        };
        let Some((origin, obstacles)) = placement else {
            return;
        };
        let result = self.entity_graph_store.update(cx, |store, cx| {
            let result = store.transaction(|transaction| {
                let column_height = plans.len() as f32 * SOLIDWORKS_NODE_HEIGHT
                    + plans.len().saturating_sub(1) as f32 * BOM_VERTICAL_GAP;
                let shift = downward_shift_to_clear(
                    (origin.x, origin.y, SOLIDWORKS_NODE_WIDTH, column_height),
                    &obstacles,
                    BOM_VERTICAL_GAP,
                );
                for (index, path) in plans.iter().enumerate() {
                    let position = CanvasPoint::new(
                        origin.x,
                        origin.y
                            + shift
                            + index as f32 * (SOLIDWORKS_NODE_HEIGHT + BOM_VERTICAL_GAP),
                    );
                    let plan = Node::new("plan", position, NodeData::Plan { path: path.clone() })
                        .with_fixed_size(CanvasSize::new(
                            SOLIDWORKS_NODE_WIDTH,
                            SOLIDWORKS_NODE_HEIGHT,
                        ))
                        .with_branch_parent(operation, index as i64)
                        .with_branch_connector(
                            BranchConnectorStyle::new().with_route(EdgeRoute::fork_spine()),
                        );
                    transaction.add_node_with_ports(plan, file_node_ports(NodeId::new()))?;
                }
                Ok(())
            });
            if result.is_ok() {
                // App-driven mutation: keep group titles and memberships in
                // sync, like the import and delete paths do.
                sync_group_memberships(store);
            }
            cx.notify();
            result
        });
        if let Err(error) = result {
            eprintln!("Impossible de rattacher les plans : {error}");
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
        let Some(file_kind) = SolidWorksFileKind::from_path(&path) else {
            return;
        };

        let requested = position.unwrap_or(CanvasPoint { x: 50.0, y: 50.0 });
        // A newly opened file must not land on top of the nodes already on
        // the canvas: shift it down until its card clears them, children
        // included (the BOM layout gets the same treatment in add_bom_nodes).
        let position = free_import_position(self.entity_graph_store.read(cx), requested);
        let Some(node_id) = self.entity_graph_store.update(cx, |store, cx| {
            // Assemblies carry both operations connectors, parts and
            // drawings the purple one only.
            let ports = if matches!(file_kind, SolidWorksFileKind::Assembly) {
                assembly_node_ports(NodeId::new()).to_vec()
            } else {
                file_node_ports(NodeId::new()).to_vec()
            };
            let node_id = match store.add_node_with_ports(
                Node::new("solidworks_input", position, NodeData::input(path.clone()))
                    .with_fixed_size(CanvasSize::new(
                        SOLIDWORKS_NODE_WIDTH,
                        SOLIDWORKS_NODE_HEIGHT,
                    )),
                ports,
            ) {
                Ok(node_id) => node_id,
                Err(error) => {
                    eprintln!("Impossible d'importer le fichier: {}", error);
                    return None;
                }
            };
            // The new node may land inside a group frame: re-derive
            // membership and titles geometrically.
            sync_group_memberships(store);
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
                            let info = sw_file_direct_acces::part_info_from_path(&extraction_path)
                                .unwrap_or_default();
                            match read_assembly_deep(&extraction_path) {
                                Ok(assembly) => {
                                    let properties = assembly.properties.clone();
                                    Ok((properties, info.sheet_metal, Some(assembly)))
                                }
                                Err(error) => {
                                    eprintln!(
                                        "Impossible de charger la nomenclature de {}: {}",
                                        extraction_path.display(),
                                        error
                                    );
                                    Ok((info.custom_properties, info.sheet_metal, None))
                                }
                            }
                        }
                        _ => sw_file_direct_acces::part_info_from_path(&extraction_path)
                            .map(|info| (info.custom_properties, info.sheet_metal, None))
                            .map_err(|error| error.to_string()),
                    }
                })
                .await;

            let (properties, sheet_metal, assembly) = match result {
                Ok(result) => result,
                Err(error) => {
                    eprintln!(
                        "Impossible de charger les propriétés de {}: {}",
                        loaded_path.display(),
                        error
                    );
                    (
                        CustomProperties::new(),
                        sw_file_direct_acces::SheetMetalInfo::default(),
                        None,
                    )
                }
            };

            if let Some(this) = this.upgrade() {
                this.update(cx, |_this, cx| {
                    let result = graph_store.update(cx, |store, cx| {
                        let result = store.update_node_data(node_id, |data| {
                            data.set_properties(properties);
                            data.set_sheet_metal(sheet_metal);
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
                        // BOM children may land inside a group frame.
                        sync_group_memberships(store);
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
            NodeData::SolidWorksInput {
                properties,
                sheet_metal,
                ..
            }
            | NodeData::BomComponent {
                properties,
                sheet_metal,
                ..
            } => Some((properties.clone(), sheet_metal.clone())),
            NodeData::Operation { .. } | NodeData::Group { .. } | NodeData::Plan { .. } => None,
        })
    } else {
        None
    };
    let has_children = single
        && graph
            .nodes
            .values()
            .any(|node| node.branch_parent == Some(nodes[0]));
    // The reload action re-reads an assembly file and rebuilds its children:
    // a single assembly node (file node or BOM sub-assembly) that has children.
    let reloadable = has_children
        && graph
            .nodes
            .get(&nodes[0])
            .is_some_and(|node| node.data.reloadable_assembly_path().is_some());
    // The fold item names the action it performs: "Pliage" while the branch
    // is open, "Dépliage" once it is folded.
    let folded = single && host.upgrade().is_some_and(|editor| {
        let canvas = editor.read(cx).canvas.clone();
        let canvas = canvas.read(cx);
        canvas.engine().view().is_collapsed(nodes[0])
    });
    let fold_label = if folded { "Dépliage" } else { "Pliage" };
    // The fold icon follows the tree convention rather than the action:
    // chevron down while the branch is open, chevron right once folded.
    let fold_icon = if folded {
        IconName::ChevronRight
    } else {
        IconName::ChevronDown
    };
    // (id, icon, accessibility name — also the tooltip text —, enabled,
    // action). Icons are Lucide SVGs (gpui_kit::assets::IconName), rendered
    // at the button's text size and tinted with its ink color, like the top
    // strip. Accessibility names stay unchanged for tests and screen
    // readers. The open action targets a single file node (part, assembly,
    // drawing, attached plan) with a real document path.
    let openable = single
        && graph
            .nodes
            .get(&nodes[0])
            .is_some_and(|node| node.data.openable_file_path().is_some());
    let items: [(&str, IconName, &str, bool, SelectionBarAction); 6] = [
        (
            "properties",
            IconName::Settings,
            "Propriétés",
            properties.is_some(),
            SelectionBarAction::Properties,
        ),
        (
            "open",
            IconName::ExternalLink,
            "Ouvrir",
            openable,
            SelectionBarAction::Open,
        ),
        (
            "reload",
            IconName::RefreshCw,
            "Recharger les enfants",
            reloadable,
            SelectionBarAction::ReloadChildren,
        ),
        (
            "fold",
            fold_icon,
            fold_label,
            has_children,
            SelectionBarAction::ToggleFold,
        ),
        // Grouping needs at least two nodes; the frame it creates carries the
        // purple operations port, so a grouped operation applies to every
        // member file.
        (
            "group",
            IconName::Group,
            "Grouper",
            nodes.len() >= 2,
            SelectionBarAction::Group,
        ),
        (
            "delete",
            IconName::Trash,
            "Supprimer",
            true,
            SelectionBarAction::Delete,
        ),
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
        .children(items.into_iter().map(|(id, icon, aria, enabled, action)| {
            let host = host.clone();
            let hover_host = host.clone();
            let nodes = nodes.clone();
            let properties = properties.clone();
            let button = div()
                .id(format!("selection-bar-{id}"))
                .test_support()
                .aria_label(aria)
                .h(px(24.0))
                .w(px(24.0))
                .rounded(px(5.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(16.0))
                .font_medium()
                .text_color(text)
                .whitespace_nowrap()
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_hover(move |hovered, _, cx| {
                    let _ = hover_host.update(cx, |this, cx| {
                        if *hovered {
                            this.hovered_selection_label = Some(aria.to_owned());
                        } else if this.hovered_selection_label.as_deref() == Some(aria) {
                            this.hovered_selection_label = None;
                        }
                        cx.notify();
                    });
                })
                .child(icon);
            if enabled {
                button.on_click(move |_, window, cx| {
                    let _ = host.update(cx, |this, cx| match action {
                        SelectionBarAction::Properties => {
                            if let Some((properties, sheet_metal)) = properties.clone() {
                                this.show_node_properties(properties, sheet_metal, window, cx);
                            }
                        }
                        SelectionBarAction::Open => {
                            if let [node] = nodes.as_slice() {
                                this.open_file_in_solidworks(*node, window, cx);
                            }
                        }
                        SelectionBarAction::ReloadChildren => {
                            if let [node] = nodes.as_slice() {
                                this.reload_children(*node, window, cx);
                            }
                        }
                        SelectionBarAction::ToggleFold => {
                            if let [node] = nodes.as_slice() {
                                this.toggle_branch_collapsed(*node, window, cx);
                            }
                        }
                        SelectionBarAction::Group => {
                            this.group_nodes(&nodes, window, cx);
                        }
                        SelectionBarAction::Delete => {
                            this.delete_nodes(&nodes, &[], window, cx);
                        }
                    });
                })
            } else {
                button.opacity(0.4).cursor_default()
            }
        }))
}

/// Nodes matching every whitespace-separated term of the query, against the
/// display name, the source file paths and the kind labels — the same
/// all-terms-must-match rule as the study-canvas demo's `search_cards`.
pub(crate) fn search_nodes(graph: &Graph<NodeData, (), ()>, query: &str) -> Vec<NodeId> {
    let terms: Vec<String> = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .filter(|term| !term.is_empty())
        .collect();
    if terms.is_empty() {
        return Vec::new();
    }
    graph
        .nodes
        .values()
        .filter(|node| {
            let mut fields = vec![
                node.data.display_name().to_lowercase(),
                node.kind.to_lowercase(),
            ];
            fields.extend(
                node.data
                    .source_paths()
                    .iter()
                    .map(|path| path.to_string_lossy().to_lowercase()),
            );
            if let NodeData::BomComponent { is_assembly, .. } = &node.data {
                let label = NodeData::component_kind_label(
                    *is_assembly,
                    node.data.is_sheet_metal(),
                );
                fields.push(label.to_lowercase());
                // Accent-free twin so an unaccented query still matches.
                if label == "Tôle" {
                    fields.push("tole".to_owned());
                }
            }
            terms
                .iter()
                .all(|term| fields.iter().any(|field| field.contains(term.as_str())))
        })
        .map(|node| node.id)
        .collect()
}

/// Square top-strip button showing a large Lucide SVG icon instead of a text
/// label. The icon renders at the button's text size, tinted with its ink
/// color. The label lives in the tooltip rendered near the cursor while
/// hovered — the same mechanism as the selection bar buttons — and in the
/// aria label, which is what accessibility snapshots and tests match.
fn strip_icon_button(
    cx: &mut Context<SwFlowEditor>,
    id: &'static str,
    icon: IconName,
    tooltip: &'static str,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .w(px(32.0))
        .h(px(30.0))
        .flex()
        .items_center()
        .justify_center()
        .active(|style| style.bg(rgba(0x94a4dc58)))
        .rounded(px(6.0))
        .hover(|style| style.bg(hsla(0.62, 0.18, 0.22, 1.0)))
        .text_size(px(20.0))
        .line_height(px(20.0))
        .text_color(rgb(0x9FB3C8))
        .cursor_pointer()
        .aria_label(tooltip)
        .child(icon)
        .on_hover(cx.listener(move |this, hovered, _, cx| {
            if *hovered {
                this.hovered_selection_label = Some(tooltip.to_owned());
            } else if this.hovered_selection_label.as_deref() == Some(tooltip) {
                this.hovered_selection_label = None;
            }
            cx.notify();
        }))
}

impl Render for SwFlowEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (can_undo, can_redo) = {
            let store = self.entity_graph_store.read(cx);
            (store.can_undo(), store.can_redo())
        };
        let query = self.search_input.read(cx).value();
        let search_label = if query.trim().is_empty() {
            String::new()
        } else if self.search_hits == 0 {
            "Aucun résultat".to_owned()
        } else {
            format!(
                "{} résultat{}",
                self.search_hits,
                if self.search_hits > 1 { "s" } else { "" }
            )
        };
        let clear_search = (!query.trim().is_empty()).then(|| {
            strip_icon_button(cx, "clear-search", IconName::X, "Effacer la recherche").on_click(
                cx.listener(|this, _, window, cx| {
                    this.clear_search(window, cx);
                }),
            )
        });
        // Hairline separator between button groups, like the demo's strip.
        let separator = || div().flex_none().w(px(1.0)).h(px(16.0)).bg(rgba(0x8692ae38));
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::open_document))
            .on_action(cx.listener(Self::create_operation_node))
            .on_action(cx.listener(Self::select_operation_printer))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_action(cx.listener(Self::delete_selection))
            .on_action(cx.listener(Self::save_graph))
            .on_action(cx.listener(Self::load_graph))
            .on_drop(cx.listener(Self::on_file_dropped))
            .child(
                // The top strip, styled after the study-canvas demo's tool
                // strip: 40px dark band, hairline bottom border, 26px buttons.
                div()
                    .flex_none()
                    .h(px(40.0))
                    .border_b_1()
                    .border_color(rgba(0x8692ae38))
                    .bg(rgb(0x14171d))
                    .child(
                        div()
                            .id("tool-strip")
                            .size_full()
                            .flex()
                            .items_center()
                            .px(px(12.0))
                            .overflow_x_scroll()
                            .gap(px(6.0))
                            .child(
                                strip_icon_button(cx, "open-document", IconName::FilePlus, "Ouvrir un document…")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_document(&OpenDocument, window, cx);
                                    })),
                            )
                            .child(
                                strip_icon_button(cx, "load-graph", IconName::FolderOpen, "Charger un graphe…")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.load_graph(&LoadGraph, window, cx);
                                    })),
                            )
                            .child(
                                strip_icon_button(cx, "save-graph", IconName::Save, "Sauvegarder le graphe…")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_graph(&SaveGraph, window, cx);
                                    })),
                            )
                            .child(separator())
                            .child(
                                strip_icon_button(cx, "undo", IconName::Undo2, "Annuler")
                                    .opacity(if can_undo { 1.0 } else { 0.4 })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.undo(&Undo, window, cx);
                                    })),
                            )
                            .child(
                                strip_icon_button(cx, "redo", IconName::Redo2, "Rétablir")
                                    .opacity(if can_redo { 1.0 } else { 0.4 })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.redo(&Redo, window, cx);
                                    })),
                            )
                            .child(separator())
                            .child(
                                strip_icon_button(cx, "fit-view", IconName::Maximize, "Ajuster la vue")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.fit_view(window, cx);
                                    })),
                            )
                            .child(separator())
                            .child(
                                // Checkbox: dragging a parent carries its
                                // whole branch subtree when checked.
                                div()
                                    .id("move-children-with-parent")
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .px(px(7.0))
                                    .h(px(26.0))
                                    .rounded(px(6.0))
                                    .hover(|style| style.bg(hsla(0.62, 0.18, 0.22, 1.0)))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_move_children_with_parent(window, cx);
                                    }))
                                    .child(
                                        // The box: grey outline when
                                        // unchecked, accent outline and fill
                                        // when checked.
                                        div()
                                            .flex_none()
                                            .w(px(14.0))
                                            .h(px(14.0))
                                            .rounded(px(3.0))
                                            .border_1()
                                            .border_color(if self.move_children_with_parent {
                                                rgb(0x66B8F6)
                                            } else {
                                                rgb(0x9FB3C8)
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .children(self.move_children_with_parent.then(|| {
                                                div()
                                                    .w(px(8.0))
                                                    .h(px(8.0))
                                                    .rounded(px(2.0))
                                                    .bg(rgb(0x66B8F6))
                                            })),
                                    )
                                    .child(
                                        div()
                                            .whitespace_nowrap()
                                            // Same font and ink as the strip
                                            // buttons.
                                            .text_size(px(16.0))
                                            .line_height(px(16.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(0x9FB3C8))
                                            .child("Déplacer avec les enfants"),
                                    ),
                            )
                            .child(
                                // Checkbox: when an operation finishes, open
                                // the Excel workbooks and output folders it
                                // created with the OS default handler — but
                                // never the DXF files themselves.
                                div()
                                    .id("show-after-operation")
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .px(px(7.0))
                                    .h(px(26.0))
                                    .rounded(px(6.0))
                                    .hover(|style| style.bg(hsla(0.62, 0.18, 0.22, 1.0)))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_show_after_operation(window, cx);
                                    }))
                                    .child(
                                        div()
                                            .flex_none()
                                            .w(px(14.0))
                                            .h(px(14.0))
                                            .rounded(px(3.0))
                                            .border_1()
                                            .border_color(if self.show_after_operation {
                                                rgb(0x66B8F6)
                                            } else {
                                                rgb(0x9FB3C8)
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .children(self.show_after_operation.then(|| {
                                                div()
                                                    .w(px(8.0))
                                                    .h(px(8.0))
                                                    .rounded(px(2.0))
                                                    .bg(rgb(0x66B8F6))
                                            })),
                                    )
                                    .child(
                                        div()
                                            .whitespace_nowrap()
                                            // Same font and ink as the strip
                                            // buttons.
                                            .text_size(px(16.0))
                                            .line_height(px(16.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(rgb(0x9FB3C8))
                                            .child("Afficher après opération"),
                                    ),
                            )
                            .child(separator())
                            // Spacer pushing the search field to the right end
                            // of the strip.
                            .child(div().flex_1())
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .w(px(200.0))
                                            .h(px(26.0))
                                            .px(px(7.0))
                                            .rounded(px(5.0))
                                            .bg(hsla(0.62, 0.18, 0.22, 1.0))
                                            .line_height(px(16.0))
                                            // Typed text paints in the inherited text
                                            // color (black by default); the placeholder
                                            // and caret come from the projected editor
                                            // style below.
                                            .text_color(rgb(0x9FB3C8))
                                            .child(Input::new(&self.search_input)),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .whitespace_nowrap()
                                            // Same ink as the search text and placeholder.
                                            .text_size(px(16.0))
                                            .text_color(rgb(0x9FB3C8))
                                            .child(search_label),
                                    )
                                    .children(clear_search),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .child(self.canvas.clone()),
            )
            // Tooltip of the hovered selection bar button, rendered here
            // rather than inside the canvas overlay: jellyflow clips that
            // overlay to the bar bounds (overflow_hidden), which hides any
            // tooltip outside the bar. This one follows the cursor and
            // paints above the canvas.
            .children(self.hovered_selection_label.as_ref().map(|label| {
                let mouse = window.mouse_position();
                div()
                    .absolute()
                    .left(mouse.x + px(16.0))
                    .top(mouse.y + px(20.0))
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(hsla(0.62, 0.22, 0.33, 1.0))
                    .bg(hsla(0.62, 0.22, 0.16, 1.0))
                    .shadow_md()
                    .text_size(px(12.0))
                    .font_medium()
                    .text_color(hsla(0.61, 0.16, 0.93, 1.0))
                    .whitespace_nowrap()
                    .child(label.clone())
            }))
            // Open operation-creation menu, anchored at the drop point. The
            // text size is set here — the theme fixes none — so icons and
            // labels grow together, larger than the native menu's OS font.
            .children(self.operation_menu.as_ref().map(|(menu, position, _)| {
                div()
                    .text_size(px(15.))
                    .child(deferred(anchored().position(*position).child(menu.clone())))
            }))
            // Open printer-picker menu of a Print operation node, anchored at
            // the cursor like the operation-creation menu.
            .children(self.printer_menu.as_ref().map(|(menu, position, _)| {
                div()
                    .text_size(px(15.))
                    .child(deferred(anchored().position(*position).child(menu.clone())))
            }))
    }
}
