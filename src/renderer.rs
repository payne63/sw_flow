use crate::node_data::{
    NodeData, OperationKind, SolidWorksFileKind, description, operation_colors,
    operation_orange_colors, part_number, plan_colors,
};
use crate::editor::{PrinterSlot, SwFlowEditor};
use crate::workflow::{
    CanvasStore, INPUT_PORT_KEY, OPERATION_ORANGE_PORT_KEY, OPERATION_PORT_KEY, OUTPUT_PORT_KEY,
};

/// Vertical ratio along the node side for the purple operations dot: below
/// the centered hierarchy-side `out` dot, so the two connectors stay
/// visually independent and the purple dot clears the title band (on the
/// 90 px file cards there is no room between the band and the centered dot).
pub(crate) const OPERATION_PORT_RATIO: f32 = 0.72;
/// Vertical ratio along the left side for an operation node's input dot:
/// below the title band, which ends ~31 px down on the 67 px operation
/// cards, instead of overlapping its lower edge.
pub(crate) const OPERATION_INPUT_RATIO: f32 = 0.65;
/// Vertical ratio along the node side for the orange operations dot: below
/// the purple one, near the bottom edge of the card.
pub(crate) const OPERATION_ORANGE_PORT_RATIO: f32 = 0.92;
/// Canvas-pixel distance from the top of a group frame to the center of its
/// orange connector: just below the title band (card padding, band height,
/// a small gap, then the dot radius) instead of near the bottom edge like
/// file cards, since group frames can be arbitrarily tall.
const GROUP_ORANGE_PORT_TOP: f32 = 38.0;

/// Ratio placing a dot `top` screen pixels below a card's top edge, given
/// the card height and the port track. Clamped so short frames keep the dot
/// inside, with a centered fallback for degenerate heights.
pub(crate) fn ratio_for_top(height: f32, track: f32, top: f32) -> f32 {
    if height <= track {
        return 0.5;
    }
    ((top - track / 2.0) / (height - track)).clamp(0.0, 1.0)
}
/// Stroke width shared by every canvas link, hierarchy branches and
/// operation wires alike.
pub(crate) const WIRE_STROKE_WIDTH: f32 = 3.0;
/// Opacity of the dark veil jellyflow paints over the nodes that do not
/// match the search query (the emphasis "dimmed" wash, in the canvas
/// background color). The gpui default (0.16) barely shows on the dark
/// canvas, so non-matching cards get a much stronger wash and clearly
/// recede behind the matches.
pub(crate) const SEARCH_DIM_WASH_OPACITY: f32 = 0.65;
/// Visible socket diameter and horizontal center inset from the card frame.
const PORT_VISIBLE_SIZE: f32 = 12.0;
const PORT_HIT_SIZE: f32 = 14.0;
const PORT_CENTER_INSET: f32 = 12.0;
/// Horizontal padding of the body text rows. Together with the card frame's
/// 6 px it starts text past the connector dots (12 px center inset + 6 px
/// radius, plus hover growth) so body text never runs underneath a socket.
/// The header title keeps the narrower padding.
const BODY_ROW_PX: f32 = 16.0;
use gpui_kit::base::{StyledExt, box_shadow};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::*;
use jellyflow::*;
use jellyflow_gpui_kit::*;

#[derive(Clone, Copy)]
struct WireStub {
    color: Hsla,
    width: f32,
    dash: Option<(f32, f32)>,
    round_cap: bool,
}

pub(crate) fn canvas_appearance() -> CanvasAppearance {
    // Parent-child hierarchy links wear the assembly node's accent green.
    let mut theme = CanvasTheme::dark();
    theme.edge_structural = SolidWorksFileKind::Assembly.colors().1.into();
    // Dot grid clearly visible on the dark canvas, like the jellyflow demo:
    // the dark theme defaults are too close to the background to be seen.
    theme.grid = hsla(0.61, 0.16, 0.42, 0.6);
    theme.grid_major = hsla(0.61, 0.18, 0.58, 0.7);
    CanvasAppearance::default()
        .with_theme(theme)
        .with_edge_stroke_width(WIRE_STROKE_WIDTH)
        .with_chrome(
            CanvasChromeStyle::gpui_defaults()
                .with_focus_rings([(0.0, 2.0); 2])
                // Stronger dim veil on the nodes that do not match the
                // search query; the gpui default is too subtle here.
                .with_emphasis_wash_opacity(SEARCH_DIM_WASH_OPACITY),
        )
}

/// Style resolver for the canvas wires: the links that arrive at an operation
/// node are drawn as a dashed line in that node's accent color — purple for a
/// node-only operation, orange for a node + children one — so operation wires
/// stay visually distinct from the green hierarchy branch lines. Every other
/// wire keeps the default solid stroke.
pub(crate) fn edge_style(
    store: &Entity<CanvasStore>,
    target: &EdgeStyleTarget,
    cx: &App,
) -> jellyflow_gpui_kit::EdgeStyle {
    if let EdgeStyleTarget::Edge { target: node, .. } = target {
        let graph = store.read(cx);
        if let Some(NodeData::Operation {
            include_children, ..
        }) = graph.graph().nodes.get(node).map(|node| &node.data)
        {
            // Dashed wire in the operation node's accent color, independent
            // from the green hierarchy branch lines.
            let color = if *include_children {
                operation_orange_colors().1
            } else {
                operation_colors().1
            };
            return jellyflow_gpui_kit::EdgeStyle::new()
                .with_color(color.into())
                .with_dash(10., 5.0)
                .with_cap(StrokeCap::Round);
        }
        // Branch wires that land on a plan card wear the plan yellow, like
        // the plan cards' parent-side dot.
        if matches!(
            graph.graph().nodes.get(node).map(|node| &node.data),
            Some(NodeData::Plan { .. })
        ) {
            return jellyflow_gpui_kit::EdgeStyle::new().with_color(plan_colors().1.into());
        }
    }
    jellyflow_gpui_kit::EdgeStyle::new()
}

/// True when `node` is an operation node. Test helper: the wire styling now
/// reads the node data directly to distinguish purple and orange operations.
#[cfg(test)]
pub(crate) fn node_is_operation(store: &CanvasStore, node: NodeId) -> bool {
    store
        .graph()
        .nodes
        .get(&node)
        .is_some_and(|node| matches!(node.data, NodeData::Operation { .. }))
}

#[cfg(test)]
pub(crate) fn create_node_renderer(
    host: Option<WeakEntity<SwFlowEditor>>,
) -> NodeRenderer<CanvasStore> {
    create_node_renderer_with_derived_branches(host, false)
}

/// `derived_branches` must match the canvas profile: decorative hierarchy
/// dots need a foreground stub only when derived structural routes are active.
pub(crate) fn create_node_renderer_with_derived_branches(
    host: Option<WeakEntity<SwFlowEditor>>,
    derived_branches: bool,
) -> NodeRenderer<CanvasStore> {
    node_renderer_mut(move |store, ctx, _window, cx| {
        let graph: &CanvasStore = store.read(cx);
        let node = graph.graph().nodes.get(&ctx.item.id).unwrap();
        let kind = node.kind.clone();
        ctx.set_accessible_label(node.data.display_name());
        // While an operation runs on a worker thread, its card shows the
        // current stage message instead of the Process button. Computed
        // here, before the scale/font closures borrow the context.
        let running_stage = if matches!(&node.data, NodeData::Operation { .. }) {
            host.as_ref()
                .and_then(|weak| weak.upgrade())
                .and_then(|editor| {
                    editor
                        .read(cx)
                        .operation_stage(ctx.item.id)
                        .map(str::to_owned)
                })
        } else {
            None
        };
        if let Some(stage) = &running_stage {
            ctx.set_accessible_label(format!("{} — {}", node.data.display_name(), stage));
        }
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
        let operation_port = graph
            .graph()
            .ports
            .values()
            .find(|port| port.node == ctx.item.id && port.key == OPERATION_PORT_KEY)
            .map(|port| port.id);
        let orange_operation_port = graph
            .graph()
            .ports
            .values()
            .find(|port| port.node == ctx.item.id && port.key == OPERATION_ORANGE_PORT_KEY)
            .map(|port| port.id);

        // Jellyflow shader-demo card: dark outer surface, colored header,
        // fine border and a soft drop shadow. Selection and hover keep the
        // demo's blue selection and category-accent hover colors.
        let (header_color, accent_color) = node.data.colors();
        let card_border = if ctx.item.selected {
            rgb(0x66B8F6)
        } else if ctx.item.hovered {
            accent_color
        } else {
            rgb(0x303748)
        };
        let card_border_width = if ctx.item.selected { 2.0 } else { 1.0 };
        let card_shadow = || {
            vec![box_shadow(
                px(0.0),
                px(scale(4.0)),
                px(scale(14.0)),
                px(0.0),
                hsla(0.0, 0.0, 0.0, 0.33),
            )]
        };
        let card_frame = |vertical_padding: f32, gap: f32| {
            div()
                .flex()
                .flex_col()
                .size_full()
                .px(px(scale(6.0)))
                .py(px(scale(vertical_padding)))
                .gap(px(scale(gap)))
                .overflow_hidden()
                .rounded(px(scale(8.0)))
                .bg(rgb(0x1A1E27))
                .border(px(card_border_width))
                .border_color(card_border)
                .shadow(card_shadow())
                .text_color(rgb(0xECEFF4))
        };
        // Splitting the horizontal padding between the frame (6 px) and the
        // header (6 px) keeps the title at its former x position. Body rows
        // use BODY_ROW_PX instead, so their text starts past the connector
        // dots instead of colliding with them. The header has no extra
        // vertical padding, so fixed-height cards keep their former text
        // rhythm and cannot clip their lowest row. The header is a flex row:
        // the title takes the remaining width and truncates with an ellipsis
        // (overflow hidden zeroes its automatic minimum size in the flex
        // layout, so a long title can never write over the quantity), while
        // the quantity stays pinned at the right edge and never shrinks. The
        // title and quantity carry test_support ids (like the Process
        // button) so tests can assert their positions from the snapshots.
        let node_id = ctx.item.id;
        let header = |title: String, font_size: f32, quantity: Option<u32>| {
            div()
                .flex()
                .items_center()
                .w_full()
                .gap(px(scale(6.0)))
                .overflow_hidden()
                .rounded(px(scale(5.0)))
                .bg(header_color)
                .px(px(scale(6.0)))
                .font_bold()
                .text_size(px(font(font_size)))
                .text_color(rgb(0xFFFFFF))
                .child(
                    div()
                        .id(format!("header-title-{node_id:?}"))
                        .test_support()
                        .flex_1()
                        .overflow_hidden()
                        .truncate()
                        .child(title),
                )
                .children(quantity.map(|quantity| {
                    div()
                        .id(format!("header-quantity-{node_id:?}"))
                        .test_support()
                        .aria_label(format!("Quantité ×{quantity}"))
                        .flex_shrink_0()
                        .child(format!("×{quantity}"))
                }))
        };

        let card = match &node.data {
            NodeData::SolidWorksInput {
                path,
                properties,
                ..
            } => {
                let title = part_number(properties, path);
                let description = description(properties);

                card_frame(7.0, 4.0)
                    .child(header(title, 14.0, None))
                    .child(
                        div()
                            .w_full()
                            .px(px(scale(BODY_ROW_PX)))
                            .overflow_hidden()
                            .text_size(px(font(11.0)))
                            .text_color(rgb(0xCED8E8))
                            .truncate()
                            .child(description),
                    )
                    .child(
                        div()
                            .px(px(scale(BODY_ROW_PX)))
                            .text_size(px(font(10.0)))
                            .text_color(rgb(0xCED8E8))
                            .child(kind),
                    )
            }
            NodeData::BomComponent {
                name,
                path,
                file_path,
                is_assembly,
                suppressed,
                hidden,
                quantity,
                sheet_metal,
                ..
            } => {
                let title = if name.is_empty() {
                    path.clone()
                } else {
                    name.clone()
                };
                let subtitle = file_path.as_deref().unwrap_or(path);
                card_frame(7.0, 4.0)
                    .child(header(title, 14.0, (*quantity > 1).then_some(*quantity)))
                    .child(
                        div()
                            .w_full()
                            .px(px(scale(BODY_ROW_PX)))
                            .overflow_hidden()
                            .text_size(px(font(11.0)))
                            .text_color(rgb(0xCED8E8))
                            .truncate()
                            .child(subtitle.to_owned()),
                    )
                    .child(
                        div()
                            .px(px(scale(BODY_ROW_PX)))
                            .text_size(px(font(10.0)))
                            .text_color(rgb(0xCED8E8))
                            .child(NodeData::component_kind_label(
                                *is_assembly,
                                sheet_metal.is_sheet_metal,
                            )),
                    )
                    // No empty placeholder div here: an empty text child still
                    // occupies a full line box at the default (unscaled) font
                    // size, which overflowed the fixed node height and made
                    // the flex column compress the title and subtitle until
                    // their text was clipped.
                    .children((*suppressed || *hidden).then(|| {
                        div()
                            .px(px(scale(BODY_ROW_PX)))
                            .text_size(px(font(10.0)))
                            .text_color(rgb(0xF2D38A))
                            .child(if *suppressed {
                                "Composant supprimé"
                            } else {
                                "Composant masqué"
                            })
                    }))
            }
            // Plan node attached by the Plans operation: the drawing file's
            // name in the yellow header, its folder as subtitle.
            NodeData::Plan { path } => {
                let title = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("Plan")
                    .to_owned();
                let subtitle = path
                    .parent()
                    .map(|parent| parent.to_string_lossy().into_owned())
                    .unwrap_or_default();
                card_frame(7.0, 4.0)
                    .child(header(title, 14.0, None))
                    .child(
                        div()
                            .w_full()
                            .px(px(scale(BODY_ROW_PX)))
                            .overflow_hidden()
                            .text_size(px(font(11.0)))
                            .text_color(rgb(0xCED8E8))
                            .truncate()
                            .child(subtitle),
                    )
                    .child(
                        div()
                            .px(px(scale(BODY_ROW_PX)))
                            .text_size(px(font(10.0)))
                            .text_color(rgb(0xCED8E8))
                            .child("Plan"),
                    )
            }
            NodeData::Operation {
                label,
                printer_a4_a3,
                printer_a2_a0,
                ..
            } => {
                // "Process" launches the operation's action on its source
                // files. ctx.nodrag keeps the press on the button instead of
                // dragging the parent card.
                let host = host.clone();
                let printer_host = host.clone();
                let node_id = ctx.item.id;
                let show_button = running_stage.is_none();
                let is_print = OperationKind::from_label(label) == Some(OperationKind::Print);
                let process_button = div()
                    .id(format!("process-{node_id:?}"))
                    .test_support()
                    .aria_label("Process")
                    .flex_none()
                    .px(px(scale(8.0)))
                    .h(px(scale(20.0)))
                    .rounded(px(scale(5.0)))
                    .bg(accent_color)
                    .text_color(rgb(0x21152E))
                    .font_bold()
                    .text_size(px(font(10.0)))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(0xC9A7FF)))
                    .on_click(move |_, window, cx| {
                        if let Some(host) = &host {
                            let _ = host.update(cx, |this, cx| {
                                this.process_operation(node_id, window, cx);
                            });
                        }
                    })
                    .child("Process");
                // Print operations carry two printer comboboxes below the
                // Process row: one for the A4-A3 plans, one for the A2-A1-A0
                // plans. Each trigger opens the printer picker menu; the
                // chosen name is stored on the node's data.
                let printer_row = |
                    slot: PrinterSlot,
                    caption: &'static str,
                    selected: &Option<String>,
                | {
                    let host = printer_host.clone();
                    let trigger = div()
                        .id(format!("printer-{slot:?}-{node_id:?}"))
                        .test_support()
                        .aria_label(format!("Imprimante {caption}"))
                        .flex_1()
                        .h(px(scale(18.0)))
                        .overflow_hidden()
                        .rounded(px(scale(4.0)))
                        .border_1()
                        .border_color(rgb(0x7A5FA8))
                        .bg(rgb(0x2E2445))
                        .px(px(scale(5.0)))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(scale(4.0)))
                        .cursor_pointer()
                        .hover(|style| style.bg(rgb(0x3A2E57)))
                        .on_click(move |_, window, cx| {
                            if let Some(host) = &host {
                                let _ = host.update(cx, |this, cx| {
                                    this.open_printer_menu(node_id, slot, window, cx);
                                });
                            }
                        })
                        .child(
                            div()
                                .overflow_hidden()
                                .truncate()
                                .text_size(px(font(9.0)))
                                .text_color(rgb(0xE2D4F5))
                                .child(
                                    selected
                                        .clone()
                                        .unwrap_or_else(|| "Imprimante…".to_owned()),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(font(9.0)))
                                .text_color(rgb(0xB07AFF))
                                .child(IconName::ChevronDown),
                        );
                    div()
                        .flex()
                        .items_center()
                        .gap(px(scale(6.0)))
                        .px(px(scale(BODY_ROW_PX)))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(font(9.0)))
                                .text_color(rgb(0xCED8E8))
                                .child(caption),
                        )
                        .child(ctx.nodrag(trigger))
                };
                card_frame(6.0, 8.0)
                    .child(header(node.data.display_name(), 15.0, None))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(scale(6.0)))
                            .px(px(scale(BODY_ROW_PX)))
                            .text_color(rgb(0xCED8E8))
                            .child(div().text_size(px(font(11.0))).child(kind))
                            .children(running_stage.map(|stage| {
                                div()
                                    .overflow_hidden()
                                    .text_size(px(font(10.0)))
                                    .font_bold()
                                    .text_color(rgb(0xE2D4F5))
                                    .truncate()
                                    .child(stage)
                            }))
                            .children(show_button.then(|| ctx.nodrag(process_button))),
                    )
                    .children(is_print.then(|| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(scale(4.0)))
                            .child(printer_row(PrinterSlot::A4A3, "A4-A3", printer_a4_a3))
                            .child(printer_row(PrinterSlot::A2A0, "A2-A1-A0", printer_a2_a0))
                    }))
            }
            // Encompassing frame: a quiet backdrop behind its members (the
            // node sits at z_index -1), titled with the grouped file count.
            NodeData::Group { label, .. } => div()
                .flex()
                .flex_col()
                .size_full()
                .p(px(scale(6.0)))
                .overflow_hidden()
                .rounded(px(scale(10.0)))
                .bg(rgba(0x181E2A70))
                .border_1()
                .border_color(rgba(0x6886B085))
                .text_color(rgb(0xD4E0F4))
                .child(
                    // Title band in the group's dark gray, like the file
                    // cards' colored headers.
                    div()
                        .w_full()
                        .overflow_hidden()
                        .rounded(px(scale(5.0)))
                        .bg(header_color)
                        .px(px(scale(6.0)))
                        .py(px(scale(2.0)))
                        .font_bold()
                        .text_size(px(font(13.0)))
                        .text_color(rgb(0xFFFFFF))
                        .truncate()
                        .child(label.clone()),
                ),
        };

        // Sockets are larger and sit inside the card, like the shader demo.
        // The measured anchor coincides with the visible dot's center.
        let port_hit_size = scale(PORT_HIT_SIZE).max(8.0);
        let port_size = scale(PORT_VISIBLE_SIZE).max(6.0);
        let port_center_inset = scale(PORT_CENTER_INSET).max(6.0);
        // Keep the former vertical rhythm: only diameter and horizontal inset change.
        let port_ratio_track = scale(10.0).max(6.0);
        let port_center_y = |ratio: f32| {
            (ctx.item.screen_size.height - port_ratio_track) * ratio + port_ratio_track / 2.0
        };
        let dot = |side: HandlePosition,
                   ratio: f32,
                   fill: Rgba,
                   size: f32,
                   border: Rgba,
                   border_width: f32| {
            let offset = port_center_inset - size / 2.0;
            let top = px(port_center_y(ratio) - size / 2.0);
            match side {
                HandlePosition::Left => div().absolute().left(px(offset)).top(top),
                HandlePosition::Right => div().absolute().right(px(offset)).top(top),
                _ => div().absolute(),
            }
            .size(px(size))
            .rounded_full()
            .bg(fill)
            .border(px(border_width))
            .border_color(border)
        };
        let appearance = canvas_appearance();
        let wire_width = scale(appearance.edge_stroke_width).max(1.0);
        let structural_stub = WireStub {
            color: appearance.theme.edge_structural,
            width: wire_width,
            dash: None,
            round_cap: false,
        };
        let flow_stub = WireStub {
            color: appearance.theme.edge_flow,
            ..structural_stub
        };
        let reference_stub = WireStub {
            color: appearance.theme.edge_reference,
            ..structural_stub
        };
        let operation_stub = WireStub {
            color: operation_colors().1.into(),
            width: wire_width,
            dash: Some((scale(10.0), scale(5.0))),
            round_cap: true,
        };
        let operation_orange_stub = WireStub {
            color: operation_orange_colors().1.into(),
            ..operation_stub
        };
        let stub_for_edge = |edge: &Edge| {
            if let Some(NodeData::Operation {
                include_children, ..
            }) = graph
                .graph()
                .nodes
                .get(&edge.target)
                .map(|node| &node.data)
            {
                if *include_children {
                    operation_orange_stub
                } else {
                    operation_stub
                }
            } else {
                match edge.kind {
                    EdgeKind::Structural => structural_stub,
                    EdgeKind::Reference => reference_stub,
                    EdgeKind::Flow => flow_stub,
                }
            }
        };
        let authored_stubs = |port: PortId, outgoing: bool| {
            graph
                .graph()
                .edges
                .values()
                .filter(|edge| {
                    let endpoints_visible = [edge.source, edge.target].into_iter().all(|node| {
                        graph
                            .graph()
                            .nodes
                            .get(&node)
                            .is_some_and(|node| !node.hidden)
                    });
                    let anchor = if outgoing {
                        &edge.source_anchor
                    } else {
                        &edge.target_anchor
                    };
                    endpoints_visible
                        && match anchor {
                            EdgeAnchor::Port(id) => *id == port,
                            _ => false,
                        }
                })
                .map(|edge| stub_for_edge(edge))
                .collect::<Vec<_>>()
        };
        let has_child_branch = !ctx.item.collapsed
            && graph.graph().nodes.values().any(|candidate| {
                candidate.branch_parent == Some(ctx.item.id) && !candidate.hidden
            });
        let is_operation = matches!(&node.data, NodeData::Operation { .. });
        let is_group = matches!(&node.data, NodeData::Group { .. });
        // A plan cannot have children: no hierarchy dot on its right side.
        let is_plan = matches!(&node.data, NodeData::Plan { .. });
        // Only assemblies parent children: parts and drawings paint no
        // hierarchy dot on their right side either.
        let can_parent = node.data.is_assembly_node();
        // Plans operation nodes parent the plan cards the operation attached.
        let is_plans_operation = matches!(&node.data, NodeData::Operation { label, .. } if
            OperationKind::from_label(label) == Some(OperationKind::Plans));
        // Stubs of the plan branch wires wear the plan yellow, like the
        // wires themselves and the plan cards' parent-side dot.
        let plan_stub = WireStub {
            color: plan_colors().1.into(),
            ..structural_stub
        };
        let derived_stubs = |side: HandlePosition| {
            let connected = derived_branches
                && match side {
                    HandlePosition::Left => node.branch_parent.is_some_and(|parent| {
                        graph
                            .graph()
                            .nodes
                            .get(&parent)
                            .is_some_and(|parent| !parent.hidden)
                    }),
                    HandlePosition::Right => has_child_branch,
                    _ => false,
                };
            let stub = match side {
                HandlePosition::Left if is_plan => plan_stub,
                HandlePosition::Right if is_plans_operation => plan_stub,
                _ => structural_stub,
            };
            connected.then_some(stub).into_iter().collect::<Vec<_>>()
        };
        // Edges are painted below cards. These short foreground segments join
        // the frame-side route to the inset socket without making decorative
        // hierarchy dots interactive.
        let wire_stub = |side: HandlePosition, ratio: f32, style: WireStub| {
            let padding = style.width.max(1.0);
            let length = port_center_inset;
            let left = match side {
                HandlePosition::Left => -padding,
                HandlePosition::Right => ctx.item.screen_size.width - length - padding,
                _ => 0.0,
            };
            let top = port_center_y(ratio) - style.width / 2.0 - padding;
            gpui_kit::canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let cap = if style.round_cap {
                        gpui_kit::LineCap::Round
                    } else {
                        gpui_kit::LineCap::Butt
                    };
                    let mut builder = gpui_kit::PathBuilder::default().with_style(
                        gpui_kit::PathStyle::Stroke(gpui_kit::StrokeOptions {
                            line_width: style.width,
                            line_cap: cap,
                            line_join: if style.round_cap {
                                gpui_kit::LineJoin::Round
                            } else {
                                gpui_kit::LineJoin::Miter
                            },
                            ..Default::default()
                        }),
                    );
                    if let Some((on, off)) = style.dash {
                        builder = builder.dash_array(&[px(on), px(off)]);
                    }
                    let y = bounds.origin.y + px(padding + style.width / 2.0);
                    builder.move_to(gpui_kit::point(bounds.origin.x + px(padding), y));
                    builder.line_to(gpui_kit::point(bounds.origin.x + px(padding + length), y));
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, style.color);
                    }
                },
            )
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(length + 2.0 * padding))
            .h(px(style.width + 2.0 * padding))
        };
        // `ratio` positions the dot along the side (0.5 = centered). The
        // recorder canvas keeps a fixed hit box while the visible dot grows.
        let port_handle = |port: PortId, side: HandlePosition, ratio: f32, fill: Rgba| {
            let recorder = ctx.clone();
            let handle = gpui_kit::canvas(
                move |bounds, _, _| {
                    recorder.record_port_bounds(port, side, bounds);
                },
                |_, (), _, _| {},
            );
            let top = px(port_center_y(ratio) - port_hit_size / 2.0);
            let handle = match side {
                HandlePosition::Left => {
                    handle.absolute().left(px(port_center_inset)).top(top)
                }
                HandlePosition::Right => {
                    handle.absolute().right(px(port_center_inset)).top(top)
                }
                _ => handle.absolute(),
            }
            .size(px(port_hit_size));
            let hovered = ctx.is_port_hovered(port);
            let dot_size = if hovered { port_size * 1.12 } else { port_size };
            let dot_border = if hovered {
                rgb(0xFFFFFF)
            } else {
                rgb(0x10141C)
            };
            let dot_border_width = if hovered { 1.4 } else { 1.0 };
            let mut stubs = if (ratio - 0.5).abs() < f32::EPSILON {
                derived_stubs(side)
            } else {
                Vec::new()
            };
            stubs.extend(authored_stubs(port, side == HandlePosition::Right));
            div()
                .child(handle)
                .children(
                    stubs
                        .into_iter()
                        .map(|style| wire_stub(side, ratio, style)),
                )
                .child(dot(
                    side,
                    ratio,
                    fill,
                    dot_size,
                    dot_border,
                    dot_border_width,
                ))
        };
        let operation_dot = operation_colors().1;
        // Orange of the second operations connector, below the purple dot.
        let orange_dot = rgb(0xE67E22);
        // Hierarchy-side dots use the node category's accent. File nodes carry
        // no in/out ports, so these dots are pure decoration and dragging them
        // moves the node instead of starting a wire. Group frames and plan
        // nodes paint no hierarchy dots at all (see the handles below).
        let hierarchy_handle = |port: Option<PortId>, side: HandlePosition| match port {
            Some(port) => port_handle(port, side, 0.5, accent_color),
            None => {
                let stubs = derived_stubs(side);
                div()
                    .children(
                        stubs
                            .into_iter()
                            .map(|style| wire_stub(side, 0.5, style)),
                    )
                    .child(dot(
                        side,
                        0.5,
                        accent_color,
                        port_size,
                        rgb(0x10141C),
                        1.0,
                    ))
            }
        };
        let handles = if is_operation {
            // Operation nodes carry a single purple input connector on the
            // left side, below the title band.
            div()
                .absolute()
                .inset_0()
                .children(input_port.map(|port| {
                    // The input dot wears the operation node's own accent:
                    // purple, or orange for a node + children operation.
                    port_handle(port, HandlePosition::Left, OPERATION_INPUT_RATIO, accent_color)
                }))
                // Plans operation nodes parent the attached plan cards: a
                // yellow junction dot at the right side center — the plan
                // accent, like the plan cards' parent-side dot — where the
                // children's branch wires land.
                .children(is_plans_operation.then(|| {
                    let stubs = derived_stubs(HandlePosition::Right);
                    div()
                        .children(
                            stubs
                                .into_iter()
                                .map(|style| wire_stub(HandlePosition::Right, 0.5, style)),
                        )
                        .child(dot(
                            HandlePosition::Right,
                            0.5,
                            plan_colors().1,
                            port_size,
                            rgb(0x10141C),
                            1.0,
                        ))
                }))
                // The orange operations connector of a Plans node, below the
                // yellow dot: grouped operations on all the children.
                .children(orange_operation_port.map(|port| {
                    port_handle(
                        port,
                        HandlePosition::Right,
                        OPERATION_ORANGE_PORT_RATIO,
                        orange_dot,
                    )
                }))
        } else {
            div()
                .absolute()
                .inset_0()
                // Groups carry no hierarchy dots at all — only their orange
                // connector below; plans, parts and drawings keep only the
                // left dot, where the parent wire lands (they cannot have
                // children).
                .children((!is_group).then(|| hierarchy_handle(input_port, HandlePosition::Left)))
                .children(
                    (!is_group && can_parent)
                        .then(|| hierarchy_handle(output_port, HandlePosition::Right)),
                )
                // Dedicated purple operations connector, below the centered
                // hierarchy-side dot. Its outgoing wire keeps its old style.
                .children(operation_port.map(|port| {
                    port_handle(
                        port,
                        HandlePosition::Right,
                        OPERATION_PORT_RATIO,
                        operation_dot,
                    )
                }))
                // Second operations connector: the orange dot below the
                // purple one, opening the same operation menu. Group frames
                // carry it just below their title band instead of near the
                // bottom edge.
                .children(orange_operation_port.map(|port| {
                    let ratio = if is_group {
                        ratio_for_top(
                            ctx.item.screen_size.height,
                            port_ratio_track,
                            scale(GROUP_ORANGE_PORT_TOP),
                        )
                    } else {
                        OPERATION_ORANGE_PORT_RATIO
                    };
                    port_handle(port, HandlePosition::Right, ratio, orange_dot)
                }))
        };
        div()
            .h(px(ctx.item.screen_size.height))
            .w(px(ctx.item.screen_size.width))
            .child(card)
            .child(handles)
            .into_any_element()
    })
}
