// Optional Windows Authenticode hook: signs the packaged Electron executable
// and extraResources sidecar with the certificate imported by the release
// workflow. Without WINDOWS_SIGN_THUMBPRINT it leaves electron-builder's
// default signing behaviour untouched.
const { execFileSync } = require("node:child_process");

module.exports = async function sign(configuration) {
  const thumbprint = process.env.WINDOWS_SIGN_THUMBPRINT?.trim();
  if (!thumbprint) {
    return;
  }
  const target = configuration?.path;
  if (!target) {
    return;
  }
  execFileSync(
    "signtool",
    [
      "sign",
      "/sha1",
      thumbprint,
      "/tr",
      "http://timestamp.digicert.com",
      "/td",
      "sha256",
      target,
    ],
    { stdio: "inherit" },
  );
};
