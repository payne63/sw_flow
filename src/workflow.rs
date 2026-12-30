use crate::node_data::NodeData;
use jellyflow::*;

pub(crate) type CanvasStore = GraphStore<NodeData, (), ()>;

pub(crate) const INPUT_PORT_KEY: &str = "in";
pub(crate) const OUTPUT_PORT_KEY: &str = "out";
/// Dedicated operations connector: the orange dot above the hierarchy-side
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
/// orange operations connector. The hierarchy-side dots stay on the card as
/// pure decoration — the derived branch lines attach at side centers, not at
/// ports — so dragging them moves the node instead of starting a wire.
/// Operation and group nodes keep the full [`workflow_ports`] set.
pub(crate) fn file_node_ports(node: NodeId) -> [Port; 1] {
    [Port::new(node, OPERATION_PORT_KEY, PortDirection::Out).with_side(HandlePosition::Right)]
}

pub(crate) const SOLIDWORKS_NODE_WIDTH: f32 = 260.0;
pub(crate) const SOLIDWORKS_NODE_HEIGHT: f32 = 120.0;
pub(crate) const OPERATION_NODE_WIDTH: f32 = 260.0;
pub(crate) const OPERATION_NODE_HEIGHT: f32 = 84.0;
pub(crate) const BOM_NODE_WIDTH: f32 = 220.0;
pub(crate) const BOM_NODE_HEIGHT: f32 = 112.0;
pub(crate) const BOM_HORIZONTAL_GAP: f32 = 140.0;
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
