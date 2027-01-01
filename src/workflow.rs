use crate::flatlist::DxfQuantityRow;
use crate::node_data::{
    CustomProperties, NodeData, OperationKind, SolidWorksFileKind, description, group_title,
    part_number,
};
use jellyflow::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(crate) type CanvasStore = GraphStore<NodeData, (), ()>;

pub(crate) const INPUT_PORT_KEY: &str = "in";
pub(crate) const OUTPUT_PORT_KEY: &str = "out";
/// Operations connector for the source node only: the purple dot below the
/// hierarchy-side `out` dot. A wire dragged from it opens the operation menu
/// and the created operation node applies to the source node alone.
pub(crate) const OPERATION_PORT_KEY: &str = "op";
/// Operations connector for the source node and all its children: the orange
/// dot below the purple one. A wire dragged from it opens the same operation
/// menu, and the created (orange) operation node covers the source node's
/// whole branch lineage.
pub(crate) const OPERATION_ORANGE_PORT_KEY: &str = "op_orange";

/// True for the port keys that open the operation menu when a wire is
/// dropped from them: the purple and the orange operations connectors.
pub(crate) fn is_operation_port_key(key: &str) -> bool {
    key == OPERATION_PORT_KEY || key == OPERATION_ORANGE_PORT_KEY
}

/// Operation ports a node type carries: assemblies have both connectors
/// (purple for the node alone, orange for the node and its children), parts,
/// drawings and plans purple only, groups orange only. Operation nodes carry
/// none — except Plans operation nodes, whose orange connector opens grouped
/// operations on the children the operation attached.
fn desired_operation_ports(data: &NodeData) -> (bool, bool) {
    match data {
        NodeData::SolidWorksInput { file_kind, .. } => (
            true,
            matches!(file_kind, SolidWorksFileKind::Assembly),
        ),
        NodeData::BomComponent { is_assembly, .. } => (true, *is_assembly),
        NodeData::Group { .. } => (false, true),
        NodeData::Operation { label, .. } => (
            false,
            OperationKind::from_label(label) == Some(OperationKind::Plans),
        ),
        NodeData::Plan { .. } => (true, false),
    }
}

/// Ports of a file node that is not an assembly (part, drawing): the purple
/// operations connector only. The hierarchy-side dots stay on the card as
/// pure decoration — the derived branch lines attach at side centers, not at
/// ports — so dragging them moves the node instead of starting a wire.
pub(crate) fn file_node_ports(node: NodeId) -> [Port; 1] {
    [Port::new(node, OPERATION_PORT_KEY, PortDirection::Out).with_side(HandlePosition::Right)]
}

/// Ports of an assembly file node: both operations connectors, purple (node
/// alone) and orange (node + children).
pub(crate) fn assembly_node_ports(node: NodeId) -> [Port; 2] {
    [
        Port::new(node, OPERATION_PORT_KEY, PortDirection::Out).with_side(HandlePosition::Right),
        Port::new(node, OPERATION_ORANGE_PORT_KEY, PortDirection::Out)
            .with_side(HandlePosition::Right),
    ]
}

/// Ports of a group node: the orange operations connector only. A group
/// stands for all its members, so it carries no purple node-only connector.
/// It carries no hierarchy `in`/`out` ports either: membership links through
/// the node `container` field, not through ports, and a frame cannot parent
/// branch children.
pub(crate) fn workflow_ports(node: NodeId) -> [Port; 1] {
    [Port::new(node, OPERATION_ORANGE_PORT_KEY, PortDirection::Out)
        .with_side(HandlePosition::Right)]
}

/// Brings the operations ports of a loaded graph in line with
/// [`desired_operation_ports`]: missing ports are added, unexpected ones are
/// removed, and edges anchored to a removed port are re-anchored to the
/// node's remaining operations port. Save files written under older port
/// rules would otherwise load with stale connectors.
pub(crate) fn migrate_operation_ports(graph: &mut Graph<NodeData, (), ()>) {
    let mut additions: Vec<(NodeId, &'static str)> = Vec::new();
    let mut removals: Vec<(NodeId, PortId, &'static str)> = Vec::new();
    for (node_id, node) in &graph.nodes {
        let (want_purple, want_orange) = desired_operation_ports(&node.data);
        let purple = graph
            .ports
            .values()
            .find(|port| port.node == *node_id && port.key == OPERATION_PORT_KEY)
            .map(|port| port.id);
        let orange = graph
            .ports
            .values()
            .find(|port| port.node == *node_id && port.key == OPERATION_ORANGE_PORT_KEY)
            .map(|port| port.id);
        if want_purple && purple.is_none() {
            additions.push((*node_id, OPERATION_PORT_KEY));
        }
        if want_orange && orange.is_none() {
            additions.push((*node_id, OPERATION_ORANGE_PORT_KEY));
        }
        if !want_purple {
            if let Some(id) = purple {
                removals.push((*node_id, id, OPERATION_ORANGE_PORT_KEY));
            }
        }
        if !want_orange {
            if let Some(id) = orange {
                removals.push((*node_id, id, OPERATION_PORT_KEY));
            }
        }
        // Group frames carry no hierarchy ports: membership links through
        // the container field, and a frame cannot parent branch children.
        // Edges anchored there (none in practice) re-anchor to the orange
        // connector.
        if matches!(node.data, NodeData::Group { .. }) {
            for key in [INPUT_PORT_KEY, OUTPUT_PORT_KEY] {
                if let Some(id) = graph
                    .ports
                    .values()
                    .find(|port| port.node == *node_id && port.key == key)
                    .map(|port| port.id)
                {
                    removals.push((*node_id, id, OPERATION_ORANGE_PORT_KEY));
                }
            }
        }
    }
    for (node, key) in additions {
        graph.add_port(Port::new(node, key, PortDirection::Out).with_side(HandlePosition::Right));
    }
    for (node, removed, reanchor_key) in removals {
        let keep = graph
            .ports
            .values()
            .find(|port| port.node == node && port.key == reanchor_key)
            .map(|port| port.id);
        let Some(keep) = keep else {
            continue;
        };
        for edge in graph.edges.values_mut() {
            if edge.source_anchor == EdgeAnchor::Port(removed) {
                edge.source_anchor = EdgeAnchor::Port(keep);
            }
            if edge.target_anchor == EdgeAnchor::Port(removed) {
                edge.target_anchor = EdgeAnchor::Port(keep);
            }
        }
        graph.ports.remove(&removed);
    }
}

/// Ports of an operation node: a single input connector on the left, drawn
/// purple below the title band, where the incoming wire from the source
/// node attaches. No white junction dots, no right-side connector.
pub(crate) fn operation_node_ports(node: NodeId) -> [Port; 1] {
    [Port::new(node, INPUT_PORT_KEY, PortDirection::In).with_side(HandlePosition::Left)]
}

/// Ports of a Plans operation node: the input connector plus the orange
/// operations connector on the right, which opens the operation menu for
/// grouped operations on all the node's children (the attached plans).
fn plans_operation_node_ports(node: NodeId) -> [Port; 2] {
    [
        Port::new(node, INPUT_PORT_KEY, PortDirection::In).with_side(HandlePosition::Left),
        Port::new(node, OPERATION_ORANGE_PORT_KEY, PortDirection::Out)
            .with_side(HandlePosition::Right),
    ]
}

/// Ports of a newly created operation node, after its kind: the input
/// connector, plus the orange connector for Plans operations.
pub(crate) fn operation_ports_for_kind(node: NodeId, kind: OperationKind) -> Vec<Port> {
    match kind {
        OperationKind::Plans => plans_operation_node_ports(node).to_vec(),
        _ => operation_node_ports(node).to_vec(),
    }
}

/// Height of a newly created operation node, after its kind: Plans
/// operation nodes are taller so their green junction dot, painted at
/// mid-height, clears the title band. Print operation nodes are taller
/// still: their card carries two printer combobox rows below the Process
/// row.
pub(crate) fn operation_node_height(kind: OperationKind) -> f32 {
    match kind {
        OperationKind::Plans => PLANS_OPERATION_NODE_HEIGHT,
        OperationKind::Print => PRINT_OPERATION_NODE_HEIGHT,
        _ => OPERATION_NODE_HEIGHT,
    }
}

/// The imported document node shares the part (BOM) nodes' size, so every
/// node of the graph has the same width and height.
pub(crate) const SOLIDWORKS_NODE_WIDTH: f32 = BOM_NODE_WIDTH;
pub(crate) const SOLIDWORKS_NODE_HEIGHT: f32 = BOM_NODE_HEIGHT;
/// Operation nodes share the part (BOM) nodes' width.
pub(crate) const OPERATION_NODE_WIDTH: f32 = BOM_NODE_WIDTH;
pub(crate) const OPERATION_NODE_HEIGHT: f32 = 67.0;
/// Height of Plans operation nodes: tall enough that their green junction
/// dot, painted at mid-height, clears the title band (on the 67 px cards
/// the dot overlapped the band's lower edge).
pub(crate) const PLANS_OPERATION_NODE_HEIGHT: f32 = 90.0;
/// Height of Print operation nodes: header, Process row and two printer
/// combobox rows (A4-A3 and A2-A1-A0) stacked below it.
pub(crate) const PRINT_OPERATION_NODE_HEIGHT: f32 = 120.0;
pub(crate) const BOM_NODE_WIDTH: f32 = 220.0;
/// Node heights were reduced by ~20% (112 -> 90, 84 -> 67); the cards'
/// vertical padding absorbs the difference so text sizes and text gaps
/// stay untouched.
pub(crate) const BOM_NODE_HEIGHT: f32 = 90.0;
pub(crate) const BOM_HORIZONTAL_GAP: f32 = 70.0;
pub(crate) const BOM_VERTICAL_GAP: f32 = 40.0;

/// The node and its whole branch lineage, breadth-first: the node itself,
/// its children, grandchildren, and so on. Deleting this list in a single
/// change removes the entire subtree as one undoable step.
pub(crate) fn branch_lineage<N, E, P>(graph: &Graph<N, E, P>, root: NodeId) -> Vec<NodeId> {
    let mut lineage = vec![root];
    let mut index = 0;
    while index < lineage.len() {
        let parent = lineage[index];
        index += 1;
        lineage.extend(
            graph
                .nodes
                .values()
                .filter(|node| node.branch_parent == Some(parent))
                .map(|node| node.id),
        );
    }
    lineage
}

/// The nodes an operation wired from `source` applies to: the source's
/// whole branch lineage plus its container members, recursively — so a
/// group source covers its members and nested groups, and an assembly
/// source covers its BOM tree.
pub(crate) fn operation_scope(graph: &Graph<NodeData, (), ()>, source: NodeId) -> Vec<NodeId> {
    let mut ids = branch_lineage(graph, source);
    let mut index = 0;
    while index < ids.len() {
        let id = ids[index];
        index += 1;
        for member in graph
            .nodes
            .values()
            .filter(|node| node.container == Some(id))
            .map(|node| node.id)
        {
            if !ids.contains(&member) {
                ids.push(member);
            }
        }
    }
    ids
}

/// Document scope of an operation node wired from another operation node:
/// the missing-plans list hangs off the Plans node's orange connector, so
/// its incoming wire leads to the Plans operation, whose own incoming wire
/// leads to the searched file or group. Walk up past operation nodes to the
/// document source, then return its whole scope (branch lineage and
/// container members, like `operation_scope`). Empty when the chain has no
/// document source or loops back on itself.
pub(crate) fn operation_document_scope(
    graph: &Graph<NodeData, (), ()>,
    operation_node: NodeId,
) -> Vec<NodeId> {
    let mut visited = vec![operation_node];
    let mut source = graph
        .edges
        .values()
        .find(|edge| edge.target == operation_node)
        .map(|edge| edge.source);
    while let Some(id) = source {
        if visited.contains(&id) {
            return Vec::new();
        }
        visited.push(id);
        match graph.nodes.get(&id) {
            Some(node) if matches!(node.data, NodeData::Operation { .. }) => {
                source = graph
                    .edges
                    .values()
                    .find(|edge| edge.target == id)
                    .map(|edge| edge.source);
            }
            _ => return operation_scope(graph, id),
        }
    }
    Vec::new()
}

/// Sheet-metal component file paths under the source node of an operation
/// node: the operation's incoming wire identifies its source, and the
/// source's whole branch lineage is scanned for BOM components flagged as
/// sheet metal with a resolved document path. A sheet-metal part wired
/// directly as the source yields itself, so the DXF operation on a part is
/// the same command as on an assembly. Empty when the operation has no
/// incoming wire or no sheet-metal descendant.
pub(crate) fn sheet_metal_paths_under(
    graph: &Graph<NodeData, (), ()>,
    operation_node: NodeId,
) -> Vec<String> {
    // One DXF per unique part file: the same tôle referenced by several
    // nodes must not produce several exports (case-insensitive comparison).
    let mut seen = HashSet::new();
    sheet_metal_entries_under(graph, operation_node)
        .into_iter()
        .map(|(path, _, _)| path)
        .filter(|path| seen.insert(path.to_lowercase()))
        .collect()
}

/// Sheet-metal export entries under an operation node's source node: one
/// entry per matching node in branch-lineage order — (document path,
/// quantity, properties). BOM components contribute their own quantity; a
/// sheet-metal part input wired directly as the source contributes one.
/// Shared by `sheet_metal_paths_under` (the export set) and
/// `sheet_metal_quantity_rows_under` (the quantity recap), so both always
/// cover the same parts in the same order.
fn sheet_metal_entries_under<'a>(
    graph: &'a Graph<NodeData, (), ()>,
    operation_node: NodeId,
) -> Vec<(String, u32, &'a CustomProperties)> {
    let Some(source) = graph
        .edges
        .values()
        .find(|edge| edge.target == operation_node)
        .map(|edge| edge.source)
    else {
        return Vec::new();
    };
    branch_lineage(graph, source)
        .into_iter()
        .filter_map(|id| {
            let node = graph.nodes.get(&id)?;
            match &node.data {
                NodeData::BomComponent {
                    file_path: Some(path),
                    is_assembly: false,
                    quantity,
                    properties,
                    sheet_metal,
                    ..
                } if sheet_metal.is_sheet_metal => Some((path.clone(), *quantity, properties)),
                NodeData::SolidWorksInput {
                    path,
                    file_kind: SolidWorksFileKind::Part,
                    properties,
                    sheet_metal,
                    ..
                } if sheet_metal.is_sheet_metal => {
                    Some((path.to_string_lossy().into_owned(), 1, properties))
                }
                _ => None,
            }
        })
        .collect()
}

/// Quantity recap rows for the DXF export of an operation node: one row per
/// unique sheet-metal part file under the source node — the same scope as
/// `sheet_metal_paths_under` — with the total quantity summed across every
/// occurrence (case-insensitive path comparison), sorted by reference. The
/// first occurrence of a file provides its path string, reference and
/// designation.
pub(crate) fn sheet_metal_quantity_rows_under(
    graph: &Graph<NodeData, (), ()>,
    operation_node: NodeId,
) -> Vec<DxfQuantityRow> {
    let mut rows: Vec<DxfQuantityRow> = Vec::new();
    for (path, quantity, properties) in sheet_metal_entries_under(graph, operation_node) {
        let key = path.to_lowercase();
        match rows.iter_mut().find(|row| row.file.to_lowercase() == key) {
            Some(row) => row.quantity += quantity,
            None => rows.push(DxfQuantityRow {
                reference: part_number(properties, Path::new(&path)),
                designation: description(properties),
                quantity,
                file: path,
            }),
        }
    }
    rows.sort_by(|a, b| a.reference.cmp(&b.reference));
    rows
}

/// Visible rect `(x, y, width, height)` of a graph node for collision
/// checks: its canvas position (top-left) plus its authored size, falling
/// back to the file-node size for auto-sized nodes. Hidden nodes occupy no
/// visible space and are skipped.
pub(crate) fn node_collision_rect(node: &Node<NodeData>) -> Option<(f32, f32, f32, f32)> {
    if node.hidden {
        return None;
    }
    let extent = |axis: &AxisSize, fallback: f32| match axis {
        AxisSize::Fixed { value } => *value,
        AxisSize::Range { min, .. } => min.unwrap_or(fallback),
        AxisSize::Auto => fallback,
    };
    let width = extent(&node.sizing.width, BOM_NODE_WIDTH);
    let height = extent(&node.sizing.height, BOM_NODE_HEIGHT);
    (width > 0.0 && height > 0.0).then(|| (node.pos.x, node.pos.y, width, height))
}

/// Collision rects of every visible node currently in the store.
pub(crate) fn collision_obstacles(store: &CanvasStore) -> Vec<(f32, f32, f32, f32)> {
    store
        .graph()
        .nodes
        .values()
        .filter_map(node_collision_rect)
        .collect()
}

/// Total downward shift moving the rect `(x, y, w, h)` clear of every
/// obstacle, landing `gap` below each obstacle it overlaps. Returns 0.0
/// when the rect is already clear. The scan repeats because clearing one
/// obstacle can land on another one further down; it converges because
/// each pass moves the rect strictly below at least one obstacle.
pub(crate) fn downward_shift_to_clear(
    rect: (f32, f32, f32, f32),
    obstacles: &[(f32, f32, f32, f32)],
    gap: f32,
) -> f32 {
    let (x, y, w, h) = rect;
    let mut total = 0.0f32;
    for _ in 0..64 {
        let top = y + total;
        let mut shift = 0.0f32;
        for &(ox, oy, ow, oh) in obstacles {
            let overlap_x = x < ox + ow && ox < x + w;
            let overlap_y = top < oy + oh && oy < top + h;
            if overlap_x && overlap_y {
                shift = shift.max(oy + oh + gap - top);
            }
        }
        if shift <= 0.0 {
            break;
        }
        total += shift;
    }
    total
}

/// Position for a newly imported file node: the requested spot, shifted
/// down until its card clears every node already on the canvas, so opening
/// a file while another one is open never stacks the two nodes on the
/// same spot.
pub(crate) fn free_import_position(store: &CanvasStore, requested: CanvasPoint) -> CanvasPoint {
    let obstacles = collision_obstacles(store);
    let shift = downward_shift_to_clear(
        (
            requested.x,
            requested.y,
            SOLIDWORKS_NODE_WIDTH,
            SOLIDWORKS_NODE_HEIGHT,
        ),
        &obstacles,
        BOM_VERTICAL_GAP,
    );
    CanvasPoint {
        x: requested.x,
        y: requested.y + shift,
    }
}

/// Recomputes group membership geometrically: every sized node whose rect
/// lies fully inside a group frame belongs to the innermost (smallest-area)
/// such frame, and each group's title and source paths are rewritten from
/// its members. Jellyflow keeps container membership explicit, so without
/// this a frame resized to encompass more nodes — or a member dragged out —
/// would leave the group stale. Returns true when the graph changed; a
/// no-op otherwise, so repeated calls never loop on their own notifications.
pub(crate) fn sync_group_memberships(store: &mut CanvasStore) -> bool {
    let graph = store.graph();
    // Group frames with their rects.
    let frames: Vec<(NodeId, CanvasRect)> = graph
        .nodes
        .values()
        .filter(|node| matches!(node.data, NodeData::Group { .. }))
        .filter_map(|node| {
            node.sizing
                .explicit_size()
                .map(|size| (node.id, CanvasRect::new(node.pos, size)))
        })
        .collect();
    if frames.is_empty() {
        return false;
    }
    // Desired container of every sized node: the innermost frame fully
    // containing its rect (a frame never contains itself).
    let mut desired: Vec<(NodeId, Option<NodeId>)> = Vec::new();
    for node in graph.nodes.values() {
        let Some(size) = node.sizing.explicit_size() else {
            continue;
        };
        let (x, y, w, h) = (node.pos.x, node.pos.y, size.width, size.height);
        let mut best: Option<(NodeId, f32)> = None;
        for (frame_id, frame) in &frames {
            if *frame_id == node.id {
                continue;
            }
            let inside = x >= frame.origin.x
                && y >= frame.origin.y
                && x + w <= frame.origin.x + frame.size.width
                && y + h <= frame.origin.y + frame.size.height;
            if inside {
                let area = frame.size.width * frame.size.height;
                if best.is_none_or(|(_, best_area)| area < best_area) {
                    best = Some((*frame_id, area));
                }
            }
        }
        desired.push((node.id, best.map(|(id, _)| id)));
    }
    // Membership changes against the current links.
    let membership_changes: Vec<(NodeId, Option<NodeId>)> = desired
        .iter()
        .filter(|(node_id, wanted)| {
            graph.nodes.get(node_id).and_then(|node| node.container) != *wanted
        })
        .map(|(node_id, wanted)| (*node_id, *wanted))
        .collect();
    // Group data rewrites: title and distinct source paths from members.
    let mut data_changes: Vec<(NodeId, String, Vec<PathBuf>)> = Vec::new();
    for (frame_id, _) in &frames {
        let mut seen = HashSet::new();
        let mut paths: Vec<PathBuf> = Vec::new();
        for (node_id, wanted) in &desired {
            if *wanted != Some(*frame_id) {
                continue;
            }
            let Some(node) = graph.nodes.get(node_id) else {
                continue;
            };
            for path in node.data.source_paths() {
                if seen.insert(path.to_string_lossy().to_lowercase()) {
                    paths.push(path.to_path_buf());
                }
            }
        }
        let title = group_title(paths.len());
        let stale = graph.nodes.get(frame_id).is_some_and(|node| match &node.data {
            NodeData::Group { label, source_paths } => *label != title || *source_paths != paths,
            _ => false,
        });
        if stale {
            data_changes.push((*frame_id, title, paths));
        }
    }
    if membership_changes.is_empty() && data_changes.is_empty() {
        return false;
    }
    // Apply in one undoable transaction.
    store
        .transaction(|transaction| {
            for (node_id, container) in membership_changes {
                transaction.set_container(node_id, container)?;
            }
            for (frame_id, title, paths) in data_changes {
                transaction.update_node_data(frame_id, move |data| {
                    if let NodeData::Group { label, source_paths } = data {
                        *label = title;
                        *source_paths = paths;
                    }
                })?;
            }
            Ok(())
        })
        .is_ok()
}
