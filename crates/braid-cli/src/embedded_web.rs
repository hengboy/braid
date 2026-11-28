//! Web client assets compiled into the `braid` binary by `build.rs`.
//!
//! The generated table carries one `(path, bytes, mime)` entry per regular file of the selected
//! dist directory, so a copied binary with no `dist/` beside it still serves the workbench.

use braid_server::StaticAssets;

include!(concat!(env!("OUT_DIR"), "/embedded_assets.rs"));

/// Compiled-in web client served when no `--web-dist` override is given.
pub struct EmbeddedWeb;

impl StaticAssets for EmbeddedWeb {
    fn get(&self, path: &str) -> Option<(&'static [u8], &'static str)> {
        let path = path.trim_start_matches('/');
        EMBEDDED_ASSETS
            .iter()
            .find(|(name, _, _)| *name == path)
            .map(|(_, bytes, mime)| (*bytes, *mime))
    }
}
