const { execFileSync } = require("node:child_process");
const path = require("node:path");

module.exports = async function beforePack() {
  const script = path.resolve(__dirname, "prepare-pack.mjs");
  execFileSync(process.execPath, [script], {
    cwd: path.resolve(__dirname, ".."),
    stdio: "inherit",
  });
};
