use crate::node_data::NodeData;
use crate::workflow::{
    assembly_node_ports, collision_obstacles, downward_shift_to_clear, file_node_ports,
    BOM_HORIZONTAL_GAP, BOM_NODE_HEIGHT, BOM_NODE_WIDTH, BOM_VERTICAL_GAP, CanvasStore,
};
use jellyflow::*;
use std::collections::HashMap;

#[derive(Clone)]
pub(crate) struct BomLayoutNode {
    component: sw_file_direct_acces::Component,
    quantity: u32,
    depth: usize,
    x: f32,
    y: f32,
    parent_index: Option<usize>,
    sibling_order: i64,
    has_children: bool,
    child_indices: Vec<usize>,
}

/// Identity shared by instances of the same document: the normalized file
/// path when known, else the model name, else the instance name. The instance
/// path and placement are ignored on purpose — they differ between copies of
/// the same part. Suppressed or hidden instances keep a separate identity so
/// their state stays visible on its own node.
fn identity_key(component: &sw_file_direct_acces::Component) -> String {
    let document = component
        .file_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(|path| path.replace('/', "\\").to_lowercase())
        .or_else(|| {
            let model = component.model.trim();
            (!model.is_empty()).then(|| model.to_lowercase())
        })
        .or_else(|| {
            let name = component.name.trim();
            (!name.is_empty()).then(|| name.to_lowercase())
        })
        .unwrap_or_else(|| component.path.clone());
    format!(
        "{document}|suppressed={}|hidden={}",
        component.suppressed, component.hidden
    )
}

/// Group identical siblings into one entry per distinct document, keeping the
/// order of first occurrence. Each entry pairs one representative component
/// with its instance count; only the representative's own children are kept,
/// so the assembly arborescence is preserved level by level — this is not a
/// flat, fully summed list.
fn group_identical_children(
    children: Vec<sw_file_direct_acces::Component>,
) -> Vec<(sw_file_direct_acces::Component, u32)> {
    let mut groups: Vec<(sw_file_direct_acces::Component, u32)> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();
    for child in children {
        let key = identity_key(&child);
        match index_by_key.get(&key) {
            Some(&index) => groups[index].1 += 1,
            None => {
                index_by_key.insert(key, groups.len());
                groups.push((child, 1));
            }
        }
    }
    groups
}

fn layout_bom(
    components: Vec<sw_file_direct_acces::Component>,
    origin: CanvasPoint,
) -> Vec<BomLayoutNode> {
    fn collect(
        component: sw_file_direct_acces::Component,
        quantity: u32,
        depth: usize,
        parent_index: Option<usize>,
        sibling_order: i64,
        nodes: &mut Vec<BomLayoutNode>,
    ) -> usize {
        let index = nodes.len();
        let children = group_identical_children(component.children.clone());
        let has_children = !children.is_empty();
        nodes.push(BomLayoutNode {
            component,
            quantity,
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
            .map(|(order, (child, child_quantity))| {
                collect(child, child_quantity, depth + 1, Some(index), order as i64, nodes)
            })
            .collect();
        index
    }

    let mut nodes = Vec::new();
    let mut roots = Vec::new();
    for (order, (component, quantity)) in
        group_identical_children(components).into_iter().enumerate()
    {
        roots.push(collect(component, quantity, 0, None, order as i64, &mut nodes));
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

fn component_to_node_data(
    component: sw_file_direct_acces::Component,
    quantity: u32,
) -> NodeData {
    NodeData::BomComponent {
        name: component.name,
        path: component.path,
        file_path: component.file_path,
        is_assembly: component.is_assembly,
        suppressed: component.suppressed,
        hidden: component.hidden,
        quantity,
        properties: component.properties,
        sheet_metal: component.sheet_metal,
    }
}

/// Compute the BOM layout of `assembly` at `origin`, shifted down as a
/// block until it clears `obstacles`: importing a file while another one is
/// open must not drop the new children on top of the existing cluster.
pub(crate) fn plan_bom_layout(
    assembly: sw_file_direct_acces::Assembly,
    origin: CanvasPoint,
    obstacles: &[(f32, f32, f32, f32)],
) -> Vec<BomLayoutNode> {
    let mut layout = layout_bom(assembly.components, origin);
    if !layout.is_empty() {
        let min_x = layout.iter().fold(f32::INFINITY, |acc, node| acc.min(node.x));
        let min_y = layout.iter().fold(f32::INFINITY, |acc, node| acc.min(node.y));
        let max_x = layout
            .iter()
            .fold(f32::NEG_INFINITY, |acc, node| acc.max(node.x + BOM_NODE_WIDTH));
        let max_y = layout
            .iter()
            .fold(f32::NEG_INFINITY, |acc, node| acc.max(node.y + BOM_NODE_HEIGHT));
        let shift = downward_shift_to_clear(
            (min_x, min_y, max_x - min_x, max_y - min_y),
            obstacles,
            BOM_VERTICAL_GAP,
        );
        for node in &mut layout {
            node.y += shift;
        }
    }
    layout
}

/// Add a planned layout under `assembly_node` inside an existing
/// transaction, so a caller can combine it with other changes in a single
/// undo step. Returns the created node ids in layout order.
pub(crate) fn add_bom_layout(
    transaction: &mut GraphTransaction<'_, NodeData, (), ()>,
    assembly_node: NodeId,
    layout: &[BomLayoutNode],
) -> Result<Vec<NodeId>, StoreError> {
    let mut node_ids = Vec::with_capacity(layout.len());
    for item in layout {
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
            component_to_node_data(item.component.clone(), item.quantity),
        )
        .with_fixed_size(CanvasSize::new(BOM_NODE_WIDTH, BOM_NODE_HEIGHT))
        .with_branch_parent(parent, item.sibling_order)
        .with_branch_connector(BranchConnectorStyle::new().with_route(EdgeRoute::fork_spine()));
        // Assemblies carry both operations connectors, parts the purple one.
        let ports = if item.component.is_assembly {
            assembly_node_ports(NodeId::new()).to_vec()
        } else {
            file_node_ports(NodeId::new()).to_vec()
        };
        let node_id = transaction.add_node_with_ports(node, ports)?;
        node_ids.push(node_id);
    }
    Ok(node_ids)
}

/// Add the BOM children of `assembly` under `assembly_node`: plan the layout
/// clear of the nodes already in the store, then add it in one transaction.
pub(crate) fn add_bom_nodes(
    store: &mut CanvasStore,
    assembly_node: NodeId,
    assembly: sw_file_direct_acces::Assembly,
    origin: CanvasPoint,
) -> Result<(), StoreError> {
    let obstacles = collision_obstacles(store);
    let layout = plan_bom_layout(assembly, origin, &obstacles);
    store.transaction(|transaction| {
        add_bom_layout(transaction, assembly_node, &layout)?;
        Ok(())
    })
}

/// Plan a BOM layout vertically centered on `center_y`: the middle of the
/// direct children (the layout roots) lands on `center_y`. Used when
/// reloading a BomComponent assembly: the global layout centers every
/// BomComponent parent on its direct children, unlike the SolidWorksInput
/// root whose children flow from its own y. Without this, reloading a
/// sub-assembly directly would top-align the new children on the parent's
/// y and the whole subtree would jump down by half its span.
pub(crate) fn plan_bom_layout_centered(
    assembly: sw_file_direct_acces::Assembly,
    origin: CanvasPoint,
    center_y: f32,
    obstacles: &[(f32, f32, f32, f32)],
) -> Vec<BomLayoutNode> {
    // Probe the layout shape at y = 0: every y is linear in the origin, so
    // the offset of the direct children's middle is exact.
    let probe = layout_bom(
        assembly.components.clone(),
        CanvasPoint::new(origin.x, 0.0),
    );
    let mut roots = probe.iter().filter(|node| node.parent_index.is_none());
    let Some(first) = roots.next() else {
        return plan_bom_layout(assembly, origin, obstacles);
    };
    let last = roots.last().unwrap_or(first);
    let middle = (first.y + last.y) / 2.0;
    plan_bom_layout(
        assembly,
        CanvasPoint::new(origin.x, center_y - middle),
        obstacles,
    )
}
