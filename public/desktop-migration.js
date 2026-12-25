/*
 * Synchronous first-run UI-state import for the Electron shell.
 *
 * Runs as a classic script before the module workbench script, so React and
 * the theme provider read migrated values on their very first render. The
 * preload exposes only synchronous migration helpers on window.braidDesktop;
 * browser builds no-op because the bridge is absent. CSP script-src 'self'
 * permits this same-origin script.
 */
(() => {
  const imported = [];
  const skipped = [];
  try {
    if (window.location.search.indexOf("surface=approval-popover") !== -1) {
      return;
    }
    const bridge = window.braidDesktop;
    if (!bridge || typeof bridge.migrationBootstrap !== "function") {
      return;
    }
    const result = bridge.migrationBootstrap();
    if (!result || result.status !== "valid" || !result.entries) {
      return;
    }
    for (const key of Object.keys(result.entries)) {
      if (key.indexOf("braid.") !== 0) {
        continue;
      }
      const value = result.entries[key];
      if (typeof value !== "string") {
        continue;
      }
      let current = null;
      try {
        current = window.localStorage.getItem(key);
      } catch (_error) {
        current = null;
      }
      if (current === null) {
        try {
          window.localStorage.setItem(key, value);
          imported.push(key);
        } catch (_error) {
          skipped.push(key);
        }
      } else {
        skipped.push(key);
      }
    }
    if (typeof bridge.migrationComplete === "function") {
      bridge.migrationComplete({ imported, skipped });
    }
  } catch (_error) {
    // Migration must never block page startup.
  }
})();
