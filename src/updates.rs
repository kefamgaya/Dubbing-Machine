use crate::{storage, tools::executable};
use anyhow::{Context, Result, ensure};
use minisign_verify::{PublicKey, Signature};
use reqwest::{Client, Url};
use semver::Version;
use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const CHECK_INTERVAL: u64 = 24 * 60 * 60;
const APP_LIMIT: u64 = 150 * 1024 * 1024;

pub fn data_directory() -> Result<PathBuf> {
    if let Some(path) = env::var_os("DUBBING_MACHINE_DATA_DIR") {
        let path = PathBuf::from(path);
        ensure!(
            path.is_absolute(),
            "DUBBING_MACHINE_DATA_DIR must be absolute"
        );
        return Ok(path);
    }
    Ok(dirs::data_local_dir()
        .context("Local application directory is unavailable")?
        .join("Dubbing Machine"))
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn check_due(last_check: u64) -> bool {
    let now = now();
    last_check > now || now - last_check >= CHECK_INTERVAL
}

pub(crate) async fn lock(path: &Path) -> Result<File> {
    lock_with_timeout(path, Duration::from_secs(10)).await
}

pub(crate) async fn lock_with_timeout(path: &Path, timeout: Duration) -> Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => return Ok(file),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                ensure!(
                    tokio::time::Instant::now() < deadline,
                    "Another operation still holds {}",
                    path.display()
                );
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Err(error) => return Err(error.into()),
        }
    }
}

pub(crate) fn client() -> Result<Client> {
    client_with_timeout(Duration::from_secs(240))
}

pub(crate) fn client_with_timeout(timeout: Duration) -> Result<Client> {
    Ok(Client::builder()
        .https_only(true)
        .user_agent(concat!("Dubbing-Machine/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(6))
        .timeout(timeout)
        .build()?)
}

pub(crate) async fn read_json<T: DeserializeOwned>(
    client: &Client,
    url: &str,
    limit: usize,
) -> Result<T> {
    Ok(serde_json::from_slice(
        &read_bytes(client, url, limit).await?,
    )?)
}

async fn read_bytes(client: &Client, url: &str, limit: usize) -> Result<Vec<u8>> {
    let mut response = client
        .get(url)
        .timeout(Duration::from_secs(12))
        .send()
        .await?
        .error_for_status()?;
    let mut output = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            output.len() + chunk.len() <= limit,
            "Update response exceeds its size limit"
        );
        output.extend_from_slice(&chunk);
    }
    Ok(output)
}

pub(crate) async fn download(
    client: &Client,
    url: Url,
    path: &Path,
    size: u64,
    digest: &str,
) -> Result<()> {
    download_with_progress(client, url, path, size, digest, |_, _| {}).await
}

pub(crate) async fn download_with_progress(
    client: &Client,
    url: Url,
    path: &Path,
    size: u64,
    digest: &str,
    mut progress: impl FnMut(u64, u64),
) -> Result<()> {
    let mut response = client.get(url).send().await?.error_for_status()?;
    if let Some(length) = response.content_length() {
        ensure!(
            length == size,
            "Update download size differs from its manifest"
        );
    }
    let mut file = File::create_new(path)?;
    let mut hasher = Sha256::new();
    let mut copied = 0;
    let mut reported = 0;
    progress(0, size);
    while let Some(chunk) = response.chunk().await? {
        copied += chunk.len() as u64;
        ensure!(copied <= size, "Update download exceeded its declared size");
        hasher.update(&chunk);
        file.write_all(&chunk)?;
        if copied == size || copied - reported >= 4 * 1024 * 1024 {
            progress(copied, size);
            reported = copied;
        }
    }
    ensure!(
        copied == size && format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(digest),
        "Update download failed verification"
    );
    file.sync_all()?;
    Ok(())
}

pub(crate) fn valid_digest(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Deserialize)]
struct Manifest {
    version: Version,
    artifacts: BTreeMap<String, Artifact>,
}

#[derive(Deserialize)]
struct Artifact {
    url: String,
    sha256: String,
    size: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AppUpdate {
    Disabled,
    Current,
    Installed(Version),
}

pub async fn update_app(data: &Path, force: bool) -> Result<AppUpdate> {
    let (Some(feed), Some(key)) = (
        option_env!("DUBBING_MACHINE_UPDATE_FEED"),
        option_env!("DUBBING_MACHINE_UPDATE_PUBLIC_KEY"),
    ) else {
        return Ok(AppUpdate::Disabled);
    };
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let current_binary = env::current_exe()?;
    let installation = format!(
        "{:x}",
        Sha256::digest(current_binary.as_os_str().as_encoded_bytes())
    );
    let directory = data.join("app-update").join(installation);
    fs::create_dir_all(&directory)?;
    let _lock = lock(&directory.join("update.lock")).await?;
    let last_check = directory.join("checked.json");
    let installed = directory.join("installed.json");
    let installed_version: Option<Version> = storage::load_or_default(&installed)?;
    if !force && !check_due(storage::load_or_default(&last_check)?) {
        return Ok(AppUpdate::Current);
    }
    storage::save(&last_check, &now())?;
    let client = client()?;
    let manifest = read_bytes(&client, feed, 64 * 1024).await?;
    let signature = read_bytes(&client, &format!("{feed}.minisig"), 4096).await?;
    let manifest = verify_manifest(&manifest, &signature, key)?;
    if manifest.version <= current
        || installed_version.is_some_and(|version| manifest.version <= version)
    {
        return Ok(AppUpdate::Current);
    }

    let platform = format!("{}-{}", env::consts::OS, env::consts::ARCH);
    let artifact = manifest
        .artifacts
        .get(&platform)
        .with_context(|| format!("No release artifact for {platform}"))?;
    let scratch = tempfile::tempdir_in(&directory)?;
    let binary = scratch.path().join(executable("dubbing-machine"));
    download(
        &client,
        Url::parse(&artifact.url)?,
        &binary,
        artifact.size,
        &artifact.sha256,
    )
    .await?;
    tokio::task::spawn_blocking(move || {
        let _scratch = scratch;
        self_replace::self_replace(binary)
    })
    .await??;
    storage::save(&installed, &Some(manifest.version.clone()))?;
    Ok(AppUpdate::Installed(manifest.version))
}

fn verify_manifest(bytes: &[u8], signature: &[u8], key: &str) -> Result<Manifest> {
    let key = PublicKey::from_base64(key)?;
    let signature = Signature::decode(std::str::from_utf8(signature)?)?;
    key.verify(bytes, &signature, false)?;
    let manifest: Manifest = serde_json::from_slice(bytes)?;
    for artifact in manifest.artifacts.values() {
        ensure!(
            valid_digest(&artifact.sha256)
                && (1..=APP_LIMIT).contains(&artifact.size)
                && Url::parse(&artifact.url)?.scheme() == "https",
            "Invalid signed release artifact"
        );
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::verify_manifest;

    #[test]
    fn requires_the_signed_release_manifest() {
        let key = "RWRZAxaoa3VWaLK6VBqgFTulLoxpraw0jjwdey9cfy6WNaUwZjcVFFvI";
        let signature = concat!(
            "untrusted comment: test\n",
            "RURZAxaoa3VWaGCdoU0OKDlkCPHeAsYuw6Nnyxs+ucYMhTl2o0kHVA2nILCqUk8mWobJQMUr/wKh2FxWHymELA2+GQTHclFdXgA=\n",
            "trusted comment: update test fixture\n",
            "1g1XnwlQSd/8wrF5Y4EYVE5ZD9jwXibEmXCBP9lsJlRHMYPZUquTEGo1nG7FF9GErBc4VNpTKxmqv3RnwyTDDQ==\n",
        );
        let manifest = br#"{"version":"2.0.0","artifacts":{}}"#;
        assert_eq!(
            verify_manifest(manifest, signature.as_bytes(), key)
                .unwrap()
                .version
                .to_string(),
            "2.0.0"
        );
        assert!(
            verify_manifest(
                br#"{"version":"3.0.0","artifacts":{}}"#,
                signature.as_bytes(),
                key
            )
            .is_err()
        );
    }
}
