//! Linux file association: `ferrosheet --register` / `--unregister`.
//!
//! Writes a desktop entry and the icon to the user's data folder (no root) and makes
//! ferrosheet the default app for its file types with `xdg-mime`. Run from an AppImage,
//! the entry starts the AppImage, so it keeps working after updates.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The entry the AppImage carries as well; only `Exec` is replaced here.
const DESKTOP: &str = include_str!("../assets/ferrosheet.desktop");
const ICON: &[u8] = include_bytes!("../assets/icon.png");
const ENTRY: &str = "ferrosheet.desktop";

#[derive(Clone, Copy)]
pub enum Action {
    Register,
    Unregister,
}

/// Runs `action` and reports the outcome in a small dialog.
pub fn run(action: Action) {
    let result = run_quiet(action).map(|_| match action {
        Action::Register => crate::text::registered(),
        Action::Unregister => crate::text::unregistered(),
    });
    let (level, msg) = match result {
        Ok(msg) => (rfd::MessageLevel::Info, msg.to_owned()),
        Err(e) => (
            rfd::MessageLevel::Error,
            format!("{}: {e}", crate::text::register_failed()),
        ),
    };
    // The dialog needs zenity here; the terminal sees the outcome without it too.
    println!("{msg}");
    rfd::MessageDialog::new()
        .set_title(crate::text::APP)
        .set_level(level)
        .set_description(msg)
        .show();
}

/// Runs `action` without a dialog; the exit code tells the outcome (`--quiet`).
pub fn run_quiet(action: Action) -> io::Result<()> {
    match action {
        Action::Register => register(),
        Action::Unregister => unregister(),
    }
}

/// Re-registers silently when the registered entry starts a file that is gone (the
/// AppImage or folder was moved). Other copies leave a working entry alone.
pub fn refresh_if_moved() {
    let (Ok(apps), Ok(me)) = (applications(), crate::update::installed()) else {
        return;
    };
    let Ok(entry) = std::fs::read_to_string(apps.join(ENTRY)) else {
        return;
    };
    if registered_exe(&entry).is_some_and(|p| p != me.path && !p.exists()) {
        let _ = write_entry(&apps, &me.path);
    }
}

fn register() -> io::Result<()> {
    let exe = crate::update::installed()?.path;
    let apps = applications()?;
    write_entry(&apps, &exe)?;
    let icons = data_home()?.join("icons/hicolor/256x256/apps");
    std::fs::create_dir_all(&icons)?;
    std::fs::write(icons.join("ferrosheet.png"), ICON)?;
    refresh_caches(&apps);
    let out = Command::new("xdg-mime")
        .arg("default")
        .arg(ENTRY)
        .args(mime_types())
        .output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(io::Error::other(format!("xdg-mime: {}", err.trim())));
    }
    Ok(())
}

fn unregister() -> io::Result<()> {
    let apps = applications()?;
    remove(&apps.join(ENTRY))?;
    remove(&data_home()?.join("icons/hicolor/256x256/apps/ferrosheet.png"))?;
    refresh_caches(&apps);
    Ok(())
}

fn remove(file: &Path) -> io::Result<()> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn write_entry(apps: &Path, exe: &Path) -> io::Result<()> {
    std::fs::create_dir_all(apps)?;
    std::fs::write(apps.join(ENTRY), entry(exe)?)
}

/// Best effort: menus pick the entry up without these too, only later.
fn refresh_caches(apps: &Path) {
    let _ = Command::new("update-desktop-database").arg(apps).output();
}

fn data_home() -> io::Result<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from)
        && dir.is_absolute()
    {
        return Ok(dir);
    }
    let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?;
    Ok(PathBuf::from(home).join(".local/share"))
}

fn applications() -> io::Result<PathBuf> {
    Ok(data_home()?.join("applications"))
}

fn mime_types() -> Vec<&'static str> {
    DESKTOP
        .lines()
        .find_map(|l| l.strip_prefix("MimeType="))
        .unwrap_or_default()
        .split(';')
        .filter(|m| !m.is_empty())
        .collect()
}

/// The desktop entry with `Exec` pointing at `exe`.
fn entry(exe: &Path) -> io::Result<String> {
    let exec = format!("Exec={} %f", quote(exe)?);
    Ok(DESKTOP
        .lines()
        .map(|l| if l.starts_with("Exec=") { &exec } else { l })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n")
}

/// Quotes a path for `Exec` as the Desktop Entry Specification asks: in double quotes,
/// with `"`, `` ` ``, `$` and `\` escaped by a backslash, which itself is written as `\\`
/// because string values are unescaped once before the quoting rules; `%` doubled.
fn quote(exe: &Path) -> io::Result<String> {
    let s = exe
        .to_str()
        .filter(|s| !s.contains(['\n', '\r']))
        .ok_or_else(|| io::Error::other(format!("unusable path {}", exe.display())))?;
    let mut q = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '`' | '$' => {
                q.push_str(r"\\");
                q.push(c);
            }
            '\\' => q.push_str(r"\\\\"),
            '%' => q.push_str("%%"),
            _ => q.push(c),
        }
    }
    q.push('"');
    Ok(q)
}

/// The file an entry written by [`entry`] starts, for paths without escapes.
fn registered_exe(entry: &str) -> Option<PathBuf> {
    let exec = entry.lines().find_map(|l| l.strip_prefix("Exec=\""))?;
    let path = &exec[..exec.find('"')?];
    (!path.contains(['\\', '%'])).then(|| PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosheet_core::EXTENSIONS;

    #[test]
    fn every_file_type_has_a_mime_type() {
        let mime = |ext: &str| match ext {
            "xls" => "application/vnd.ms-excel",
            "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "xlsm" => "application/vnd.ms-excel.sheet.macroEnabled.12",
            "xlsb" => "application/vnd.ms-excel.sheet.binary.macroEnabled.12",
            "ods" => "application/vnd.oasis.opendocument.spreadsheet",
            "csv" => "text/csv",
            "tsv" => "text/tab-separated-values",
            other => panic!("no MIME type for .{other}"),
        };
        let types = mime_types();
        for ext in EXTENSIONS {
            assert!(types.contains(&mime(ext)), "{ext} missing in MimeType");
        }
        assert_eq!(types.len(), EXTENSIONS.len());
    }

    #[test]
    fn entry_starts_the_given_file() {
        let e = entry(Path::new("/home/a b/ferrosheet.AppImage")).unwrap();
        assert!(e.contains("\nExec=\"/home/a b/ferrosheet.AppImage\" %f\n"));
        assert_eq!(e.matches("Exec=").count(), 1);
        assert!(e.contains("\nMimeType="));
        assert_eq!(
            registered_exe(&e),
            Some(PathBuf::from("/home/a b/ferrosheet.AppImage"))
        );
    }

    #[test]
    fn quotes_what_the_exec_key_would_read_otherwise() {
        let q = |s: &str| quote(Path::new(s)).unwrap();
        assert_eq!(q("/opt/x"), "\"/opt/x\"");
        assert_eq!(q("/a\"b`c$d"), r#""/a\\"b\\`c\\$d""#);
        assert_eq!(q(r"/a\b"), r#""/a\\\\b""#);
        assert_eq!(q("/100%/x"), "\"/100%%/x\"");
        // a line break would end the key and start a new one
        assert!(quote(Path::new("/a\nExec=evil")).is_err());
        assert_eq!(registered_exe(&entry(Path::new("/100%/x")).unwrap()), None);
    }
}
