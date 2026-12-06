use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(super) struct PrivateRoot(PathBuf);

impl PrivateRoot {
    pub(super) fn copy(source: &Path) -> io::Result<Self> {
        if !source.is_absolute()
            || !source
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("sidenote-startup-"))
        {
            return Err(io::Error::other("Invalid fixture root"));
        }
        let parent = private_parent()?.canonicalize()?;
        let root = tempfile::Builder::new()
            .prefix("sidenote-startup-app-")
            .disable_cleanup(true)
            .make_in(parent, |path| {
                create_private(path)?;
                Ok(Self(path.to_owned()))
            })?
            .into_parts()
            .0;
        crate::core::meeting_router::inputs::copy_fixture(source, root.path())?;
        Ok(root)
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for PrivateRoot {
    fn drop(&mut self) {
        if self.0.canonicalize().is_ok_and(|path| path == self.0) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(unix)]
fn private_parent() -> io::Result<PathBuf> {
    Ok(std::env::temp_dir())
}

#[cfg(unix)]
fn create_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(windows)]
fn private_parent() -> io::Result<PathBuf> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr::null_mut};
    use windows_sys::Win32::UI::Shell::{
        CSIDL_LOCAL_APPDATA, SHGFP_TYPE_CURRENT, SHGetFolderPathW,
    };
    // The fixture controls TEMP, TMP and LOCALAPPDATA. Use the user's known folder instead.
    let mut path = [0; 260];
    let result = unsafe {
        SHGetFolderPathW(
            null_mut(),
            CSIDL_LOCAL_APPDATA as i32,
            null_mut(),
            SHGFP_TYPE_CURRENT as u32,
            path.as_mut_ptr(),
        )
    };
    if result < 0 {
        return Err(io::Error::other("Local application data is unavailable"));
    }
    let end = path
        .iter()
        .position(|&unit| unit == 0)
        .ok_or_else(|| io::Error::other("Invalid known folder"))?;
    Ok(PathBuf::from(OsString::from_wide(&path[..end])))
}

#[cfg(windows)]
fn create_private(path: &Path) -> io::Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::CreateDirectoryW,
    };
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // A protected DACL grants access to the owner only and inherits to fixture children.
    let acl: Vec<_> = "D:P(A;OICI;FA;;;OW)\0".encode_utf16().collect();
    let mut descriptor = null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let created = unsafe { CreateDirectoryW(path.as_ptr(), &attributes) };
    let error = (created == 0).then(io::Error::last_os_error);
    unsafe { LocalFree(descriptor) };
    error.map_or(Ok(()), Err)
}
