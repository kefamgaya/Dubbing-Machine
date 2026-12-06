const { version } = require('../../src-tauri/tauri.conf.json');
const tag = process.env.GITHUB_REF_NAME;

if (!/^\d+\.\d+\.\d+$/.test(version) || tag !== `v${version}`) {
  throw new Error(`Release tag ${tag} must match app version v${version}.`);
}
