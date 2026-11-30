//! User settings, kept as `key=value` lines in `settings.txt` in the user's
//! configuration folder. Unknown keys and broken lines are ignored, missing ones keep
//! their default, so an old or hand-edited file never stops the app.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// The automatic update check runs at most this often.
const CHECK_EVERY: u64 = 24 * 60 * 60;

#[derive(Debug, PartialEq)]
pub struct Settings {
    /// Where the settings are stored; `None` keeps them in memory only (tests).
    file: Option<PathBuf>,
    /// Check for updates at start (at most once a day).
    pub auto_update: bool,
    /// Also install pre-releases.
    pub beta: bool,
    /// When the last check finished, in seconds since 1970 (0: never).
    pub last_check: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            file: None,
            auto_update: true,
            beta: false,
            last_check: 0,
        }
    }
}

impl Settings {
    pub fn load() -> Settings {
        let file = config_dir().map(|d| d.join("settings.txt"));
        let mut s = file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .map(|t| parse(&t))
            .unwrap_or_default();
        s.file = file;
        s
    }

    pub fn save(&self) {
        let Some(f) = &self.file else { return };
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(f, self.to_text());
    }

    /// Whether the automatic check at start is due at `now` (seconds since 1970).
    pub fn check_due(&self, now: u64) -> bool {
        // A clock set back counts as due, or the check could stop for a long time.
        self.auto_update && (now < self.last_check || now - self.last_check >= CHECK_EVERY)
    }

    fn to_text(&self) -> String {
        let on = |b: bool| if b { "on" } else { "off" };
        format!(
            "auto_update={}\nbeta={}\nlast_check={}\n",
            on(self.auto_update),
            on(self.beta),
            self.last_check
        )
    }
}

fn parse(text: &str) -> Settings {
    let mut s = Settings::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let flag = match value {
            "on" => Some(true),
            "off" => Some(false),
            _ => None,
        };
        match (key.trim(), flag) {
            ("auto_update", Some(b)) => s.auto_update = b,
            ("beta", Some(b)) => s.beta = b,
            ("last_check", _) => s.last_check = value.parse().unwrap_or(0),
            _ => {}
        }
    }
    s
}

/// Seconds since 1970.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// ferrosheet's folder in the user's configuration folder; `None` in tests, so that
/// they never touch the real one.
pub fn config_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let dir = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else if let Some(x) = std::env::var_os("XDG_CONFIG_HOME") {
        PathBuf::from(x)
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(".config")
    };
    Some(dir.join("ferrosheet"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_the_file_and_default_to_auto_updates() {
        let s = Settings {
            file: None,
            auto_update: false,
            beta: true,
            last_check: 1_700_000_000,
        };
        assert_eq!(parse(&s.to_text()), s);
        assert_eq!(parse(""), Settings::default());
        assert!(Settings::default().auto_update);
        assert!(!Settings::default().beta);
    }

    #[test]
    fn broken_lines_keep_the_defaults() {
        let s = parse("auto_update=maybe\nbeta\nlast_check=soon\nother=on\n beta = on \n");
        assert!(s.auto_update);
        assert!(s.beta);
        assert_eq!(s.last_check, 0);
    }

    #[test]
    fn checks_at_most_once_a_day_and_never_when_off() {
        let mut s = Settings {
            last_check: 1_000_000,
            ..Settings::default()
        };
        assert!(!s.check_due(1_000_000 + 60));
        assert!(!s.check_due(1_000_000 + CHECK_EVERY - 1));
        assert!(s.check_due(1_000_000 + CHECK_EVERY));
        // clock set back
        assert!(s.check_due(999_000));
        assert!(Settings::default().check_due(now()));
        s.auto_update = false;
        assert!(!s.check_due(1_000_000 + 10 * CHECK_EVERY));
    }
}
