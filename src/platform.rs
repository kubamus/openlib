//! The few things that Windows and the Unix systems do differently, and that the library and
//! the desktop app both need.

use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::Command,
};

/// `canonicalize`, but with the path as people write it.
pub trait Canonical {
    /// The real path of what is there. On Windows without the `\\?\` that `canonicalize` puts
    /// in front: it would be shown, stored and exported. Long paths keep working without it,
    /// because the standard library adds it to them by itself.
    fn canonical(&self) -> io::Result<PathBuf>;
}

impl Canonical for Path {
    fn canonical(&self) -> io::Result<PathBuf> {
        let path = self.canonicalize()?;
        #[cfg(windows)]
        let path = windows::plain(path);
        Ok(path)
    }
}

/// Whether a path from the library can name something on this computer. A library also keeps the
/// paths of other systems, and Windows would take `/Music/a.mp3`, `\Music\a.mp3` or `C:a.mp3` for
/// a file on the current drive. So ask this before such a path is opened, read or changed.
pub(crate) fn is_local(path: &Path) -> bool {
    path.is_absolute()
}

/// Whether a path from the library leads to a file on this computer.
pub(crate) fn local_file(path: &Path) -> bool {
    is_local(path) && path.is_file()
}

/// A command for a helper program. On Windows it opens no console window.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(::windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    }
    command
}

/// Where the files that come with the packaged app are, by the folder of the program.
pub fn resources() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let folder = program.parent()?;
    if cfg!(windows) {
        Some(folder.to_owned())
    } else {
        Some(folder.parent()?.join("Resources"))
    }
}

#[cfg(windows)]
pub use windows::data_folder;
#[cfg(windows)]
pub(crate) use windows::{details, free_space, make_private, open_for_details, only_ours, system_folder};

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        fs::{File, OpenOptions},
        os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
        path::{Component, Prefix},
    };

    use ::windows::{
        Win32::{
            Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree},
            Security::{
                Authorization::{
                    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
                    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
                },
                DACL_SECURITY_INFORMATION, GetFileSecurityW, GetTokenInformation,
                PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SetFileSecurityW,
                TOKEN_QUERY, TOKEN_USER, TokenUser,
            },
            Storage::FileSystem::{
                BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
                FILE_FLAG_OPEN_REPARSE_POINT, FileBasicInfo, GetDiskFreeSpaceExW,
                GetFileInformationByHandle, GetFileInformationByHandleEx,
            },
            System::{
                SystemInformation::GetSystemDirectoryW,
                Threading::{GetCurrentProcess, OpenProcessToken},
            },
        },
        core::{HSTRING, PWSTR},
    };

    /// The path without `\\?\`, unless Windows would take it for another one then, as with a
    /// name that ends in a dot.
    pub(super) fn plain(path: PathBuf) -> PathBuf {
        let mut parts = path.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            return path;
        };
        let mut plain = match prefix.kind() {
            Prefix::VerbatimDisk(drive) => PathBuf::from(format!("{}:", char::from(drive))),
            Prefix::VerbatimUNC(server, share) => {
                let mut start = std::ffi::OsString::from(r"\\");
                start.push(server);
                start.push(r"\");
                start.push(share);
                start.into()
            }
            _ => return path,
        };
        plain.push(r"\");
        plain.extend(parts.filter(|part| *part != Component::RootDir));
        match std::path::absolute(&plain) {
            Ok(same) if same == plain => plain,
            _ => path,
        }
    }

    /// The folder for the data of programs that stays on this computer.
    pub fn data_folder() -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| Some(std::env::home_dir()?.join(r"AppData\Local")))
    }

    /// What tells one file from another and its versions apart.
    pub(crate) struct Details {
        pub(crate) volume: u32,
        pub(crate) index: u64,
        pub(crate) links: u32,
        /// When anything about the file last changed, also its name or attributes.
        pub(crate) changed: i64,
    }

    /// Opens a file or folder only to ask about it. With `follow` false a link is itself.
    pub(crate) fn open_for_details(path: &Path, follow: bool) -> io::Result<File> {
        let link = if follow { 0 } else { FILE_FLAG_OPEN_REPARSE_POINT.0 };
        OpenOptions::new()
            .access_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | link)
            .open(path)
    }

    pub(crate) fn details(file: &File) -> io::Result<Details> {
        let handle = HANDLE(file.as_raw_handle());
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        let mut basic = FILE_BASIC_INFO::default();
        // SAFETY: the handle is open for as long as `file` is, and both structs are as large as
        // Windows is told.
        unsafe {
            GetFileInformationByHandle(handle, &mut info)?;
            GetFileInformationByHandleEx(
                handle,
                FileBasicInfo,
                (&raw mut basic).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            )?;
        }
        Ok(Details {
            volume: info.dwVolumeSerialNumber,
            index: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
            links: info.nNumberOfLinks,
            changed: basic.ChangeTime,
        })
    }

    /// Bytes this user can still write on the disk that holds `folder`.
    pub(crate) fn free_space(folder: &Path) -> Option<u64> {
        let mut free = 0;
        // SAFETY: `free` outlives the call.
        unsafe { GetDiskFreeSpaceExW(&HSTRING::from(folder), Some(&mut free), None, None) }.ok()?;
        Some(free)
    }

    /// Where the programs that belong to Windows are, wherever it is installed.
    pub(crate) fn system_folder() -> PathBuf {
        let mut name = [0; 260];
        // SAFETY: Windows is told the length by the slice.
        let length = unsafe { GetSystemDirectoryW(Some(&mut name)) } as usize;
        std::ffi::OsString::from_wide(name.get(..length).unwrap_or_default()).into()
    }

    /// Takes a text that Windows allocated.
    ///
    /// # Safety
    /// It must come from a call whose result is freed by `LocalFree`, and end in a zero.
    unsafe fn taken(text: PWSTR) -> io::Result<String> {
        let owned = unsafe { text.to_string() };
        unsafe { LocalFree(Some(HLOCAL(text.0.cast()))) };
        owned.map_err(io::Error::other)
    }

    /// The access list with nobody but this user on it.
    fn own_access() -> io::Result<String> {
        // Room for the struct and the longest identifier, aligned for the struct.
        let mut user = [0_u64; 32];
        let mut text = PWSTR::null();
        // SAFETY: `user` is as large as Windows is told and holds a `TOKEN_USER` afterwards.
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
            let read = GetTokenInformation(
                token,
                TokenUser,
                Some(user.as_mut_ptr().cast()),
                size_of_val(&user) as u32,
                &mut 0,
            );
            let _ = CloseHandle(token);
            read?;
            ConvertSidToStringSidW((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text)?;
            Ok(format!("(A;;FA;;;{})", taken(text)?))
        }
    }

    /// Lets only this user open the file, whatever its folder allows.
    pub(crate) fn make_private(path: &Path) -> io::Result<()> {
        let access = HSTRING::from(format!("D:P{}", own_access()?));
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the descriptor is made by the first call and freed after its last use.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &access,
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )?;
            let set = SetFileSecurityW(
                &HSTRING::from(path),
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                descriptor,
            );
            LocalFree(Some(HLOCAL(descriptor.0)));
            set.ok()?;
        }
        Ok(())
    }

    /// Whether only this user can open the file.
    pub(crate) fn only_ours(path: &Path) -> io::Result<bool> {
        let name = HSTRING::from(path);
        let mut length = 0;
        let mut text = PWSTR::null();
        // SAFETY: the buffer is as large as Windows asked for, and aligned for a descriptor.
        let access = unsafe {
            let _ = GetFileSecurityW(&name, DACL_SECURITY_INFORMATION.0, None, 0, &mut length);
            let mut buffer = vec![0_u64; (length as usize).div_ceil(8).max(1)];
            let descriptor = PSECURITY_DESCRIPTOR(buffer.as_mut_ptr().cast());
            GetFileSecurityW(
                &name,
                DACL_SECURITY_INFORMATION.0,
                Some(descriptor),
                length,
                &mut length,
            )
            .ok()?;
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                None,
            )?;
            taken(text)?
        };
        // Flags such as the one of `make_private` come before the first bracket.
        Ok(access.find('(').map(|at| &access[at..]) == Some(own_access()?.as_str()))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn paths_lose_the_prefix_only_where_they_stay_the_same() {
            for (path, expected) in [
                (r"\\?\C:\Music\a.mp3", r"C:\Music\a.mp3"),
                (r"\\?\C:\", r"C:\"),
                (r"\\?\UNC\server\share\a.mp3", r"\\server\share\a.mp3"),
                (r"\\?\C:\Music\Vol. 1.\a.mp3", r"\\?\C:\Music\Vol. 1.\a.mp3"),
                (r"C:\Music\a.mp3", r"C:\Music\a.mp3"),
            ] {
                assert_eq!(plain(path.into()), Path::new(expected));
            }
        }

        #[test]
        fn long_paths_have_no_prefix_and_still_open() -> io::Result<()> {
            let root = tempfile::tempdir()?;
            let mut folder = root.path().canonical()?;
            while folder.as_os_str().len() < 300 {
                folder.push("a folder with a rather long name");
            }
            std::fs::create_dir_all(&folder)?;
            let file = folder.join("Łódź, 50 %.wav");
            std::fs::write(&file, "x")?;
            let path = file.canonical()?;
            assert_eq!(path, file);
            assert_eq!(std::fs::read_to_string(path)?, "x");
            Ok(())
        }
    }
}
