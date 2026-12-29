//! Windows.

use std::sync::Arc;

use eframe::egui_wgpu::WgpuSetupCreateNew;
use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};

/// From here on a library that is asked for by its bare name comes from the
/// system directory or not at all. Without it Windows looks first in the
/// program's own directory, which for a download is a folder that others can put
/// files into. The libraries the program file itself names are covered by its
/// link flag (`build.rs`); one asked for by its path is covered by neither.
#[allow(unsafe_code)]
pub(crate) fn search_system_libraries_only() {
    // SAFETY: the call takes a number and no pointer, and may be made from any
    // thread at any time.
    let done = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if done == 0 {
        // Windows refuses only a value it does not know, and every version the
        // app runs on knows this one: no test can bring this about. It ends the
        // program all the same, for going on would be the open door.
        std::process::exit(2);
    }
}

/// Windows always has something to open a window on.
pub(crate) fn has_display() -> bool {
    true
}

/// The toolkit's options around `viewport`, with the renderer set up here. The
/// toolkit's default makes a setup of its own first, which reads variables. That
/// one loads nothing and is dropped here; everything else of the default stays.
pub(crate) fn native_options(viewport: egui::ViewportBuilder) -> eframe::NativeOptions {
    let mut options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    options.wgpu_options.wgpu_setup = renderer_setup().into();
    options
}

/// Direct3D 12, made from nothing but this code and the plain `Default` of
/// `wgpu`'s types, which reads no variable. The toolkit's own setup, and every
/// constructor of it, reads `WGPU_` ones, among them
/// `WGPU_DX12_AGILITY_SDK_PATH`: a directory for Direct3D to load its runtime
/// from. A program without elevation can set that for an elevated app too, so no
/// field here may come from the environment.
pub(crate) fn renderer_setup() -> WgpuSetupCreateNew {
    WgpuSetupCreateNew {
        instance_descriptor: wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            flags: wgpu::InstanceFlags::from_build_config(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            backend_options: wgpu::BackendOptions {
                dx12: wgpu::Dx12BackendOptions {
                    // Part of Windows; the other one would have to be shipped.
                    shader_compiler: wgpu::Dx12Compiler::Fxc,
                    agility_sdk: None,
                    ..Default::default()
                },
                ..Default::default()
            },
            display: None,
        },
        display_handle: None,
        // A window of text.
        power_preference: wgpu::PowerPreference::LowPower,
        native_adapter_selector: None,
        device_descriptor: Arc::new(|_| wgpu::DeviceDescriptor {
            label: Some("reachshell"),
            required_limits: wgpu::Limits {
                // A window as large as a 4K screen or larger.
                max_texture_dimension_2d: 8192,
                ..Default::default()
            },
            ..Default::default()
        }),
    }
}

/// For the tests: as the window gets it, not only as it is written above.
pub(crate) fn renderer_setup_printed() -> String {
    let options = native_options(egui::ViewportBuilder::default());
    format!("{:?}", options.wgpu_options.wgpu_setup)
}
