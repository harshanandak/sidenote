//! Reversible ownership of the per-user Hex update policy.

use serde::{Deserialize, Serialize};
use std::{fmt, io};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::UserRegistry;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryValue {
    pub kind: u32,
    pub data: Vec<u8>,
}

pub(crate) fn disabled_value() -> RegistryValue {
    RegistryValue {
        kind: 4, // REG_DWORD
        data: 1u32.to_le_bytes().to_vec(),
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ownership {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    previous: Option<RegistryValue>,
    applied: bool,
}

#[cfg(any(windows, test))]
impl Ownership {
    pub(crate) fn previous(&self) -> Option<&RegistryValue> {
        self.previous.as_ref()
    }

    pub(crate) fn is_pending(&self) -> bool {
        !self.applied
    }

    #[cfg(test)]
    pub(crate) fn mark_applied(&mut self) {
        self.applied = true;
    }
}

#[derive(Debug)]
pub enum Error {
    Conflict,
    Pending,
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict => f.write_str("The Hex update policy changed outside Sidenote."),
            Self::Pending => f.write_str("The Hex update policy has an unfinished change."),
            Self::Io(error) => fmt::Display::fmt(error, f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Conflict | Self::Pending => None,
            Self::Io(error) => Some(error),
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub trait Backend {
    fn read(&mut self) -> io::Result<Option<RegistryValue>>;

    /// Check the current value immediately before making a change.
    fn replace(
        &mut self,
        expected: Option<&RegistryValue>,
        replacement: Option<&RegistryValue>,
    ) -> Result<(), Error>;
}

fn replacement_needed(
    current: Option<&RegistryValue>,
    expected: Option<&RegistryValue>,
    replacement: Option<&RegistryValue>,
) -> Result<bool, Error> {
    if current != expected {
        return Err(Error::Conflict);
    }
    Ok(expected != replacement)
}

/// Persist the pending snapshot before writing and the applied record after success.
/// The callback must durably store the given state, or remove it for `None`.
pub fn apply(
    backend: &mut impl Backend,
    ownership: &mut Option<Ownership>,
    mut persist: impl FnMut(Option<&Ownership>) -> io::Result<()>,
) -> Result<(), Error> {
    let disabled = disabled_value();
    match ownership {
        Some(record) if !record.applied => return Err(Error::Pending),
        Some(_) if backend.read()?.as_ref() == Some(&disabled) => return Ok(()),
        Some(record) => return backend.replace(record.previous.as_ref(), Some(&disabled)),
        None => {}
    }

    let record = Ownership {
        previous: backend.read()?,
        applied: false,
    };
    persist(Some(&record))?;
    let record = ownership.insert(record);
    if let Err(error) = backend.replace(record.previous.as_ref(), Some(&disabled)) {
        persist(None)?;
        *ownership = None;
        return Err(error);
    }
    record.applied = true;
    persist(Some(record))
        .inspect_err(|_| record.applied = false)
        .map_err(Error::from)
}

/// Keep the record on conflict or error. After success the caller can remove its saved copy.
pub fn reverse(backend: &mut impl Backend, ownership: &mut Option<Ownership>) -> Result<(), Error> {
    if let Some(record) = ownership {
        if !record.applied {
            return Err(Error::Pending);
        }
        backend.replace(Some(&disabled_value()), record.previous.as_ref())?;
        *ownership = None;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use Error::{Conflict, Pending};

    #[derive(Default)]
    struct Fake {
        value: Option<RegistryValue>,
        writes: usize,
        fail_write: bool,
        edit_before_compare: bool,
    }

    impl Backend for Fake {
        fn read(&mut self) -> io::Result<Option<RegistryValue>> {
            Ok(self.value.clone())
        }

        fn replace(
            &mut self,
            expected: Option<&RegistryValue>,
            replacement: Option<&RegistryValue>,
        ) -> Result<(), Error> {
            if std::mem::take(&mut self.edit_before_compare) {
                self.value = value(4, 1);
            }
            if replacement_needed(self.value.as_ref(), expected, replacement)? {
                if self.fail_write {
                    return Err(io::Error::other("fixture write failed").into());
                }
                self.value = replacement.cloned();
                self.writes += 1;
            }
            Ok(())
        }
    }

    fn value(kind: u32, n: u8) -> Option<RegistryValue> {
        Some(RegistryValue {
            kind,
            data: vec![n, 0, 0, 0],
        })
    }

    #[test]
    fn restores_absence_and_exact_prior_type_and_bytes() {
        for prior in [None, value(4, 0), value(4, 42), value(4, 1), value(3, 1)] {
            let mut backend = Fake {
                value: prior.clone(),
                ..Fake::default()
            };
            let (mut ownership, mut saved) = (None, serde_json::Value::Null);
            apply(&mut backend, &mut ownership, |record| {
                assert!(record.is_some_and(|record| record.previous == prior));
                saved = serde_json::to_value(record)?;
                Ok(())
            })
            .unwrap();
            assert!(backend.value == value(4, 1));
            let mut reloaded = serde_json::from_value(saved).unwrap();
            reverse(&mut backend, &mut reloaded).unwrap();
            assert!(backend.value == prior && reloaded.is_none());
            assert_eq!(backend.writes, usize::from(prior != value(4, 1)) * 2);
        }
    }

    #[test]
    fn reverse_refuses_external_edits_and_deletion() {
        for external in [None, value(4, 2), value(3, 1)] {
            let (mut backend, mut ownership) = (Fake::default(), None);
            apply(&mut backend, &mut ownership, |_| Ok(())).unwrap();
            backend.value = external.clone();
            assert!(matches!(
                reverse(&mut backend, &mut ownership),
                Err(Conflict)
            ));
            assert!(backend.value == external && ownership.is_some());
            assert_eq!(backend.writes, 1);
        }
    }

    #[test]
    fn repeated_apply_and_reverse_use_one_record() {
        let (mut backend, mut ownership) = (Fake::default(), None);
        let refuse_save = |_: Option<&Ownership>| Err(io::Error::other("save failed"));
        assert!(apply(&mut backend, &mut ownership, refuse_save).is_err());
        assert!(ownership.is_none() && backend.writes == 0);
        apply(&mut backend, &mut ownership, |_| Ok(())).unwrap();
        let unexpected_save = |_: Option<&Ownership>| Err(io::Error::other("duplicate save"));
        apply(&mut backend, &mut ownership, unexpected_save).unwrap();
        backend.value = value(4, 2);
        let result = apply(&mut backend, &mut ownership, unexpected_save);
        assert!(matches!(result, Err(Conflict)) && ownership.is_some());
        backend.value = value(4, 1);
        reverse(&mut backend, &mut ownership).unwrap();
        reverse(&mut backend, &mut ownership).unwrap();
        assert!(backend.value.is_none());
        assert_eq!(backend.writes, 2);
    }

    #[test]
    fn failed_apply_never_owns_an_external_write() {
        for (edit_before_compare, retry, discard_fails) in [
            (false, false, false),
            (false, true, false),
            (true, false, false),
            (false, true, true),
        ] {
            let mut backend = Fake {
                value: value(4, 0),
                fail_write: !edit_before_compare,
                edit_before_compare,
                ..Fake::default()
            };
            let (mut ownership, mut saved) = (None, None);
            let result = apply(&mut backend, &mut ownership, |record| {
                if record.is_none() {
                    assert!(saved.is_some());
                    if discard_fails {
                        return Err(io::Error::other("discard failed"));
                    }
                }
                saved = record.map(serde_json::to_vec).transpose()?;
                Ok(())
            });
            assert_eq!(matches!(result, Err(Conflict)), edit_before_compare);
            assert!(result.is_err());
            assert_eq!(ownership.is_some(), discard_fails);
            assert_eq!(saved.is_some(), discard_fails);
            backend.fail_write = false;
            let reloaded = saved.map(|bytes| serde_json::from_slice(&bytes).unwrap());
            backend.value = value(4, 1);
            for mut record in [ownership, reloaded] {
                if retry {
                    let result = apply(&mut backend, &mut record, |_| Ok(()));
                    assert_eq!(result.is_ok(), !discard_fails);
                }
                let result = reverse(&mut backend, &mut record);
                assert_eq!(matches!(result, Err(Pending)), discard_fails);
                assert_eq!(result.is_ok(), !discard_fails);
                assert!(backend.value == value(4, 1));
            }
            assert_eq!(backend.writes, 0);
        }
    }
}
