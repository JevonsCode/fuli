//! A service without a console has nowhere to print. The few things worth telling the
//! person later (it could not start, the window would not open) go to one small file
//! the `fuli` command can point at.

use std::io::Write;
use std::path::Path;

use fuli_domain::now_rfc3339;

pub const FILE_NAME: &str = "daemon.log";

pub fn note(data_dir: &Path, what: &str) {
    eprintln!("fuli-daemon: {what}");
    let _ = std::fs::create_dir_all(data_dir);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(data_dir.join(FILE_NAME))
    {
        let _ = writeln!(file, "{} {what}", now_rfc3339());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_appended_with_their_time() {
        let dir = std::env::temp_dir().join(format!(
            "fuli-daemon-test-log-{}-{}",
            std::process::id(),
            fuli_domain::new_id()
        ));
        note(&dir, "could not start: the pipe is taken");
        note(&dir, "window not opened: missing");
        let text = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("could not start: the pipe is taken"));
        assert!(lines[1].contains("window not opened"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
