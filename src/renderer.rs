use crate::node_data::{NodeData, SolidWorksFileKind, description, part_number};
use crate::workflow::{CanvasStore, INPUT_PORT_KEY, OUTPUT_PORT_KEY};
use gpui_kit::base::StyledExt;
use gpui_kit::*;
use jellyflow::*;
use jellyflow_gpui_kit::*;

pub(crate) fn canvas_appearance() -> CanvasAppearance {
    CanvasAppearance::default()
        .with_theme(CanvasTheme::dark())
        .with_chrome(CanvasChromeStyle::gpui_defaults().with_focus_rings([(0.0, 2.0); 2]))
}

pub(crate) fn create_node_renderer() -> NodeRenderer<CanvasStore> {
    node_renderer_mut(|store, ctx, _window, cx| {
        let graph: &CanvasStore = store.read(cx);
        let node = graph.graph().nodes.get(&ctx.item.id).unwrap();
        let kind = node.kind.clone();
        ctx.set_accessible_label(node.data.display_name());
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

        let card = match &node.data {
            NodeData::SolidWorksInput {
                path,
                file_kind,
                properties,
            } => {
                let (background, border) = file_kind.colors();
                let title = part_number(properties, path);
                let description = description(properties);

                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .p(px(scale(12.0)))
                    .gap(px(scale(8.0)))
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
                            .text_size(px(font(15.0)))
                            .truncate()
                            .child(title),
                    )
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .text_size(px(font(13.0)))
                            .text_color(rgb(0xE5EDF5))
                            .truncate()
                            .child(description),
                    )
                    .child(div().text_size(px(font(11.0))).child(kind))
            }
            NodeData::BomComponent {
                name,
                path,
                file_path,
                is_assembly,
                suppressed,
                hidden,
                quantity,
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
                    .p(px(scale(12.0)))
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
                            .child(div().text_size(px(font(10.0))).child(if *is_assembly {
                                "Sous-ensemble"
                            } else {
                                "Pièce"
                            }))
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
                    .child(if *suppressed || *hidden {
                        div()
                            .text_size(px(font(10.0)))
                            .text_color(rgb(0xF2D38A))
                            .child(if *suppressed {
                                "Composant supprimé"
                            } else {
                                "Composant masqué"
                            })
                    } else {
                        div().child("")
                    })
            }
            NodeData::Operation { .. } => div()
                .flex()
                .flex_col()
                .size_full()
                .p(px(scale(12.0)))
                .gap(px(scale(8.0)))
                .rounded(px(scale(8.0)))
                .bg(rgb(0x8DC7B7))
                .border_1()
                .border_color(rgb(0x22D6A7))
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
                .child(div().text_size(px(font(11.0))).child(kind)),
        };

        let port_size = scale(10.0).max(6.0);
        let port_handle = |port: PortId, side: HandlePosition| {
            let recorder = ctx.clone();
            let handle = gpui_kit::canvas(
                move |bounds, _, _| {
                    recorder.record_port_bounds(port, side, bounds);
                },
                |_, (), _, _| {},
            );
            let handle =
                match side {
                    HandlePosition::Left => handle
                        .absolute()
                        .left(px(port_size / 2.0))
                        .top(px((ctx.item.screen_size.height - port_size) / 2.0)),
                    HandlePosition::Right => handle
                        .absolute()
                        .right(px(port_size / 2.0))
                        .top(px((ctx.item.screen_size.height - port_size) / 2.0)),
                    _ => handle.absolute(),
                }
                .size(px(port_size));
            // Pastille visible alignée sur le port : à fleur du bord, dans la zone de
            // padding (12 px), pour ne chevaucher ni le texte ni déborder du nœud.
            // Le point d'ancrage du lien (bord des bounds du port) tombe au centre.
            let dot = match side {
                HandlePosition::Left => div()
                    .absolute()
                    .left(px(0.0))
                    .top(px((ctx.item.screen_size.height - port_size) / 2.0)),
                HandlePosition::Right => div()
                    .absolute()
                    .right(px(0.0))
                    .top(px((ctx.item.screen_size.height - port_size) / 2.0)),
                _ => div().absolute(),
            }
            .size(px(port_size))
            .rounded_full()
            .bg(rgb(0xE8F4EE))
            .border_1()
            .border_color(rgb(0x57B894));
            div().child(handle).child(dot)
        };
        let handles = div()
            .absolute()
            .inset_0()
            .children(input_port.map(|port| port_handle(port, HandlePosition::Left)))
            .children(output_port.map(|port| port_handle(port, HandlePosition::Right)));
        div()
            .h(px(ctx.item.screen_size.height))
            .w(px(ctx.item.screen_size.width))
            .overflow_hidden()
            .child(card)
            .child(handles)
            .into_any_element()
    })
}
