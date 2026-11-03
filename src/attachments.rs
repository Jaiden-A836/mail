//! Safe handling of attachment names, saving and opening.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

const WINDOWS_RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Extensions that run code when opened. These are never opened through the
/// operating system; the user must save them and decide for themselves.
const EXECUTABLE_EXTENSIONS: &[&str] = &[
    "exe", "com", "bat", "cmd", "scr", "msi", "msp", "pif", "lnk", "ps1", "psm1", "vbs", "vbe",
    "js", "jse", "wsf", "wsh", "hta", "cpl", "reg", "jar", "sh", "bash", "zsh", "command", "app",
    "pkg", "dmg", "deb", "rpm", "appimage", "apk", "desktop", "scpt", "workflow",
];

/// Reduce an untrusted attachment name to a single safe path component.
pub fn sanitize_filename(name: &str) -> String {
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = leaf
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if trimmed.is_empty() {
        return "attachment".to_string();
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed).to_lowercase();
    let mut result = if WINDOWS_RESERVED.contains(&stem.as_str()) {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    };
    if result.chars().count() > 120 {
        let ext = Path::new(&result)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.chars().count() <= 12)
            .map(|e| format!(".{e}"))
            .unwrap_or_default();
        let keep = 120 - ext.chars().count();
        result = result.chars().take(keep).collect::<String>() + &ext;
    }
    result
}

/// Write `data` into `dir` under a safe, non-colliding name and return the
/// path. Existing files are never overwritten.
pub fn save_unique(dir: &Path, filename: &str, data: &[u8]) -> Result<PathBuf> {
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let safe = sanitize_filename(filename);
    let path = Path::new(&safe);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment");
    let ext = path.extension().and_then(|e| e.to_str());

    for n in 0..1000 {
        let candidate = match (n, ext) {
            (0, _) => safe.clone(),
            (n, Some(ext)) => format!("{stem} ({n}).{ext}"),
            (n, None) => format!("{stem} ({n})"),
        };
        let target = dir.join(candidate);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut file) => {
                file.write_all(data)
                    .and_then(|()| file.flush())
                    .with_context(|| format!("cannot write {}", target.display()))?;
                return Ok(target);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| format!("cannot create {}", target.display()));
            }
        }
    }
    bail!("too many files named '{safe}' in {}", dir.display())
}

/// Whether the file type may run code when opened by the system.
pub fn is_executable_type(filename: &str) -> bool {
    Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXECUTABLE_EXTENSIONS.contains(&e.to_lowercase().as_str()))
}

/// Open a saved file with the operating system's default application.
pub fn open_external(path: &Path) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if is_executable_type(name) {
        bail!("'{name}' is an executable file type and will not be opened; save it instead");
    }
    open::that_detached(path).with_context(|| format!("cannot open {}", path.display()))
}

/// Human-readable size such as `1.4 MB`.
pub fn format_size(bytes: usize) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Default directory for saved attachments.
pub fn default_downloads_dir(configured: Option<&Path>) -> PathBuf {
    configured
        .map(Path::to_path_buf)
        .or_else(dirs::download_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Expand a leading `~` in a user-typed path.
pub fn expand_home(input: &str) -> PathBuf {
    let trimmed = input.trim();
    if trimmed == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(trimmed));
    }
    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_traversal_and_reserved_names() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("C:\\Windows\\evil.exe"), "evil.exe");
        assert_eq!(sanitize_filename("a<b>:c?.txt"), "a_b__c_.txt");
        assert_eq!(sanitize_filename("  ..  "), "attachment");
        assert_eq!(sanitize_filename("NUL.txt"), "_NUL.txt");
        assert_eq!(sanitize_filename(""), "attachment");
        assert!(sanitize_filename(&"x".repeat(500)).chars().count() <= 120);
        let long = format!("{}.pdf", "y".repeat(300));
        assert!(sanitize_filename(&long).ends_with(".pdf"));
    }

    #[test]
    fn never_overwrites_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let first = save_unique(dir.path(), "a.txt", b"one").unwrap();
        let second = save_unique(dir.path(), "a.txt", b"two").unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read(&first).unwrap(), b"one");
        assert_eq!(fs::read(&second).unwrap(), b"two");
        assert!(second.starts_with(dir.path()));
        let escaped = save_unique(dir.path(), "../../x.txt", b"x").unwrap();
        assert_eq!(escaped.parent().unwrap(), dir.path());
    }

    #[test]
    fn blocks_executable_types() {
        assert!(is_executable_type("setup.EXE"));
        assert!(is_executable_type("run.sh"));
        assert!(!is_executable_type("report.pdf"));
        assert!(open_external(Path::new("/tmp/x.bat")).is_err());
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(5 * 1024 * 1024), "5.0 MB");
    }
}
