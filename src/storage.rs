use anyhow::{Context, Result};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::File,
    io::{self, BufReader, Write},
    path::Path,
};

pub fn load<T: DeserializeOwned>(path: &Path) -> Result<T> {
    match read(path) {
        Ok(value) => Ok(value),
        Err(original) => read(&backup(path)).with_context(|| {
            format!(
                "Could not read {} or its backup ({original:#})",
                path.display()
            )
        }),
    }
}

pub fn load_or_default<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    if path.try_exists()? || backup(path).try_exists()? {
        load(path)
    } else {
        Ok(T::default())
    }
}

pub fn save<T: Serialize + DeserializeOwned>(path: &Path, value: &T) -> Result<()> {
    if let Ok(previous) = read::<T>(path) {
        atomic_write(&backup(path), |file| write_json(file, &previous))?;
    }
    atomic_write(path, |file| write_json(file, value))
}

pub fn copy(source: &Path, destination: &Path) -> Result<()> {
    let mut input = File::open(source).with_context(|| format!("Open {}", source.display()))?;
    atomic_write(destination, |file| {
        io::copy(&mut input, file)?;
        Ok(())
    })
}

pub fn atomic_write(path: &Path, write: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    write(temporary.as_file_mut())?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(path)
        .with_context(|| format!("Replace {}", path.display()))?;
    #[cfg(unix)]
    File::open(directory)?.sync_all()?;
    Ok(())
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let reader = BufReader::new(File::open(path)?);
    Ok(serde_json::from_reader(reader)?)
}

fn backup(path: &Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".bak");
    name.into()
}

fn write_json(file: &mut File, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer_pretty(&mut *file, value)?;
    file.write_all(b"\n")?;
    Ok(())
}
