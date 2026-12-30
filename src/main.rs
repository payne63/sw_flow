mod bom;
mod editor;
mod flatlist;
mod node_data;
mod operations;
mod persistence;
mod renderer;
mod workflow;

#[cfg(test)]
mod tests;

use editor::SwFlowEditor;
use gpui_kit::*;

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                window.set_window_title("SolidWorks Flow");
                cx.new(|cx| SwFlowEditor::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
