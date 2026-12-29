//! macOS and Linux.

/// Nothing to do: neither system looks beside the program for a library that is
/// asked for by its bare name.
pub(crate) fn search_system_libraries_only() {}

/// Whether there is something to open a window on. Only Linux can lack it in a
/// way that shows beforehand: neither X11 nor Wayland is named.
pub(crate) fn has_display() -> bool {
    !cfg!(target_os = "linux")
        || ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

/// The toolkit's options around `viewport`: OpenGL, as it is set up by default.
pub(crate) fn native_options(viewport: egui::ViewportBuilder) -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport,
        ..Default::default()
    }
}

/// For the tests: here the renderer is not set up in code.
pub(crate) fn renderer_setup_printed() -> String {
    String::from("the toolkit's own")
}
