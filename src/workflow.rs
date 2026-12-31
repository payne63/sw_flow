use crate::node_data::{NodeData, SolidWorksFileKind};
use jellyflow::*;
use std::collections::HashSet;

pub(crate) type CanvasStore = GraphStore<NodeData, (), ()>;

pub(crate) const INPUT_PORT_KEY: &str = "in";
pub(crate) const OUTPUT_PORT_KEY: &str = "out";
/// Dedicated operations connector: the purple dot above the hierarchy-side
/// `out` dot. Only a wire dragged from this port opens the operation menu,
/// so adding operations stays independent from the hierarchy connector.
pub(crate) const OPERATION_PORT_KEY: &str = "op";

pub(crate) fn workflow_ports(node: NodeId) -> [Port; 3] {
    [
        Port::new(node, INPUT_PORT_KEY, PortDirection::In).with_side(HandlePosition::Left),
        Port::new(node, OUTPUT_PORT_KEY, PortDirection::Out).with_side(HandlePosition::Right),
        Port::new(node, OPERATION_PORT_KEY, PortDirection::Out).with_side(HandlePosition::Right),
    ]
}

/// Ports of a file node (imported part or assembly, BOM component): only the
/// purple operations connector. The hierarchy-side dots stay on the card as
/// pure decoration — the derived branch lines attach at side centers, not at
/// ports — so dragging them moves the node instead of starting a wire.
/// Operation and group nodes keep the full [`workflow_ports`] set.
pub(crate) fn file_node_ports(node: NodeId) -> [Port; 1] {
    [Port::new(node, OPERATION_PORT_KEY, PortDirection::Out).with_side(HandlePosition::Right)]
}

/// Ports of an operation node: a single input connector on the left, drawn
/// purple at mid-height, where the incoming wire from the source node
/// attaches. No white junction dots, no right-side connector.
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
