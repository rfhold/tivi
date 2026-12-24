use std::{
    fs::{self, DirBuilder},
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    process::{self, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use tokio::{process::Command, time::timeout};

use super::Row;

pub(super) fn rows(status: Option<&str>) -> Vec<Row> {
    vec![
        Row::new(
            "version",
            "Installed",
            "Tivi version",
            env!("CARGO_PKG_VERSION"),
            false,
        ),
        Row::new("check", "Updates", "Check for updates", "", true),
        Row::new(
            "status",
            "Updates",
            "Status",
            status.unwrap_or("Not checked yet"),
            false,
        ),
    ]
}

pub(super) async fn check() -> Result<String, String> {
    let db = TemporaryDb::new()?;
    // GNU timeout also signals checkupdates' fakeroot/pacman children.
    let output = timeout(
        Duration::from_secs(25),
        Command::new("/usr/bin/timeout")
            .args([
                "--kill-after=2s",
                "20s",
                "/usr/bin/checkupdates",
                "--nocolor",
            ])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C")
            .env("CHECKUPDATES_DB", &db.0)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| "Update check timed out.".to_owned())?
    .map_err(|error| format!("Could not start the update check: {error}"))?;
    report(output.status.code(), &output.stdout, &output.stderr)
}

struct TemporaryDb(PathBuf);

impl TemporaryDb {
    fn new() -> Result<Self, String> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| format!("Could not timestamp the update check: {error}"))?;
        let path = PathBuf::from(format!(
            "/tmp/tivi-checkupdates-{}-{}",
            process::id(),
            stamp.as_nanos()
        ));
        DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|error| format!("Could not create a temporary update database: {error}"))?;
        Ok(Self(path))
    }
}

impl Drop for TemporaryDb {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn report(code: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Result<String, String> {
    match code {
        Some(0) => {
            let text = std::str::from_utf8(stdout)
                .map_err(|_| "checkupdates returned invalid text.".to_owned())?;
            let mut count = 0;
            for line in text.lines().filter(|line| !line.trim().is_empty()) {
                let fields: Vec<_> = line.split_whitespace().collect();
                if !matches!(fields.as_slice(), [_, _, "->", _]) {
                    return Err("checkupdates returned an invalid package list.".into());
                }
                count += 1;
            }
            match count {
                0 => Err("checkupdates returned an empty package list after success.".into()),
                1 => Ok("1 package update available".into()),
                _ => Ok(format!("{count} package updates available")),
            }
        }
        Some(2) => Ok("No package updates available".into()),
        Some(124 | 137) => Err("Update check timed out.".into()),
        _ => {
            let detail = String::from_utf8_lossy(stderr);
            match detail.lines().find(|line| !line.trim().is_empty()) {
                Some(line) => Err(format!("Update check failed: {}", line.trim())),
                None => Err("Update check failed.".into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_available_current_and_failed_checks() {
        assert_eq!(
            report(Some(0), b"pkg 1.1-1 -> 1.2-1\n", b""),
            Ok("1 package update available".into())
        );
        assert_eq!(
            report(Some(0), b"pkg 1 -> 2\nother 3 -> 4\n", b""),
            Ok("2 package updates available".into())
        );
        assert_eq!(
            report(Some(2), b"", b""),
            Ok("No package updates available".into())
        );
        for code in [None, Some(1), Some(124), Some(127), Some(137)] {
            assert!(report(code, b"", b"").is_err());
        }
        assert!(report(Some(0), b"not an upgrade\n", b"").is_err());
        assert!(report(Some(0), b"", b"").is_err());
    }

    #[test]
    fn check_is_the_only_update_action() {
        let rows = rows(Some("No package updates available"));
        assert_eq!(rows[0].value, env!("CARGO_PKG_VERSION"));
        assert_eq!(rows[2].value, "No package updates available");
        assert_eq!(
            rows.iter()
                .filter(|row| row.enabled)
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["check"]
        );
    }

    #[test]
    fn isolates_and_cleans_the_temporary_database() {
        use std::os::unix::fs::PermissionsExt;

        let db = TemporaryDb::new().unwrap();
        assert_eq!(
            fs::metadata(&db.0).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let path = db.0.clone();
        drop(db);
        assert!(!path.exists());
    }
}
