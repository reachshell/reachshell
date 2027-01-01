//! Windows: a process that inherits the three handles it is given and nothing
//! else.
//!
//! Windows copies every inheritable handle of a parent into a child, among them
//! pipes that were handed down to this program by whoever started it. A child
//! that lives longer than this program would keep them open, and their reader
//! would wait for it. The list of the handles to inherit, which the standard
//! library cannot yet pass on, is what rules that out.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;

use windows_sys::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, STILL_ACTIVE, SetHandleInformation,
};
use windows_sys::Win32::System::Threading::{
    CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
};

fn done(answer: i32) -> io::Result<()> {
    if answer == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// An attribute list with room for one attribute.
struct Attributes {
    /// Of `usize`, for the alignment. Holds the list itself.
    memory: Vec<usize>,
}

impl Attributes {
    fn new() -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: with no list the call only writes the size it needs to
        // `size`, which is valid. It reports that as a failure.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
        let mut memory = vec![0_usize; size.div_ceil(size_of::<usize>())];
        // SAFETY: `memory` is aligned and at least `size` bytes long, as the
        // call above asked for one attribute.
        done(unsafe {
            InitializeProcThreadAttributeList(memory.as_mut_ptr().cast(), 1, 0, &mut size)
        })?;
        Ok(Self { memory })
    }

    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.memory.as_mut_ptr().cast()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: the list was initialised, and is deleted once.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}

/// Starts `program` with the command line and the environment block, both as
/// [`command_line`](super::command_line) makes them, and `standard` as its
/// standard input, output and error. It inherits those and no other handle. It
/// starts in `directory`, which ends in NUL, or in that of this process.
pub(crate) fn create_process(
    program: &[u16],
    command_line: &[u16],
    environment: &[u16],
    directory: Option<&[u16]>,
    standard: [&OwnedHandle; 3],
    flags: u32,
) -> io::Result<OwnedHandle> {
    if program.last() != Some(&0)
        || command_line.last() != Some(&0)
        || !environment.ends_with(&[0, 0])
        || directory.is_some_and(|directory| directory.last() != Some(&0))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let handles: [HANDLE; 3] = standard.map(|handle| handle.as_raw_handle());
    for handle in handles {
        // SAFETY: the handle is open, being borrowed from its owner. The call
        // changes one flag of it and passes no memory.
        done(unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) })?;
    }
    let mut attributes = Attributes::new()?;
    // SAFETY: the list is initialised. `handles` is an array of the length
    // given, and both live until the process has been created, after which the
    // list is deleted before the array goes.
    done(unsafe {
        UpdateProcThreadAttribute(
            attributes.list(),
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handles.as_ptr().cast::<c_void>(),
            size_of_val(&handles),
            ptr::null_mut(),
            ptr::null(),
        )
    })?;

    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    [
        startup.StartupInfo.hStdInput,
        startup.StartupInfo.hStdOutput,
        startup.StartupInfo.hStdError,
    ] = handles;
    startup.lpAttributeList = attributes.list();
    // The call may write to the command line.
    let mut command_line = command_line.to_vec();
    let mut made = PROCESS_INFORMATION::default();
    // SAFETY: `program`, `command_line` and `directory`, if there is one, end in
    // NUL and `environment` in two, checked above. `startup` is an extended one of
    // the size in `cb`, as the flag says, and it, the attribute list, the handle
    // array and `made` are valid for the whole call. No security attributes are
    // passed.
    done(unsafe {
        CreateProcessW(
            program.as_ptr(),
            command_line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            flags | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
            environment.as_ptr().cast::<c_void>(),
            directory.map_or(ptr::null(), <[u16]>::as_ptr),
            &startup.StartupInfo,
            &mut made,
        )
    })?;
    // SAFETY: the call succeeded, so both are open handles that nothing else
    // owns. The one of the thread is closed at once.
    let (process, _thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(made.hProcess),
            OwnedHandle::from_raw_handle(made.hThread),
        )
    };
    Ok(process)
}

/// Ends a process. One that has ended already is no failure.
pub(crate) fn terminate(process: &OwnedHandle) -> io::Result<()> {
    // SAFETY: the handle is open for the duration of the call, which takes no
    // pointer.
    if unsafe { TerminateProcess(process.as_raw_handle(), 1) } != 0 {
        return Ok(());
    }
    let failed = io::Error::last_os_error();
    let mut status = 0;
    // SAFETY: the handle is open, and `status` is writable for the call.
    let asked = unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut status) };
    if asked != 0 && status != STILL_ACTIVE as u32 {
        return Ok(());
    }
    Err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The system reads each of the four to its end, so one without an end must
    /// not reach it.
    #[test]
    fn what_does_not_end_in_nul_is_not_given_to_the_system() {
        let nothing = || {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("NUL")
                .unwrap();
            OwnedHandle::from(file)
        };
        let standard = [nothing(), nothing(), nothing()];
        let ended: &[u16] = &[u16::from(b'x'), 0, 0];
        let open: &[u16] = &[u16::from(b'x')];
        for (program, command_line, environment, directory) in [
            (open, ended, ended, None),
            (ended, open, ended, None),
            (ended, ended, &ended[..2], None),
            (ended, ended, ended, Some(open)),
        ] {
            let [input, output, error] = &standard;
            let refused = create_process(
                program,
                command_line,
                environment,
                directory,
                [input, output, error],
                0,
            )
            .unwrap_err();
            // Ours, and not an answer of the system.
            assert_eq!(refused.raw_os_error(), None, "{refused}");
            assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn a_process_that_cannot_be_ended_is_said_and_one_that_has_is_not() {
        let file = std::fs::OpenOptions::new().write(true).open("NUL").unwrap();
        assert!(terminate(&OwnedHandle::from(file)).is_err());

        let mut child = std::process::Command::new("cmd")
            .args(["/C", "exit", "0"])
            .spawn()
            .unwrap();
        child.wait().unwrap();
        terminate(&OwnedHandle::from(child)).unwrap();
    }
}
