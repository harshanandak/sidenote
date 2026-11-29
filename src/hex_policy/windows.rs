use super::{Backend, Error, RegistryValue, replacement_needed};
use std::{io, ptr};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
            REG_SAM_FLAGS, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW,
            RegQueryValueExW, RegSetValueExW,
        },
    },
    w,
};

const KEY: *const u16 = w!("SOFTWARE\\Policies\\Anomaly\\Hex");
const NAME: *const u16 = w!("DisableUpdates");

pub struct UserRegistry;

impl Backend for UserRegistry {
    fn read(&mut self) -> io::Result<Option<RegistryValue>> {
        match Key::open(KEY_QUERY_VALUE)? {
            Some(key) => key.read(),
            None => Ok(None),
        }
    }

    fn replace(
        &mut self,
        expected: Option<&RegistryValue>,
        replacement: Option<&RegistryValue>,
    ) -> Result<(), Error> {
        let key = match Key::open(KEY_QUERY_VALUE | KEY_SET_VALUE)? {
            Some(key) => key,
            None if expected.is_some() => return Err(Error::Conflict),
            None if replacement.is_none() => return Ok(()),
            None => Key::create()?,
        };
        // The comparison is best effort against other registry writers. Win32
        // queries and writes are separate calls, so the set or delete below can
        // overwrite or remove an edit made after the query.
        if !replacement_needed(key.read()?.as_ref(), expected, replacement)? {
            return Ok(());
        }
        let status = match replacement {
            Some(value) => {
                let bytes = u32::try_from(value.data.len())
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
                unsafe { RegSetValueExW(key.0, NAME, 0, value.kind, value.data.as_ptr(), bytes) }
            }
            None => unsafe { RegDeleteValueW(key.0, NAME) },
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Err(Error::Conflict);
        }
        check(status).map_err(Error::from)
    }
}

struct Key(HKEY);

impl Key {
    fn open(access: REG_SAM_FLAGS) -> io::Result<Option<Self>> {
        let mut handle = ptr::null_mut();
        let status = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, KEY, 0, access, &mut handle) };
        match status {
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
            _ => check(status).map(|()| Some(Self(handle))),
        }
    }

    fn create() -> io::Result<Self> {
        let mut handle = ptr::null_mut();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                KEY,
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                ptr::null(),
                &mut handle,
                ptr::null_mut(),
            )
        };
        check(status).map(|()| Self(handle))
    }

    fn read(&self) -> io::Result<Option<RegistryValue>> {
        let query = |kind, data, bytes| unsafe {
            RegQueryValueExW(self.0, NAME, ptr::null(), kind, data, bytes)
        };
        let mut bytes = 0;
        let status = query(ptr::null_mut(), ptr::null_mut(), &mut bytes);
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(status)?;

        let mut kind = 0;
        let mut data = vec![0; bytes as usize];
        let status = query(&mut kind, data.as_mut_ptr(), &mut bytes);
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        check(status)?;
        data.truncate(bytes as usize);
        Ok(Some(RegistryValue { kind, data }))
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn check(status: WIN32_ERROR) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}
