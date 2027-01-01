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
        // AllAssets embeds the complete Lucide catalog: the default Assets
        // bundle (107 icons) lacks FilePlus, Save and X, which rendered
        // invisible in the top strip.
        .with_assets(gpui_kit::assets::AllAssets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx| {
            gpui_kit::init(cx);
            // The canvas and the top strip paint their own dark colors, but
            // the component palette initializes light: dialogs and other
            // palette-driven widgets rendered on white. Keep the whole
            // application on the dark theme.
            gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
            // Align every popover surface (the operation menu, hover cards)
            // with the #2C2C2C of the info popups: swap the dark theme's
            // popover color, then reload so every derived token follows.
            let mut dark = (*gpui_kit::component::Theme::global(cx).dark_theme).clone();
            dark.colors.popover = Some("#2C2C2C".into());
            gpui_kit::component::Theme::global_mut(cx).dark_theme = std::rc::Rc::new(dark);
            gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
            // Wide enough for the top strip at its 16px font: the OS default
            // width would clip the search field off the right edge.
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(60.0), px(60.0)),
                    size(px(1440.0), px(900.0)),
                ))),
                ..WindowOptions::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("SolidWorks Flow");
                cx.new(|cx| SwFlowEditor::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
