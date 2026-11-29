//! Reversible ownership of the per-user Hex update policy.

use serde::{Deserialize, Serialize};
use std::{fmt, io};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::UserRegistry;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryValue {
    pub kind: u32,
    pub data: Vec<u8>,
}

impl RegistryValue {
    fn disabled() -> Self {
        Self {
            kind: 4, // REG_DWORD
            data: 1u32.to_le_bytes().to_vec(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Ownership {
    previous: Option<RegistryValue>,
}

#[derive(Debug)]
pub enum Error {
    Conflict,
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Conflict => f.write_str("The Hex update policy changed outside Sidenote."),
            Self::Io(error) => fmt::Display::fmt(error, f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Conflict => None,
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

/// The caller must durably save the record before returning success from `save`.
/// A failed registry write leaves that record available for a retry.
pub fn apply(
    backend: &mut impl Backend,
    ownership: &mut Option<Ownership>,
    save: impl FnOnce(&Ownership) -> io::Result<()>,
) -> Result<(), Error> {
    let disabled = RegistryValue::disabled();
    let current = backend.read()?;
    let record = match ownership {
        Some(_) if current.as_ref() == Some(&disabled) => return Ok(()),
        Some(record) => record,
        None => {
            let record = Ownership { previous: current };
            save(&record)?;
            ownership.insert(record)
        }
    };
    backend.replace(record.previous.as_ref(), Some(&disabled))
}

/// Keep the record on conflict or error. After success the caller can remove its saved copy.
pub fn reverse(backend: &mut impl Backend, ownership: &mut Option<Ownership>) -> Result<(), Error> {
    if let Some(record) = ownership {
        backend.replace(Some(&RegistryValue::disabled()), record.previous.as_ref())?;
        *ownership = None;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        value: Option<RegistryValue>,
        writes: usize,
        fail_write: bool,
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

    fn value(kind: u32, data: [u8; 4]) -> Option<RegistryValue> {
        Some(RegistryValue {
            kind,
            data: data.to_vec(),
        })
    }

    #[test]
    fn restores_absence_and_exact_prior_type_and_bytes() {
        for prior in [
            None,
            value(4, [0, 0, 0, 0]),
            value(4, [42, 0, 0, 0]),
            value(4, [1, 0, 0, 0]),
            value(3, [1, 0, 0, 0]),
        ] {
            let mut backend = Fake {
                value: prior.clone(),
                ..Fake::default()
            };
            let mut ownership = None;
            let mut saved = Vec::new();
            apply(&mut backend, &mut ownership, |record| {
                assert!(record.previous == prior);
                saved = serde_json::to_vec(record)?;
                Ok(())
            })
            .unwrap();
            assert!(backend.value == value(4, [1, 0, 0, 0]));

            let mut reloaded = Some(serde_json::from_slice(&saved).unwrap());
            reverse(&mut backend, &mut reloaded).unwrap();
            assert!(backend.value == prior);
            assert!(reloaded.is_none());
            assert_eq!(
                backend.writes,
                if prior == value(4, [1, 0, 0, 0]) {
                    0
                } else {
                    2
                }
            );
        }
    }

    #[test]
    fn reverse_refuses_external_edits_and_deletion() {
        for external in [None, value(4, [2, 0, 0, 0]), value(3, [1, 0, 0, 0])] {
            let mut backend = Fake::default();
            let mut ownership = None;
            apply(&mut backend, &mut ownership, |_| Ok(())).unwrap();
            backend.value = external.clone();

            assert!(matches!(
                reverse(&mut backend, &mut ownership),
                Err(Error::Conflict)
            ));
            assert!(backend.value == external);
            assert!(ownership.is_some());
            assert_eq!(backend.writes, 1);
        }
    }

    #[test]
    fn repeated_apply_and_reverse_use_one_record() {
        let mut backend = Fake::default();
        let mut ownership = None;
        apply(&mut backend, &mut ownership, |_| Ok(())).unwrap();
        apply(&mut backend, &mut ownership, |_| {
            panic!("record already saved")
        })
        .unwrap();
        reverse(&mut backend, &mut ownership).unwrap();
        reverse(&mut backend, &mut ownership).unwrap();
        assert!(backend.value.is_none());
        assert_eq!(backend.writes, 2);
    }

    #[test]
    fn failed_save_prevents_write_and_failed_write_preserves_record() {
        let mut backend = Fake::default();
        let mut ownership = None;
        assert!(
            apply(&mut backend, &mut ownership, |_| Err(io::Error::other(
                "save failed"
            )))
            .is_err()
        );
        assert!(ownership.is_none());
        assert_eq!(backend.writes, 0);

        backend.fail_write = true;
        assert!(apply(&mut backend, &mut ownership, |_| Ok(())).is_err());
        assert!(ownership.is_some());
        assert_eq!(backend.writes, 0);

        backend.fail_write = false;
        apply(&mut backend, &mut ownership, |_| {
            panic!("record already saved")
        })
        .unwrap();
        reverse(&mut backend, &mut ownership).unwrap();
        assert!(backend.value.is_none());
    }
}
