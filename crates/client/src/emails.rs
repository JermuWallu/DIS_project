//! Emails offered by the drop-down on the login screen: the ones used on this computer, newest
//! first, then the demo logins.
//!
//! They are kept in a text file with one email per line. Passwords are never stored.

use std::path::PathBuf;

/// Logins used in the demo (`docs/demo_script.md`), always offered.
pub const DEMO_EMAILS: [&str; 4] = [
    "hero@example.test",
    "aria@woah.test",
    "eira@woah.test",
    "rowan@woah.test",
];

/// How many used emails are kept.
pub const MAX_USED: usize = 10;

/// The emails used on this computer.
pub struct EmailHistory {
    path: Option<PathBuf>,
    used: Vec<String>,
}

impl EmailHistory {
    /// Where the emails are kept. **Inputs:** none; reads `XDG_DATA_HOME` and the home folder.
    /// **Output:** `<data folder>/woah/emails.txt`, or `None` without a home folder.
    pub fn default_path() -> Option<PathBuf> {
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| Some(std::env::home_dir()?.join(".local/share")))?;
        Some(data.join("woah").join("emails.txt"))
    }

    /// Reads the used emails; a missing or unreadable file counts as none.
    ///
    /// **Inputs:** `path` – the file, or `None` to remember only until the client closes.
    /// **Output:** the history.
    pub fn open(path: Option<PathBuf>) -> EmailHistory {
        let used = read(&path).unwrap_or_default();
        EmailHistory { path, used }
    }

    /// What the drop-down offers. **Inputs:** `self`. **Output:** used emails, newest first, then
    /// the demo logins that haven't been used.
    pub fn choices(&self) -> Vec<String> {
        let mut all = self.used.clone();
        let unused = DEMO_EMAILS
            .iter()
            .filter(|d| !self.used.iter().any(|u| u == *d));
        all.extend(unused.map(|d| d.to_string()));
        all
    }

    /// Puts an email first in the list and saves it. A file that can't be written is no error:
    /// the email is then remembered until the client closes.
    ///
    /// **Inputs:** `email` – an address that just logged in. **Output:** none.
    pub fn remember(&mut self, email: &str) {
        // Another client may have added emails since this one read the file.
        if let Some(used) = read(&self.path) {
            self.used = used;
        }
        let email = email.trim().to_lowercase(); // as the account service stores it
        self.used.retain(|u| *u != email);
        self.used.insert(0, email);
        self.used.truncate(MAX_USED);
        if let Some(path) = &self.path {
            if let Some(folder) = path.parent() {
                let _ = std::fs::create_dir_all(folder);
            }
            let _ = std::fs::write(path, self.used.join("\n") + "\n");
        }
    }
}

/// Reads the file of used emails. **Inputs:** `path`. **Output:** its lines without empty ones, or
/// `None` if there is no readable file.
fn read(path: &Option<PathBuf>) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(path.as_ref()?).ok()?;
    let lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    Some(lines.map(String::from).collect())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The file one test uses. **Inputs:** `name` – unique per test. **Output:** its path.
    pub fn temp_file_path(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join("woah-client-tests");
        folder.join(name).join("emails.txt")
    }

    /// Like [`temp_file_path`], with nothing there yet. **Inputs:** `name`. **Output:** the path.
    pub fn temp_file(name: &str) -> PathBuf {
        let path = temp_file_path(name);
        let _ = std::fs::remove_file(&path);
        path
    }

    /// Before the first login the demo logins are offered.
    #[test]
    fn starts_with_the_demo_logins() {
        let h = EmailHistory::open(Some(temp_file("start")));
        assert_eq!(h.choices(), DEMO_EMAILS);
    }

    /// Used emails come first, newest on top, and every address appears once.
    #[test]
    fn used_emails_come_first() {
        let mut h = EmailHistory::open(Some(temp_file("order")));
        h.remember("kelvorn@woah.test");
        h.remember("rowan@woah.test");
        h.remember(" Kelvorn@WOAH.test ");
        assert_eq!(
            h.choices(),
            [
                "kelvorn@woah.test",
                "rowan@woah.test",
                "hero@example.test",
                "aria@woah.test",
                "eira@woah.test"
            ]
        );
    }

    /// The list is still there after a restart.
    #[test]
    fn survives_a_restart() {
        let path = temp_file("restart");
        EmailHistory::open(Some(path.clone())).remember("kelvorn@woah.test");
        let h = EmailHistory::open(Some(path));
        assert_eq!(h.choices()[0], "kelvorn@woah.test");
        assert_eq!(h.choices().len(), DEMO_EMAILS.len() + 1);
    }

    /// Two clients that are open at the same time don't erase each other's emails.
    #[test]
    fn two_clients_share_the_list() {
        let path = temp_file("shared");
        let mut a = EmailHistory::open(Some(path.clone()));
        let mut b = EmailHistory::open(Some(path.clone()));
        a.remember("first@woah.test");
        b.remember("second@woah.test");
        let h = EmailHistory::open(Some(path));
        assert_eq!(h.choices()[..2], ["second@woah.test", "first@woah.test"]);
    }

    /// Only the newest emails are kept.
    #[test]
    fn old_emails_drop_out() {
        let mut h = EmailHistory::open(Some(temp_file("cap")));
        for i in 0..MAX_USED + 5 {
            h.remember(&format!("p{i}@woah.test"));
        }
        assert_eq!(h.choices().len(), MAX_USED + DEMO_EMAILS.len());
        assert_eq!(h.choices()[0], format!("p{}@woah.test", MAX_USED + 4));
    }

    /// Without a writable file the client still works and remembers until it closes.
    #[test]
    fn works_without_a_file() {
        for path in [None, Some(PathBuf::from("/proc/woah/emails.txt"))] {
            let mut h = EmailHistory::open(path);
            h.remember("kelvorn@woah.test");
            h.remember("lunafae@woah.test");
            assert_eq!(h.choices()[..2], ["lunafae@woah.test", "kelvorn@woah.test"]);
        }
    }
}
