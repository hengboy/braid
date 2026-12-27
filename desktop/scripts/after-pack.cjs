const fs = require("node:fs");
const path = require("node:path");

/** Flip Electron fuses after packing and before code signing. */
module.exports = async function afterPack(context) {
  const resourcesDir =
    context.electronPlatformName === "darwin"
      ? path.join(
          context.appOutDir,
          `${context.packager.appInfo.productFilename}.app`,
          "Contents",
          "Resources",
        )
      : path.join(context.appOutDir, "resources");
  const bundledCatalog = path.join(
    resourcesDir,
    "plugins",
    "catalog",
    "braid-catalog.json",
  );
  if (!fs.existsSync(bundledCatalog)) {
    throw new Error(
      `after-pack: missing bundled official plugin catalog ${bundledCatalog}`,
    );
  }
  const bundledAgentTeamSidecar = path.join(
    resourcesDir,
    "plugins",
    "agent-team",
    "bin",
    "agent-team-sidecar.mjs",
  );
  if (!fs.existsSync(bundledAgentTeamSidecar)) {
    throw new Error(
      `after-pack: missing bundled agent-team sidecar ${bundledAgentTeamSidecar}`,
    );
  }
  if (context.electronPlatformName !== "win32") {
    fs.chmodSync(bundledAgentTeamSidecar, 0o755);
  }

  const { flipFuses, FuseVersion, FuseV1Options } = await import(
    "@electron/fuses"
  );
  const exe =
    context.electronPlatformName === "darwin"
      ? path.join(
          context.appOutDir,
          `${context.packager.appInfo.productFilename}.app`,
          "Contents",
          "MacOS",
          context.packager.appInfo.productFilename,
        )
      : path.join(
          context.appOutDir,
          `${context.packager.appInfo.productFilename}.exe`,
        );
  await flipFuses(exe, {
    version: FuseVersion.V1,
    resetAdHocDarwinSignature:
      context.electronPlatformName === "darwin" &&
      context.arch === "arm64",
    [FuseV1Options.RunAsNode]: false,
    [FuseV1Options.EnableNodeCliInspectArguments]: false,
    [FuseV1Options.EnableNodeOptionsEnvironmentVariable]: false,
    [FuseV1Options.OnlyLoadAppFromAsar]: true,
    [FuseV1Options.EnableEmbeddedAsarIntegrityValidation]: true,
  });
};
