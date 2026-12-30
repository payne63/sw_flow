use crate::node_data::{NodeData, SolidWorksFileKind, description, part_number};
use crate::editor::SwFlowEditor;
use crate::workflow::{CanvasStore, INPUT_PORT_KEY, OPERATION_PORT_KEY, OUTPUT_PORT_KEY};

/// Vertical ratio along the node side for the orange operations dot: above
/// the centered hierarchy-side `out` dot, so the two connectors stay
/// visually independent.
const OPERATION_PORT_RATIO: f32 = 0.22;
use gpui_kit::base::StyledExt;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::*;
use jellyflow::*;
use jellyflow_gpui_kit::*;

pub(crate) fn canvas_appearance() -> CanvasAppearance {
    CanvasAppearance::default()
        .with_theme(CanvasTheme::dark())
        .with_chrome(CanvasChromeStyle::gpui_defaults().with_focus_rings([(0.0, 2.0); 2]))
}

/// Style resolver for the canvas wires: the links that arrive at an operation
/// node are drawn as an orange dashed line, so operation wires stay visually
/// distinct from the solid hierarchy branch lines. Every other wire keeps the
/// default solid stroke.
pub(crate) fn edge_style(
    store: &Entity<CanvasStore>,
    target: &EdgeStyleTarget,
    cx: &App,
) -> jellyflow_gpui_kit::EdgeStyle {
    if let EdgeStyleTarget::Edge { target: node, .. } = target {
        if node_is_operation(store.read(cx), *node) {
            // Dashed wire in the same orange as the operation connectors,
            // so operation links stay visually distinct from the solid
            // hierarchy branch lines.
            return jellyflow_gpui_kit::EdgeStyle::new()
                .with_color(rgb(0xE67E22).into())
                .with_dash(10., 5.0)
                .with_cap(StrokeCap::Round);
        }
    }
    jellyflow_gpui_kit::EdgeStyle::new()
}

/// True when `node` is an operation node: only the wires reaching those
/// nodes switch to the dotted style.
pub(crate) fn node_is_operation(store: &CanvasStore, node: NodeId) -> bool {
    store
        .graph()
        .nodes
        .get(&node)
        .is_some_and(|node| matches!(node.data, NodeData::Operation { .. }))
}

pub(crate) fn create_node_renderer(
    host: Option<WeakEntity<SwFlowEditor>>,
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

        let card = match &node.data {
            NodeData::SolidWorksInput {
                path,
                file_kind,
                properties,
                ..
            } => {
                let (background, border) = file_kind.colors();
                let title = part_number(properties, path);
                let description = description(properties);

                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .px(px(scale(12.0)))
                    // Vertical padding absorbs the reduced node height: text
                    // sizes and text gaps stay identical to the BOM nodes.
                    .py(px(scale(7.0)))
                    // Same vertical rhythm as the BOM nodes: gap 4 and the
                    // same font sizes, so the first node's texts are spaced
                    // like every other node's.
                    .gap(px(scale(4.0)))
                    .rounded(px(scale(8.0)))
                    .bg(background)
                    .border_1()
                    .border_color(border)
                    .text_color(rgb(0xECEFF4))
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .font_bold()
                            .text_size(px(font(14.0)))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .text_size(px(font(11.0)))
                            .text_color(rgb(0xE5EDF5))
                            .truncate()
                            .child(description),
                    )
                    .child(div().text_size(px(font(10.0))).child(kind))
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
                // Parts wear the same blue as SolidWorks part inputs so they
                // stand out from the green sub-assemblies of the tree.
                let (background, border, subtitle_color, badge_text_color) = if *is_assembly {
                    (rgb(0x315F4A), rgb(0x57B894), rgb(0xD5E8DE), rgb(0x10231C))
                } else {
                    let (background, border) = SolidWorksFileKind::Part.colors();
                    (background, border, rgb(0xE5EDF5), rgb(0x10233A))
                };
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .px(px(scale(12.0)))
                    // Vertical padding absorbs the reduced node height: text
                    // sizes and text gaps are unchanged.
                    .py(px(scale(7.0)))
                    .gap(px(scale(4.0)))
                    .rounded(px(scale(8.0)))
                    .bg(background)
                    .border_1()
                    .border_color(border)
                    .text_color(rgb(0xECEFF4))
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .font_bold()
                            .text_size(px(font(14.0)))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .text_size(px(font(11.0)))
                            .text_color(subtitle_color)
                            .truncate()
                            .child(subtitle.to_owned()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(scale(6.0)))
                            .child(
                                div().text_size(px(font(10.0))).child(
                                    NodeData::component_kind_label(
                                        *is_assembly,
                                        sheet_metal.is_sheet_metal,
                                    ),
                                ),
                            )
                            .children((*quantity > 1).then(|| {
                                div()
                                    .flex_shrink_0()
                                    .p(px(scale(4.0)))
                                    .rounded_full()
                                    .bg(border)
                                    .text_color(badge_text_color)
                                    .font_bold()
                                    .text_size(px(font(10.0)))
                                    .child(format!("×{quantity}"))
                            })),
                    )
                    // No empty placeholder div here: an empty text child still
                    // occupies a full line box at the default (unscaled) font
                    // size, which overflowed the fixed node height and made
                    // the flex column compress the title and subtitle until
                    // their text was clipped — worst on nodes carrying the
                    // quantity badge, whose taller row adds to the overflow.
                    .children((*suppressed || *hidden).then(|| {
                        div()
                            .text_size(px(font(10.0)))
                            .text_color(rgb(0xF2D38A))
                            .child(if *suppressed {
                                "Composant supprimé"
                            } else {
                                "Composant masqué"
                            })
                    }))
            }
            NodeData::Operation { .. } => {
                // "Process" launches the operation's action on its source
                // files. ctx.nodrag keeps the press on the button instead of
                // dragging the parent card.
                let host = host.clone();
                let node_id = ctx.item.id;
                let show_button = running_stage.is_none();
                let process_button = div()
                    .id(format!("process-{node_id:?}"))
                    .test_support()
                    .aria_label("Process")
                    .flex_none()
                    .px(px(scale(8.0)))
                    .h(px(scale(20.0)))
                    .rounded(px(scale(5.0)))
                    .bg(rgb(0xE67E22))
                    .text_color(rgb(0xFFFFFF))
                    .font_bold()
                    .text_size(px(font(10.0)))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(0xF5B041)))
                    .on_click(move |_, window, cx| {
                        if let Some(host) = &host {
                            let _ = host.update(cx, |this, cx| {
                                this.process_operation(node_id, window, cx);
                            });
                        }
                    })
                    .child("Process");
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .px(px(scale(12.0)))
                    // Vertical padding absorbs the reduced node height: text
                    // sizes and text gaps are unchanged.
                    .py(px(scale(6.0)))
                    .gap(px(scale(8.0)))
                    .rounded(px(scale(8.0)))
                    // Orange identity for operation nodes: soft orange fill with
                    // a vivid orange border, same lightness relationship as the
                    // other node kinds.
                    .bg(rgb(0xE0A552))
                    .border_1()
                    .border_color(rgb(0xE67E22))
                    .text_color(rgb(0xECEFF4))
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .font_bold()
                            .text_size(px(font(15.0)))
                            .text_color(rgb(0xFFFFFF))
                            .truncate()
                            .child(node.data.display_name()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(scale(6.0)))
                            .child(div().text_size(px(font(11.0))).child(kind))
                            .children(running_stage.map(|stage| {
                                div()
                                    .overflow_hidden()
                                    .text_size(px(font(10.0)))
                                    .font_bold()
                                    .text_color(rgb(0x5F3500))
                                    .truncate()
                                    .child(stage)
                            }))
                            .children(show_button.then(|| ctx.nodrag(process_button))),
                    )
            }
            // Encompassing frame: a quiet backdrop behind its members (the
            // node sits at z_index -1), titled with the grouped file count.
            NodeData::Group { label, source_paths } => div()
                .flex()
                .flex_col()
                .size_full()
                .p(px(scale(10.0)))
                .rounded(px(scale(10.0)))
                .bg(rgb(0x1B2836))
                .border_1()
                .border_color(rgb(0x3E5C76))
                .text_color(rgb(0x9FB3C8))
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .font_semibold()
                        .text_size(px(font(13.0)))
                        .truncate()
                        .child(format!("{label} · {} fichiers", source_paths.len())),
                ),
        };

        let port_size = scale(10.0).max(6.0);
        // Pastille visible alignée sur le côté : à fleur du bord, dans la zone
        // de padding (12 px), pour ne chevaucher ni le texte ni déborder du
        // nœud. Le point d'ancrage du lien (bord des bounds du port) tombe au
        // centre.
        let dot = |side: HandlePosition, ratio: f32, fill: Rgba, border: Rgba| {
            let top = px((ctx.item.screen_size.height - port_size) * ratio);
            match side {
                HandlePosition::Left => div().absolute().left(px(0.0)).top(top),
                HandlePosition::Right => div().absolute().right(px(0.0)).top(top),
                _ => div().absolute(),
            }
            .size(px(port_size))
            .rounded_full()
            .bg(fill)
            .border_1()
            .border_color(border)
        };
        // `ratio` positions the dot along the side (0.5 = centered): the
        // orange operations dot sits above the centered hierarchy-side dot.
        // The recorder canvas makes the port hit-testable at its exact dot.
        let port_handle = |port: PortId,
                           side: HandlePosition,
                           ratio: f32,
                           fill: Rgba,
                           border: Rgba| {
            let recorder = ctx.clone();
            let handle = gpui_kit::canvas(
                move |bounds, _, _| {
                    recorder.record_port_bounds(port, side, bounds);
                },
                |_, (), _, _| {},
            );
            let top = px((ctx.item.screen_size.height - port_size) * ratio);
            let handle = match side {
                HandlePosition::Left => handle.absolute().left(px(port_size / 2.0)).top(top),
                HandlePosition::Right => handle.absolute().right(px(port_size / 2.0)).top(top),
                _ => handle.absolute(),
            }
            .size(px(port_size));
            div().child(handle).child(dot(side, ratio, fill, border))
        };
        let hierarchy_dot = (rgb(0xE8F4EE), rgb(0x57B894));
        let orange_dot = (rgb(0xE67E22), rgb(0xF5B041));
        // Hierarchy-side dots on every node: they mark where the derived
        // branch lines attach (side centers). File nodes carry no in/out
        // ports, so their dots are pure decoration and dragging them moves
        // the node instead of starting a wire; group nodes still own the
        // ports and record their bounds for hit-testing.
        let hierarchy_handle = |port: Option<PortId>, side: HandlePosition| match port {
            Some(port) => port_handle(port, side, 0.5, hierarchy_dot.0, hierarchy_dot.1),
            None => dot(side, 0.5, hierarchy_dot.0, hierarchy_dot.1),
        };
        let is_operation = matches!(&node.data, NodeData::Operation { .. });
        let handles = if is_operation {
            // Operation nodes carry a single connector: their input port,
            // drawn orange at the middle of the left side where the incoming
            // wire attaches. No white junction dots, no right-side connector.
            div()
                .absolute()
                .inset_0()
                .children(input_port.map(|port| {
                    port_handle(port, HandlePosition::Left, 0.5, orange_dot.0, orange_dot.1)
                }))
        } else {
            div()
                .absolute()
                .inset_0()
                .child(hierarchy_handle(input_port, HandlePosition::Left))
                .child(hierarchy_handle(output_port, HandlePosition::Right))
                // Orange operations connector, above the hierarchy-side dot.
                .children(operation_port.map(|port| {
                    port_handle(
                        port,
                        HandlePosition::Right,
                        OPERATION_PORT_RATIO,
                        orange_dot.0,
                        orange_dot.1,
                    )
                }))
        };
        div()
            .h(px(ctx.item.screen_size.height))
            .w(px(ctx.item.screen_size.width))
            .overflow_hidden()
            .child(card)
            .child(handles)
            .into_any_element()
    })
}
