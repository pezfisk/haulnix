//! XDG desktop portal integration.

use anyhow::{Context, Result};
use std::collections::HashMap;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, Value};

/// Ask the desktop portal to open a URI, so a Flatpak build does not need to
/// escape the sandbox just to open a link.
pub fn open_uri(uri: &str) -> Result<()> {
    let connection = Connection::session().context("could not connect to the session bus")?;
    let proxy = Proxy::new(
        &connection,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.OpenURI",
    )?;
    let options: HashMap<&str, Value<'static>> = HashMap::new();
    let _: OwnedObjectPath = proxy.call("OpenURI", &("", uri, options))?;
    Ok(())
}
