use crate::node_data::{NodeData, SolidWorksFileKind};
use jellyflow::*;
use std::collections::HashSet;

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
/// (purple for the node alone, orange for the node and its children), parts
/// and drawings purple only, groups orange only.
fn desired_operation_ports(data: &NodeData) -> (bool, bool) {
    match data {
        NodeData::SolidWorksInput { file_kind, .. } => (
            true,
            matches!(file_kind, SolidWorksFileKind::Assembly),
        ),
        NodeData::BomComponent { is_assembly, .. } => (true, *is_assembly),
        NodeData::Group { .. } => (false, true),
        NodeData::Operation { .. } => (false, false),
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

/// Ports of a group node: the hierarchy `in`/`out` ports and the orange
/// operations connector. A group stands for all its members, so it carries
/// no purple node-only connector.
pub(crate) fn workflow_ports(node: NodeId) -> [Port; 3] {
    [
        Port::new(node, INPUT_PORT_KEY, PortDirection::In).with_side(HandlePosition::Left),
        Port::new(node, OUTPUT_PORT_KEY, PortDirection::Out).with_side(HandlePosition::Right),
        Port::new(node, OPERATION_ORANGE_PORT_KEY, PortDirection::Out)
            .with_side(HandlePosition::Right),
    ]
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

/// The imported document node shares the part (BOM) nodes' size, so every
/// node of the graph has the same width and height.
pub(crate) const SOLIDWORKS_NODE_WIDTH: f32 = BOM_NODE_WIDTH;
pub(crate) const SOLIDWORKS_NODE_HEIGHT: f32 = BOM_NODE_HEIGHT;
/// Operation nodes share the part (BOM) nodes' width.
pub(crate) const OPERATION_NODE_WIDTH: f32 = BOM_NODE_WIDTH;
pub(crate) const OPERATION_NODE_HEIGHT: f32 = 67.0;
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
    let Some(source) = graph
        .edges
        .values()
        .find(|edge| edge.target == operation_node)
        .map(|edge| edge.source)
    else {
        return Vec::new();
    };
    // One DXF per unique part file: the same tôle referenced by several
    // nodes must not produce several exports (case-insensitive comparison).
    let mut seen = HashSet::new();
    branch_lineage(graph, source)
        .into_iter()
        .filter_map(|id| {
            let node = graph.nodes.get(&id)?;
            match &node.data {
                NodeData::BomComponent {
                    file_path: Some(path),
                    is_assembly: false,
                    sheet_metal,
                    ..
                } if sheet_metal.is_sheet_metal => Some(path.clone()),
                NodeData::SolidWorksInput {
                    path,
                    file_kind: SolidWorksFileKind::Part,
                    sheet_metal,
                    ..
                } if sheet_metal.is_sheet_metal => Some(path.to_string_lossy().into_owned()),
                _ => None,
            }
        })
        .filter(|path| seen.insert(path.to_lowercase()))
        .collect()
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
