use super::ListenerTaskError::{self as Error, *};
use std::{
    ffi::{OsString, c_void},
    os::windows::ffi::OsStringExt,
    path::Path,
    ptr::{null, null_mut},
    sync::mpsc,
    time::Instant,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        System::{
            Environment::ExpandEnvironmentStringsW,
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    },
    core::{BSTR, GUID},
};
type Result<T> = std::result::Result<T, Error>;
type Ptr = *mut c_void;
const ADMINS: &str = "S-1-5-32-544";

pub(super) fn inspect_listener_task(
    name: &str,
    exe: &Path,
    args: &str,
    deadline: Instant,
) -> Result<()> {
    if Instant::now() >= deadline {
        return Err(TimedOut);
    }
    let (name, exe, args) = (name.to_owned(), exe.to_owned(), args.to_owned());
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let result = inspect(&name).and_then(|task| match task {
                None => Ok(()),
                Some(snapshot) => {
                    validate_task_snapshot(&snapshot, exe.to_str().ok_or(UnmanagedAction)?, &args)
                }
            });
            let _ = tx.send(result);
        })
        .map_err(|_| PermissionDenied)?;
    let result = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    if Instant::now() >= deadline {
        return Err(TimedOut);
    }
    result.map_err(|_| PermissionDenied)?
}

struct Snapshot {
    current: String,
    admin: bool,
    principal: Option<String>,
    logon: i32,
    level: i32,
    enabled: bool,
    count: i32,
    action: Option<(String, String)>,
    working_directory: String,
    owner: Option<String>,
}
fn validate_task_snapshot(s: &Snapshot, exe: &str, args: &str) -> Result<()> {
    if s.principal.as_ref().ok_or(PermissionDenied)? != &s.current || s.logon != 3 {
        return Err(OtherUser);
    }
    if s.level != 0 {
        return Err(Elevated);
    }
    if !s.enabled {
        return Err(Disabled);
    }
    if s.count != 1
        || !s
            .action
            .as_ref()
            .is_some_and(|(p, a)| p.eq_ignore_ascii_case(exe) && a == args)
    {
        return Err(UnmanagedAction);
    }
    let owner = s.owner.as_deref().ok_or(PermissionDenied)?;
    if owner != s.current && !(owner == ADMINS && s.admin) {
        return Err(OtherUser);
    }
    if !s.working_directory.is_empty() && !working_directory_exists(&s.working_directory) {
        return Err(MissingWorkingDirectory);
    }
    Ok(())
}

fn working_directory_exists(dir: &str) -> bool {
    if dir.contains('\0') {
        return false;
    }
    let path = if dir.contains('%') {
        let wide: Vec<_> = dir.encode_utf16().chain([0]).collect();
        let size = unsafe { ExpandEnvironmentStringsW(wide.as_ptr(), null_mut(), 0) };
        if size == 0 {
            return false;
        }
        let mut buf = vec![0u16; size as usize];
        let written = unsafe { ExpandEnvironmentStringsW(wide.as_ptr(), buf.as_mut_ptr(), size) };
        if written == 0 || written > size {
            return false;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        OsString::from_wide(&buf[..len])
    } else {
        OsString::from(dir)
    };
    Path::new(&path).is_dir()
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: Ptr, flags: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        class: *const GUID,
        outer: Ptr,
        context: u32,
        iid: *const GUID,
        out: *mut Ptr,
    ) -> i32;
}
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
struct Interface(Ptr);
macro_rules! owned {
    ($name:ident, $ty:ty, $free:ident) => {
        struct $name($ty);
        impl Drop for $name {
            fn drop(&mut self) {
                unsafe {
                    $free(self.0);
                }
            }
        }
    };
}
owned!(Text, BSTR, SysFreeString);
owned!(Local, Ptr, LocalFree);
owned!(Token, HANDLE, CloseHandle);
impl Drop for Interface {
    fn drop(&mut self) {
        unsafe {
            let release: unsafe extern "system" fn(Ptr) -> u32 = std::mem::transmute(self.slot(2));
            release(self.0);
        }
    }
}
fn check(hr: i32) -> Result<()> {
    (hr >= 0).then_some(()).ok_or(PermissionDenied)
}
fn success(ok: i32) -> Result<()> {
    (ok != 0).then_some(()).ok_or(PermissionDenied)
}
impl Text {
    fn new(value: &str) -> Result<Self> {
        let w: Vec<_> = value.encode_utf16().collect();
        let b = unsafe { SysAllocStringLen(w.as_ptr(), w.len() as u32) };
        (!b.is_null()).then(|| Self(b)).ok_or(PermissionDenied)
    }
    fn string(&self) -> Result<String> {
        unsafe {
            if self.0.is_null() {
                return Ok(String::new());
            }
            String::from_utf16(std::slice::from_raw_parts(
                self.0,
                SysStringLen(self.0) as usize,
            ))
            .map_err(|_| PermissionDenied)
        }
    }
}

macro_rules! call {
 ($obj:ident,$slot:expr,$($ty:ty => $arg:expr),+) => {{
        let f: unsafe extern "system" fn(Ptr, $($ty),+) -> i32 = std::mem::transmute($obj.slot($slot));
        f($obj.0, $($arg),+)
 }}
}
impl Interface {
    unsafe fn slot(&self, index: usize) -> Ptr {
        unsafe { *(*self.0.cast::<*const Ptr>()).add(index) }
    }
    fn from_raw(p: Ptr) -> Result<Self> {
        (!p.is_null()).then(|| Self(p)).ok_or(PermissionDenied)
    }
    unsafe fn get<T: Default>(&self, index: usize) -> Result<T> {
        let mut out = T::default();
        check(unsafe { call!(self,index,*mut T=>&mut out) })?;
        Ok(out)
    }
    unsafe fn child(&self, index: usize) -> Result<Self> {
        Self::from_raw(unsafe { self.get(index)? })
    }
    unsafe fn text(&self, index: usize) -> Result<String> {
        Text(unsafe { self.get(index)? }).string()
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct EmptyVariant(u64, [usize; 2]);

fn inspect(name: &str) -> Result<Option<Snapshot>> {
    unsafe {
        check(CoInitializeEx(null_mut(), 0))?;
        let _apartment = Apartment;
        let mut p = null_mut();
        let class = GUID::from_u128(0x0f87369f_a4e5_4cfc_bd3e_73e6154572dd);
        let iid = GUID::from_u128(0x2faba4c7_4da9_4013_9697_20cc3fd40f85);
        check(CoCreateInstance(&class, null_mut(), 1, &iid, &mut p))?;
        let service = Interface::from_raw(p)?;
        let e = EmptyVariant(0, [0; 2]);
        check(call!(service,10,EmptyVariant=>e,EmptyVariant=>e,EmptyVariant=>e,EmptyVariant=>e))?;
        let root = Text::new(r"\")?;
        check(call!(service,7,BSTR=>root.0,*mut Ptr=>&mut p))?;
        let folder = Interface::from_raw(p)?;
        let task_name = Text::new(name)?;
        let hr = call!(folder,13,BSTR=>task_name.0,*mut Ptr=>&mut p);
        if hr == -2147024894 {
            return Ok(None);
        }
        check(hr)?;
        let task = Interface::from_raw(p)?;
        let definition = task.child(19)?;
        let principal = definition.child(15)?;
        let settings = definition.child(11)?;
        let actions = definition.child(17)?;
        let count: i32 = actions.get(7)?;
        let (action, working_directory) = if count == 1 {
            check(call!(actions,8,i32=>1,*mut Ptr=>&mut p))?;
            let item = Interface::from_raw(p)?;
            let iid = GUID::from_u128(0x4c3d624d_fd6b_49a3_b9b7_09cb3cd3f047);
            let hr = call!(item,0,*const GUID=>&iid,*mut Ptr=>&mut p);
            if hr == 0x80004002u32 as i32 {
                (None, String::new())
            } else {
                check(hr)?;
                let exec = Interface::from_raw(p)?;
                (Some((exec.text(10)?, exec.text(12)?)), exec.text(14)?)
            }
        } else {
            (None, String::new())
        };
        let (current, admin) = identity()?;
        let mut sd = null();
        let hr = call!(task,21,i32=>1,*mut BSTR=>&mut sd);
        let sd = Text(sd);
        Ok(Some(Snapshot {
            current,
            admin,
            principal: account(&principal.text(11)?).ok(),
            logon: principal.get(13)?,
            level: principal.get(17)?,
            enabled: settings.get::<i16>(29)? != 0,
            count,
            action,
            working_directory,
            owner: check(hr).and_then(|_| owner(&sd)).ok(),
        }))
    }
}
fn owner(sd: &Text) -> Result<String> {
    unsafe {
        let mut p = null_mut();
        success(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sd.0,
            1,
            &mut p,
            null_mut(),
        ))?;
        let descriptor = Local(p);
        success(GetSecurityDescriptorOwner(descriptor.0, &mut p, &mut 0))?;
        sid_string(p)
    }
}
unsafe fn sid_string(sid: PSID) -> Result<String> {
    unsafe {
        if sid.is_null() {
            return Err(PermissionDenied);
        }
        let mut p = null_mut();
        success(ConvertSidToStringSidW(sid, &mut p))?;
        let _guard = Local(p.cast());
        let mut len = 0;
        while *p.add(len) != 0 {
            len += 1
        }
        String::from_utf16(std::slice::from_raw_parts(p, len)).map_err(|_| PermissionDenied)
    }
}
fn account(name: &str) -> Result<String> {
    unsafe {
        if name.is_empty() || name.contains('\0') {
            return Err(PermissionDenied);
        }
        let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
        if name
            .strip_prefix("S-")
            .is_some_and(|s| s.as_bytes().first().is_some_and(u8::is_ascii_digit))
        {
            let mut p = null_mut();
            success(ConvertStringSidToSidW(wide.as_ptr(), &mut p))?;
            return sid_string(Local(p).0);
        }
        let (mut size, mut len, mut kind) = (0, 0, 0);
        LookupAccountNameW(
            null(),
            wide.as_ptr(),
            null_mut(),
            &mut size,
            null_mut(),
            &mut len,
            &mut kind,
        );
        let mut sid = vec![0u32; size.div_ceil(4) as usize];
        let mut domain = vec![0u16; len as usize];
        let p = sid.as_mut_ptr().cast();
        success(LookupAccountNameW(
            null(),
            wide.as_ptr(),
            p,
            &mut size,
            domain.as_mut_ptr(),
            &mut len,
            &mut kind,
        ))?;
        sid_string(p)
    }
}
impl Token {
    fn info(&self, class: TOKEN_INFORMATION_CLASS) -> Result<Vec<usize>> {
        unsafe {
            let mut size = 0;
            GetTokenInformation(self.0, class, null_mut(), 0, &mut size);
            let mut data = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
            success(GetTokenInformation(
                self.0,
                class,
                data.as_mut_ptr().cast(),
                size,
                &mut size,
            ))?;
            Ok(data)
        }
    }
}
fn identity() -> Result<(String, bool)> {
    unsafe {
        let mut handle = null_mut();
        success(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut handle,
        ))?;
        let token = Token(handle);
        let user = token.info(TokenUser)?;
        let current = sid_string((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid)?;
        let data = token.info(TokenGroups)?;
        let groups = data.as_ptr().cast::<TOKEN_GROUPS>();
        let entries = std::slice::from_raw_parts(
            std::ptr::addr_of!((*groups).Groups).cast::<SID_AND_ATTRIBUTES>(),
            (*groups).GroupCount as usize,
        );
        for group in entries {
            if group.Attributes & (0x4 | 0x10) != 0 && sid_string(group.Sid)? == ADMINS {
                return Ok((current, true));
            }
        }
        Ok((current, false))
    }
}

#[cfg(test)]
#[path = "task_preflight_tests.rs"]
mod tests;
