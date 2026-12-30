//! The calls into Windows about integrity labels: the level of this process, the
//! label of what is behind a handle, and a directory that is made with one.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{NonNull, null_mut};

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    ACL, GetTokenInformation, LABEL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    SECURITY_ATTRIBUTES, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TokenIntegrityLevel,
};
use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::super::label::{Label, directory_descriptor, labels_in, level_in_answer, only_label};
use super::places::units;

/// Room for a label in the information of a token, in 8-byte words: a pointer,
/// the attributes and a SID, which has at most 68 bytes.
const TOKEN_LABEL_WORDS: usize = 16;

/// Memory the system allocated for the caller.
struct Allocated(*mut c_void);

impl Drop for Allocated {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: the pointer came from a call that hands out memory for
        // `LocalFree`, and nothing that borrows it outlives this value.
        unsafe { LocalFree(self.0) };
    }
}

/// The integrity level in a token that was opened to query it.
#[allow(unsafe_code)]
fn level_in(token: BorrowedHandle<'_>) -> io::Result<u32> {
    let mut room = [0_u64; TOKEN_LABEL_WORDS];
    let size = u32::try_from(size_of_val(&room)).map_err(io::Error::other)?;
    let mut used = 0;
    // SAFETY: the handle is open for as long as it is borrowed, `size` is the
    // size of `room` in bytes, and both out pointers are to locals.
    let read = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenIntegrityLevel,
            room.as_mut_ptr().cast(),
            size,
            &mut used,
        )
    };
    if read == 0 {
        return Err(io::Error::last_os_error());
    }
    let used = usize::try_from(used).map_err(io::Error::other)?;
    if used < size_of::<TOKEN_MANDATORY_LABEL>() {
        return Err(io::Error::other("the system says too little of a token"));
    }
    const { assert!(size_of::<TOKEN_MANDATORY_LABEL>() <= TOKEN_LABEL_WORDS * 8) };
    let start = room.as_ptr();
    // SAFETY: `room` is at least as large as this structure, as is checked above
    // when this is compiled, wholly initialised and, as 8-byte words, aligned for
    // it. It is plain data, for which every pattern of bits is a value.
    let label = unsafe { start.cast::<TOKEN_MANDATORY_LABEL>().read() };
    // The SID is behind it in `room`. Its pointer is not followed, but tells where.
    let bytes: Vec<u8> = room.iter().flat_map(|word| word.to_ne_bytes()).collect();
    level_in_answer(&bytes, used, start.addr(), label.Label.Sid.addr())
}

/// The integrity level of this process.
#[allow(unsafe_code)]
pub fn own_level() -> io::Result<u32> {
    let mut token = null_mut();
    // SAFETY: the handle of the current process is always valid and is not
    // closed; the out pointer is to a local.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if token.is_null() {
        return Err(io::Error::other("the token of this process has no handle"));
    }
    // SAFETY: the call above succeeded and set this handle, which is not null;
    // nothing else owns it.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    level_in(token.as_handle())
}

/// The integrity label of the object behind an open handle; `None` if it has
/// none of its own, which Windows treats as Medium, or more than one.
pub fn label_of(object: BorrowedHandle<'_>) -> io::Result<Option<Label>> {
    Ok(only_label(&labels_of(object)?))
}

/// All integrity labels that apply to the object behind an open handle, as far
/// as Windows gives them back.
#[allow(unsafe_code)]
pub fn labels_of(object: BorrowedHandle<'_>) -> io::Result<Vec<Label>> {
    let mut list: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: the handle is open for as long as it is borrowed. The two out
    // pointers are to locals; the parts not asked for may be null.
    let status = unsafe {
        GetSecurityInfo(
            object.as_raw_handle(),
            SE_KERNEL_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut list,
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status.cast_signed()));
    }
    // `list` points into the descriptor, which lives to the end of this function.
    let _descriptor = Allocated(descriptor);
    // Without a list there is no label.
    let Some(list) = NonNull::new(list) else {
        return Ok(Vec::new());
    };
    // SAFETY: `list` is not null, as was just checked, and the descriptor it points
    // into has not been freed. Taken from Windows, and not checked: a list that a
    // successful `GetSecurityInfo` returns is a valid one, of which all `AclSize`
    // bytes, the header included, are allocated and initialised within the
    // descriptor. Its alignment is not relied on.
    let header = unsafe { list.read_unaligned() };
    let size = usize::from(header.AclSize);
    if size < size_of::<ACL>() {
        return Err(io::Error::other("an access list is malformed"));
    }
    // SAFETY: as above: that all `size` bytes are there is taken from Windows. Bytes
    // need no alignment, and nothing writes to them or frees them while the slice
    // is used.
    let bytes = unsafe { std::slice::from_raw_parts(list.cast::<u8>().as_ptr(), size) };
    labels_in(bytes)
}

/// Creates the directory `path` with `label`, in the call that creates it, so
/// that it is never there without. What is made inside gets the label too.
/// Owner and access list are what they are for any new directory.
///
/// # Errors
///
/// [`io::ErrorKind::AlreadyExists`] if anything has the name, and an error for a
/// level above that of this process.
#[allow(unsafe_code)]
pub fn create_labelled_dir(path: &Path, label: Label) -> io::Result<()> {
    let path = units(path.as_os_str())?;
    let text = units(directory_descriptor(label)?.as_ref())?;
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: `text` ends with a NUL and lives to the end of the call. The out
    // pointer is to a local, and the size, which is not asked for, may be null.
    let read = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    };
    if read == 0 {
        return Err(io::Error::last_os_error());
    }
    let _descriptor = Allocated(descriptor);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).map_err(io::Error::other)?,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // SAFETY: `path` ends with a NUL. `attributes` has its own size and the
    // descriptor that the call above made, which is freed only when this function
    // returns. Both are only read, and only during the call.
    if unsafe { CreateDirectoryW(path.as_ptr(), &raw const attributes) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File, OpenOptions};
    use std::ptr::null;

    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::{
        DuplicateTokenEx, GetLengthSid, PSID, SID_AND_ATTRIBUTES, SecurityImpersonation,
        SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_DUPLICATE, TOKEN_IMPERSONATE,
        TokenImpersonation,
    };
    use windows_sys::Win32::System::Threading::SetThreadToken;

    use super::super::super::label::{NO_READ_UP, NO_WRITE_UP};
    use super::super::places::{create_dir_in, hold_dir};
    use super::*;

    const LOW: u32 = 0x1000;
    const MEDIUM: u32 = 0x2000;
    const HIGH: u32 = 0x3000;
    /// `SE_GROUP_INTEGRITY`.
    const INTEGRITY: u32 = 0x20;
    const ERROR_ACCESS_DENIED: i32 = 5;

    /// Says that a test did its checks, or that it did not because this process
    /// is not elevated, past the capture of the test runner. Where
    /// `REQUIRE_ELEVATED_TESTS` is set not to be elevated is a failure.
    fn elevated() -> bool {
        let elevated = own_level().unwrap() >= HIGH;
        let asked = std::env::var_os("REQUIRE_ELEVATED_TESTS").is_some();
        assert!(elevated || !asked, "this process is not elevated");
        let said: &[u8] = if elevated {
            b"as elevated: checked\n"
        } else {
            b"SKIPPED: this process is not elevated\n"
        };
        io::Write::write_all(&mut io::stderr(), said).unwrap();
        elevated
    }

    /// Both policies, at the level of this process.
    fn own_label() -> Label {
        Label {
            level: own_level().unwrap(),
            mask: NO_WRITE_UP | NO_READ_UP,
        }
    }

    #[test]
    fn as_elevated_a_labelled_folder_reads_back_its_label() {
        if !elevated() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        create_labelled_dir(&folder, own_label()).unwrap();
        let held = hold_dir(&folder).unwrap();
        assert_eq!(label_of(held.as_handle()).unwrap(), Some(own_label()));
        // One that is there is not taken over, nor given the label.
        let plain = dir.path().join("plain");
        fs::create_dir(&plain).unwrap();
        let there = create_labelled_dir(&plain, own_label()).unwrap_err();
        assert_eq!(there.kind(), io::ErrorKind::AlreadyExists);
        let held = hold_dir(&plain).unwrap();
        assert_eq!(label_of(held.as_handle()).unwrap(), None);
    }

    #[test]
    fn as_elevated_what_is_made_inside_has_the_label_too() {
        if !elevated() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        create_labelled_dir(&folder, own_label()).unwrap();
        let held = hold_dir(&folder).unwrap();
        let inside = create_dir_in(&held, "inside".as_ref()).unwrap();
        assert_eq!(label_of(inside.as_handle()).unwrap(), Some(own_label()));
        let file = folder.join("inside").join("file");
        fs::write(&file, "text").unwrap();
        let open = File::open(&file).unwrap();
        assert_eq!(label_of(open.as_handle()).unwrap(), Some(own_label()));
        drop(open);

        // And it is what keeps lower levels out, not the access list.
        let refused_at = |level| {
            let (inside, file) = (folder.join("inside"), file.clone());
            let tries = std::thread::spawn(move || {
                lower_this_thread(level);
                [
                    fs::read(&file).map(drop),
                    OpenOptions::new().append(true).open(&file).map(drop),
                    fs::write(inside.join("new"), ""),
                    fs::create_dir(inside.join("newer")),
                    fs::read_dir(&inside).map(drop),
                    fs::remove_file(&file),
                ]
                .map(|done| done.err().and_then(|error| error.raw_os_error()))
            });
            tries.join().unwrap()
        };
        let below = refused_at(one_level_down());
        assert_eq!(below, [Some(ERROR_ACCESS_DENIED); 6]);
        assert_eq!(refused_at(own_level().unwrap()), [None; 6]);
    }

    #[test]
    fn a_label_above_the_own_level_or_a_cut_name_makes_no_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        let above = Label {
            level: own_level().unwrap() + 0x1000,
            ..own_label()
        };
        create_labelled_dir(&folder, above).unwrap_err();
        // The system would end the name at the NUL.
        let cut = create_labelled_dir(&dir.path().join("folder\0more"), own_label());
        assert_eq!(cut.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert!(!folder.exists());
    }

    /// The level below that of this process. What has no label counts as Medium,
    /// so beside an elevated process only this one shows that there is one.
    fn one_level_down() -> u32 {
        match own_level().unwrap() {
            level if level > MEDIUM => MEDIUM,
            level if level > LOW => LOW,
            _ => 0,
        }
    }

    /// Gives the calling thread, and it alone, the token of this process with the
    /// integrity level `level`.
    #[allow(unsafe_code)]
    fn lower_this_thread(level: u32) {
        let text = units(format!("S-1-16-{level}").as_ref()).unwrap();
        let (mut own, mut lowered) = (null_mut(), null_mut());
        let mut sid: PSID = null_mut();
        // SAFETY: the handle of the current process is always valid; the out
        // pointer is to a local.
        let opened = unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY, &mut own)
        };
        assert_ne!(opened, 0, "{}", io::Error::last_os_error());
        // SAFETY: the call above opened this handle, and nothing else owns it.
        let own = unsafe { OwnedHandle::from_raw_handle(own) };
        // SAFETY: the token is open, no attributes are given, and the out pointer
        // is to a local.
        let copied = unsafe {
            DuplicateTokenEx(
                own.as_raw_handle(),
                TOKEN_ADJUST_DEFAULT | TOKEN_IMPERSONATE | TOKEN_QUERY,
                null(),
                SecurityImpersonation,
                TokenImpersonation,
                &mut lowered,
            )
        };
        assert_ne!(copied, 0, "{}", io::Error::last_os_error());
        // SAFETY: as for the first handle.
        let lowered = unsafe { OwnedHandle::from_raw_handle(lowered) };
        // SAFETY: `text` is a NUL-terminated string, the out pointer is to a
        // local.
        let read = unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut sid) };
        assert_ne!(read, 0, "{}", io::Error::last_os_error());
        let _sid = Allocated(sid);
        let label = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: sid,
                Attributes: INTEGRITY,
            },
        };
        // SAFETY: `sid` is the valid SID of the call above.
        let length = unsafe { GetLengthSid(sid) };
        let size = u32::try_from(size_of_val(&label)).unwrap() + length;
        // SAFETY: the token is open, `label` is the structure this class takes,
        // and it and its SID outlive the call.
        let set = unsafe {
            SetTokenInformation(
                lowered.as_raw_handle(),
                TokenIntegrityLevel,
                (&raw const label).cast(),
                size,
            )
        };
        assert_ne!(set, 0, "{}", io::Error::last_os_error());
        // SAFETY: no thread is named, which means the calling one, and the token
        // is one to impersonate with. The thread keeps a reference of its own.
        let taken = unsafe { SetThreadToken(null(), lowered.as_raw_handle()) };
        assert_ne!(taken, 0, "{}", io::Error::last_os_error());
    }
}
