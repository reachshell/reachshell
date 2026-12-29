//! For the test `a_library_beside_the_program_is_not_loaded_by_name`: asks for
//! `planted.dll` by its bare name, as the graphics libraries ask for theirs, and
//! says whether it was loaded. Prepares itself as the app does, unless it is
//! called with an argument.

/// The one call without a safe form.
#[allow(unsafe_code)]
mod platform {
    #[cfg(windows)]
    pub fn loads(name: &str) -> bool {
        use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: `name` ends with a zero and outlives the call. The library is a
        // copy of one of the system's, whose start-up code asks nothing of us.
        !unsafe { LoadLibraryW(name.as_ptr()) }.is_null()
    }

    /// The question is one about Windows.
    #[cfg(not(windows))]
    pub fn loads(_name: &str) -> bool {
        false
    }
}

fn main() {
    if std::env::args_os().len() == 1 {
        reach_gui::testing::search_system_libraries_only();
    }
    let loaded = platform::loads("planted.dll");
    println!("{}", if loaded { "loaded" } else { "not loaded" });
}
