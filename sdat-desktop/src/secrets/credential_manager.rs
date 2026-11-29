use keyring::Entry;

use super::ServiceError;

pub(crate) type Error = keyring::Error;

pub(crate) fn lookup(service: &str, key: &str) -> Result<Option<String>, Error> {
    match Entry::new(service, key)?.get_password() {
        Ok(value) => Ok(Some(value)),
        Err(Error::NoEntry) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The Credential Manager has no label; the target name is built from `service` and `key`.
pub(crate) fn store(service: &str, key: &str, _label: &str, value: &str) -> Result<(), Error> {
    Entry::new(service, key)?.set_password(value)
}

/// Like libsecret, clearing a missing entry succeeds.
pub(crate) fn clear(service: &str, key: &str) -> Result<(), Error> {
    match Entry::new(service, key)?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(e) => Err(e),
    }
}

/// The Credential Manager is part of every Windows install, so there is nothing to check.
pub(super) fn healthcheck() -> Option<ServiceError> {
    None
}
