use std::collections::HashMap;

use super::ServiceError;
use crate::i18n::{tr, trf};

pub(crate) type Error = gtk::glib::Error;

fn schema(name: &str) -> libsecret::Schema {
    let mut attrs = HashMap::new();
    attrs.insert("key", libsecret::SchemaAttributeType::String);
    libsecret::Schema::new(name, libsecret::SchemaFlags::NONE, attrs)
}

fn attrs(key: &str) -> HashMap<&str, &str> {
    let mut a = HashMap::new();
    a.insert("key", key);
    a
}

pub(crate) fn lookup(service: &str, key: &str) -> Result<Option<String>, Error> {
    libsecret::password_lookup_sync(Some(&schema(service)), attrs(key), gtk::gio::Cancellable::NONE).map(|o| o.map(|s| s.to_string()))
}

pub(crate) fn store(service: &str, key: &str, label: &str, value: &str) -> Result<(), Error> {
    libsecret::password_store_sync(Some(&schema(service)), attrs(key), Some("default"), label, value, gtk::gio::Cancellable::NONE)
}

pub(crate) fn clear(service: &str, key: &str) -> Result<(), Error> {
    libsecret::password_clear_sync(Some(&schema(service)), attrs(key), gtk::gio::Cancellable::NONE)
}

pub(super) fn healthcheck() -> Option<ServiceError> {
    let err = match lookup(crate::settings::APP_ID, "dummy_key") {
        Ok(_) => return None,
        Err(e) => e.to_string(),
    };
    if err.contains("name is not activatable") || err.contains("ServiceUnknown") || err.contains("was not provided by any .service files") {
        return Some(ServiceError {
            title: tr("Secret Service Unavailable"),
            body: tr("No secret service provider is available.\n\nSDAT will not be able to store any authentication-related data and you will not be able to sign in.\n\nPlease install a secret service provider such as GNOME Keyring or KDE Wallet."),
            fatal: false,
        });
    }
    if err.contains("user interaction failed") {
        return Some(ServiceError {
            title: tr("Secret Service Issue"),
            body: tr("Your secret service provider was found, but refused to interact with SDAT.\n\nThis could because you cancelled a prompt or, if you are using a Flatpak, the provider not implementing the XDG Secret Portal service.\n\nSDAT will not be able to store any authentication-related data and you will not be able to sign in."),
            fatal: false,
        });
    }
    Some(ServiceError {
        title: tr("Secret Service Error"),
        body: trf("An unknown error occurred when checking for a secret service provider.\n\nSigning in may or may not work. Please see the raw error message for more details:\n\n%s", &[&err]),
        fatal: false,
    })
}
