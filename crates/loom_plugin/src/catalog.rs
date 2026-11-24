//! The first-party plugins (`plugins/` in the repository), packed and
//! built into the binary, so a System Manager can install them from the
//! desk without a package file. Installing one is a changeset like any
//! other install.
//!
//! The packages are `catalog/*.loomplugin` in this crate.
//! `example_plugins.rs` builds each plugin and fails when its package is
//! out of date; `LOOM_UPDATE_CATALOG=1 cargo test -p loom_tests --test
//! example_plugins` repacks them.

use std::sync::OnceLock;

use crate::package::{self, Package};

/// The plugin folders under `plugins/` that are in the catalog, in the
/// order the desk lists them.
pub const PLUGINS: &[&str] = &[
    "shopify",
    "anthropic",
    "openrouter",
    "deepinfra",
    "email-channel",
];

const PACKAGES: &[&[u8]] = &[
    include_bytes!("../catalog/shopify.loomplugin"),
    include_bytes!("../catalog/anthropic.loomplugin"),
    include_bytes!("../catalog/openrouter.loomplugin"),
    include_bytes!("../catalog/deepinfra.loomplugin"),
    include_bytes!("../catalog/email-channel.loomplugin"),
];

pub struct Entry {
    pub bytes: &'static [u8],
    pub package: Package,
}

/// Every package in the catalog. One that doesn't read (it can't happen
/// once the tests pass) is left out and logged.
pub fn entries() -> &'static [Entry] {
    static ENTRIES: OnceLock<Vec<Entry>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        PACKAGES
            .iter()
            .filter_map(|bytes| match package::read(bytes) {
                Ok(package) => Some(Entry { bytes, package }),
                Err(errors) => {
                    tracing::error!(?errors, "a built-in plugin package is invalid");
                    None
                }
            })
            .collect()
    })
}

/// The catalog's package of the plugin `name`.
pub fn get(name: &str) -> Option<&'static Entry> {
    entries().iter().find(|e| e.package.manifest.name() == name)
}
