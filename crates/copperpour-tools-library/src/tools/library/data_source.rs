//! The SQLite file behind an ODBC data source name (#139). KiCad hands the
//! name to the system's ODBC driver manager, so it is looked up here as that
//! does: the user's entry of the name before the system's, never a mix of the
//! two. Checked against KiCad 11 with unixODBC and the SQLite driver 0.99991.
//!
//! An entry can hold a login, and its values anything, so only its driver and
//! database are read, and no refusal quotes either.

use std::path::{Path, PathBuf};

/// What a data source's entry says of its database.
#[derive(Debug, Default, PartialEq)]
struct Entry {
    driver: String,
    database: String,
}

/// The database file the data source `dsn` names, and what to call the data
/// source.
pub(super) fn sqlite_file(dsn: &str) -> Result<(PathBuf, String), String> {
    // Any byte that is no text reads as this character, also in another name.
    if dsn.contains('\u{fffd}') {
        return Err("the name of its ODBC data source is not valid Unicode text".to_owned());
    }
    // A connection string or a URL with a login can stand where the name
    // belongs. ODBC allows none of these characters in a name.
    let name = if dsn.contains(['=', ';', '@']) {
        String::new()
    } else {
        format!(" '{dsn}'")
    };
    let (owner, entry) =
        find(dsn).map_err(|reason| format!("its ODBC data source{name} {reason}"))?;
    let source = format!("the {owner} ODBC data source{name}");
    let refused = |reason: &str| Err(format!("{source} {reason}"));
    if entry.driver.is_empty() {
        return refused("names no Driver");
    }
    if !entry.driver.to_ascii_lowercase().contains("sqlite") {
        return refused(
            "names an ODBC driver that is not a SQLite one, and Copperpour reads only SQLite \
             databases",
        );
    }
    if entry.database.is_empty() {
        return refused("names no Database file");
    }
    if entry.database.contains('\u{fffd}') {
        return refused("names a Database file whose path is not valid Unicode text");
    }
    if !is_whole_path(&entry.database) {
        return refused("does not give the whole path of its Database file");
    }
    Ok((entry.database.into(), source))
}

/// The Windows driver replaces the variables of KiCad's environment in a path.
fn is_whole_path(path: &str) -> bool {
    Path::new(path).is_absolute() && !(cfg!(windows) && path.contains('%'))
}

#[cfg(not(windows))]
use ini::find;
#[cfg(windows)]
use registry::find;

/// unixODBC's `odbc.ini` files, also on macOS, whose KiCad brings unixODBC.
#[cfg(not(windows))]
mod ini {
    use super::Entry;
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    /// The entry of `dsn` and whose it is, or why there is none to use.
    pub(super) fn find(dsn: &str) -> Result<(&'static str, Entry), String> {
        reads_both_files(std::env::var_os("ODBCSEARCH"))?;
        find_in(&user_file(), &system_files(), dsn)
    }

    /// Whether unixODBC reads the system's file after the user's, by what its
    /// setting `ODBCSEARCH` says.
    pub(super) fn reads_both_files(search: Option<OsString>) -> Result<(), String> {
        match search.as_deref().and_then(|search| search.to_str()) {
            Some(only @ ("ODBC_USER_DSN" | "ODBC_SYSTEM_DSN")) => Err(format!(
                "cannot be looked up, because ODBCSEARCH is {only}, with which KiCad reads only \
                 the user's or only the system's data sources. Unset ODBCSEARCH, or leave the \
                 data source out and name its Driver and Database in the connection_string of the \
                 .kicad_dbl file"
            )),
            _ => Ok(()),
        }
    }

    pub(super) fn find_in(
        user: &Path,
        system: &[PathBuf],
        dsn: &str,
    ) -> Result<(&'static str, Entry), String> {
        let read = |text: &Option<String>, indented| entry(text.as_deref()?, dsn, indented);
        if let Some(entry) = read(&load(user)?, true) {
            // unixODBC finds the driver in a user file it may not write to, but
            // passes the file over for the database.
            if !is_writable(user) {
                return Err(format!(
                    "is in the user's {}, which is read-only, and KiCad ignores the Database of a \
                     read-only file. Make that file writable, or leave the data source out and \
                     name its Driver and Database in the connection_string of the .kicad_dbl file",
                    user.display()
                ));
            }
            return Ok(("user", entry));
        }
        // unixODBC reads the indented lines of a system file only when it cannot
        // write to the user's.
        let texts: Vec<_> = system
            .iter()
            .map(|file| load(file))
            .collect::<Result<_, _>>()?;
        let differs = |text| read(text, true) != read(text, false);
        if let Some(file) = texts.iter().position(differs) {
            return Err(format!(
                "is in the system's {}, where KiCad does not always read an indented line. Remove \
                 the spaces or tabs at the start of its lines",
                system[file].display()
            ));
        }
        let files: Vec<_> = system
            .iter()
            .map(|file| file.display().to_string())
            .collect();
        let Some(entry) = texts.iter().find_map(|text| read(text, false)) else {
            let files = files.join(" or ");
            return Err(format!("was not found in {} or {files}", user.display()));
        };
        // unixODBC is built to read one of them, and which one is not known.
        if texts.len() > 1 && texts.iter().all(Option::is_some) {
            return Err(format!(
                "is a system one, but {} both exist, and KiCad reads only one of them. Remove the \
                 one it does not read, or leave the data source out and name its Driver and \
                 Database in the connection_string of the .kicad_dbl file",
                files.join(" and ")
            ));
        }
        Ok(("system", entry))
    }

    /// The text of an `odbc.ini`, if there is one. unixODBC reads the rest of a
    /// line of more than 999 bytes as a line of its own.
    fn load(file: &Path) -> Result<Option<String>, String> {
        let shown = file.display();
        match std::fs::read(file) {
            Ok(text)
                if text
                    .split(|byte| *byte == b'\n')
                    .any(|line| line.len() > 999) =>
            {
                Err(format!(
                    "cannot be looked up, because {shown} has a line of more than 999 bytes, \
                     which KiCad reads as two. Shorten that line"
                ))
            }
            Ok(text) => Ok(Some(String::from_utf8_lossy(&text).into_owned())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!(
                "cannot be looked up, because {shown} cannot be read: {error}"
            )),
        }
    }

    /// The first section `dsn` of an `odbc.ini`, as unixODBC reads it: not at
    /// all with text or an indented section first, and the first of two settings
    /// with a key. `iniOpen` reads the other `indented` lines, `iniAppend` not.
    pub(super) fn entry(text: &str, dsn: &str, indented: bool) -> Option<Entry> {
        let skipped =
            |line: &&str| line.trim_ascii().is_empty() || line.trim_ascii().starts_with(['#', ';']);
        let name = |line: &str| {
            Some(
                line.strip_prefix('[')?
                    .split(']')
                    .next()?
                    .trim_ascii()
                    .to_owned(),
            )
        };
        let mut lines = text.lines().skip_while(skipped).peekable();
        name(lines.peek()?)?;
        let mut lines = lines.map(|line| {
            if indented {
                line.trim_ascii_start()
            } else {
                line
            }
        });
        lines.find(|line| name(line).is_some_and(|name| name.eq_ignore_ascii_case(dsn)))?;
        let settings: Vec<_> = lines
            .take_while(|line| !line.starts_with('['))
            .map(|line| line.split_once('=').unwrap_or((line, "")))
            .collect();
        let value = |name: &str| {
            let mut settings = settings.iter();
            let found = settings.find(|(key, _)| key.trim_ascii_end().eq_ignore_ascii_case(name));
            found.map_or("", |(_, value)| value.trim_ascii()).to_owned()
        };
        Some(Entry {
            driver: value("Driver"),
            database: value("Database"),
        })
    }

    /// Whether this process may write to `file`, which is not touched.
    fn is_writable(file: &Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        std::ffi::CString::new(file.as_os_str().as_bytes())
            // SAFETY: the path is a string that outlives the call.
            .is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0)
    }

    fn user_file() -> PathBuf {
        match std::env::var_os("ODBCINI").filter(|file| !file.is_empty()) {
            Some(file) => file.into(),
            None => account_home().join(".odbc.ini"),
        }
    }

    fn system_files() -> Vec<PathBuf> {
        if let Some(mut file) = std::env::var_os("ODBCSYSINI") {
            file.push("/odbc.ini");
            return vec![file.into()];
        }
        // KiCad for macOS is built with Homebrew's unixODBC.
        let files: &[&str] = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            &["/opt/homebrew/etc/odbc.ini"]
        } else if cfg!(target_os = "macos") {
            &["/usr/local/etc/odbc.ini"]
        } else {
            // The second is openSUSE's and Gentoo's.
            &["/etc/odbc.ini", "/etc/unixODBC/odbc.ini"]
        };
        files.iter().map(PathBuf::from).collect()
    }

    /// The home folder of the user's account: unixODBC does not read `$HOME`.
    fn account_home() -> PathBuf {
        use std::os::unix::ffi::OsStrExt;
        let mut buffer = [0; 16384];
        let mut found = std::ptr::null_mut();
        // SAFETY: `passwd` is plain data that zeroes are valid for.
        let mut account: libc::passwd = unsafe { std::mem::zeroed() };
        // SAFETY: every pointer is to a live local, and the length is the
        // buffer's.
        unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &mut account,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            );
        }
        if found.is_null() || account.pw_dir.is_null() {
            return "/home".into();
        }
        // SAFETY: the call filled in the account, whose folder is a string in
        // `buffer`.
        let home = unsafe { std::ffi::CStr::from_ptr(account.pw_dir) };
        std::ffi::OsStr::from_bytes(home.to_bytes()).into()
    }
}

#[cfg(windows)]
mod registry {
    use super::Entry;
    use winreg::RegKey;
    use winreg::enums::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    };

    /// The entry of `dsn` and whose it is, or why there is none to use.
    pub(super) fn find(dsn: &str) -> Result<(&'static str, Entry), String> {
        // User data sources are the same for 32-bit and 64-bit programs.
        let lists = [
            (HKEY_CURRENT_USER, KEY_WOW64_64KEY),
            (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
            (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
        ];
        let list = r"Software\ODBC\ODBC.INI";
        let open =
            |(hive, view)| RegKey::predef(hive).open_subkey_with_flags(list, KEY_READ | view);
        find_in(lists.map(open), dsn)
    }

    /// The lists are the user's, the system's and its 32-bit one.
    pub(super) fn find_in(
        [user, system, system_32_bit]: [std::io::Result<RegKey>; 3],
        dsn: &str,
    ) -> Result<(&'static str, Entry), String> {
        let entry = |list: std::io::Result<RegKey>| {
            // A backslash would lead on to another key.
            let list = list.ok().filter(|_| !dsn.contains('\\'))?;
            let key = list.open_subkey(dsn).ok()?;
            let value = |name| key.get_value(name).unwrap_or_default();
            Some(Entry {
                driver: value("Driver"),
                database: value("Database"),
            })
        };
        if let Some(entry) = entry(user) {
            return Ok(("user", entry));
        }
        if let Some(entry) = entry(system) {
            return Ok(("system", entry));
        }
        Err(match entry(system_32_bit) {
            Some(_) => "is only a 32-bit system data source, which KiCad cannot use",
            None => "was not found among the user or the system data sources",
        }
        .to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(driver: &str, database: &str) -> Entry {
        Entry {
            driver: driver.to_owned(),
            database: database.to_owned(),
        }
    }

    /// Which entry real KiCad 11 used for each of these user files, but for
    /// the last three, which are `iniOpen`'s rules.
    #[cfg(not(windows))]
    #[test]
    fn an_ini_file_reads_as_unixodbc_reads_it() {
        for (text, expected) in [
            (
                "[parts]\r\ndriver = SQLite3 \r\ndatabase =  /good  \r\n",
                Some(entry("SQLite3", "/good")),
            ),
            (
                "[ODBC]\nTrace=0\n[Parts]\nDriver=SQLite3\nDatabase=/good\nDatabase=/other\n\
                 [Parts]\nDatabase=/other",
                Some(entry("SQLite3", "/good")),
            ),
            (
                "[Parts]\nDriver=SQLite3\n[Else]\nDatabase=/other",
                Some(entry("SQLite3", "")),
            ),
            (
                "[Parts]\nDriver=SQLite3\nDatabase\nDatabase=/a",
                Some(entry("SQLite3", "")),
            ),
            (
                "[Else]\n [Parts]\n Driver=SQLite3\n Database=/good\nDatabase=/other",
                Some(entry("SQLite3", "/good")),
            ),
            (
                "[Parts]\nDriver=SQLite3\n [Else]\nDatabase=/other",
                Some(entry("SQLite3", "")),
            ),
            ("[Else]\nDatabase=/other", None),
            (
                "# note\n\n[Parts]\n;Database=/b\nDatabase=/a=b ; c\u{a0} ",
                Some(entry("", "/a=b ; c\u{a0}")),
            ),
            ("text\n[Parts]\nDatabase=/other", None),
        ] {
            assert_eq!(ini::entry(text, "Parts", true), expected, "{text}");
        }
        assert!(is_whole_path("/100%/a%b%"));
    }

    #[cfg(not(windows))]
    #[test]
    fn an_entry_that_kicad_may_not_read_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name);
        for name in ["user", "etc", "other"] {
            std::fs::write(file(name), format!("[{name}]\n[Parts]\nDatabase=/{name}")).unwrap();
        }
        let system = [file("etc"), file("other")];
        let find = |user: &str, dsn: &str| ini::find_in(&file(user), &system, dsn);
        assert_eq!(find("user", "Parts"), Ok(("user", entry("", "/user"))));
        for dsn in ["Parts", "etc", "other"] {
            let two = find("absent", dsn).unwrap_err();
            assert!(two.contains("KiCad reads only one"), "{two}");
        }
        for system in [["etc", "gone"], ["gone", "etc"]] {
            let found = ini::find_in(&file("absent"), &system.map(file), "Parts");
            assert_eq!(found, Ok(("system", entry("", "/etc"))));
        }
        // KiCad 11 used either database, by whether it could write to the user's file.
        let text = "[indented]\n Database=/a\nDatabase=/b\n[Else]\n [section]";
        std::fs::write(file("indented"), text).unwrap();
        for dsn in ["indented", "section"] {
            let refused = ini::find_in(&file("user"), &[file("indented")], dsn).unwrap_err();
            assert!(refused.contains("is in the system's"), "{refused}");
            assert!(refused.contains("an indented line"), "{refused}");
        }
        let none = find("user", "None").unwrap_err();
        for name in ["user", "etc", "other"] {
            assert!(none.contains(&*file(name).to_string_lossy()), "{none}");
        }
    }

    /// KiCad 11 used the database at the end of the long comment.
    #[cfg(not(windows))]
    #[test]
    fn a_file_that_kicad_reads_otherwise_or_nobody_can_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name);
        for (name, length) in [("whole", 998), ("split", 999)] {
            let comment = "x".repeat(length);
            let text = format!("[Parts]\n;{comment}\nDatabase=/good");
            std::fs::write(file(name), text).unwrap();
        }
        let find = |user, system| ini::find_in(&file(user), &[file(system)], "Parts");
        assert_eq!(find("whole", "split"), Ok(("user", entry("", "/good"))));
        assert_eq!(find("none", "whole"), Ok(("system", entry("", "/good"))));
        std::fs::create_dir(file("folder")).unwrap();
        for (bad, why) in [("split", "999 bytes"), ("folder", "cannot be read")] {
            for refused in [find(bad, "whole"), find("none", bad)] {
                let refused = refused.unwrap_err();
                assert!(refused.contains(why), "{refused}");
                assert!(refused.contains(&*file(bad).to_string_lossy()), "{refused}");
            }
        }
    }

    /// KiCad 11 used the user's entry, the system's with `ODBC_SYSTEM_DSN`.
    #[cfg(not(windows))]
    #[test]
    fn a_search_of_one_file_only_is_refused() {
        for only in ["ODBC_USER_DSN", "ODBC_SYSTEM_DSN"] {
            let refused = ini::reads_both_files(Some(only.into())).unwrap_err();
            assert!(refused.contains(only), "{refused}");
        }
        for both in [None, Some("ODBC_BOTH_DSN"), Some("odbc_system_dsn")] {
            assert_eq!(ini::reads_both_files(both.map(Into::into)), Ok(()));
        }
    }

    /// KiCad 11 takes the database of such an entry from the system's file, or
    /// finds none. The link is how a tool such as home-manager installs it.
    #[cfg(not(windows))]
    #[test]
    fn an_entry_in_a_read_only_user_file_is_refused() {
        // SAFETY: geteuid() is always successful and touches no memory.
        if unsafe { libc::geteuid() } == 0 {
            // root may write to the file all the same.
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name);
        for name in ["stored", "system"] {
            std::fs::write(file(name), format!("[{name}]\n[Parts]\nDatabase=/{name}")).unwrap();
        }
        let mut permissions = file("stored").metadata().unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(file("stored"), permissions).unwrap();
        std::os::unix::fs::symlink(file("stored"), file("user")).unwrap();
        let find = |dsn: &str| ini::find_in(&file("user"), &[file("system")], dsn);
        let refused = find("Parts").unwrap_err();
        assert!(refused.contains("read-only"), "{refused}");
        assert_eq!(find("system"), Ok(("system", entry("", ""))));
    }

    /// Real keys, under one of the test's own.
    #[cfg(windows)]
    #[test]
    fn the_registry_reads_as_the_driver_manager_reads_it() {
        use winreg::{RegKey, enums::HKEY_CURRENT_USER};
        struct Remove(String);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&self.0);
            }
        }
        let root = Remove(format!(r"Software\copperpour-test-{}", std::process::id()));
        let list = |owner: &str| {
            let path = format!(r"{}\{owner}", root.0);
            let created = RegKey::predef(HKEY_CURRENT_USER).create_subkey(path);
            created.unwrap().0
        };
        let add = |owner: &str, dsn: &str| {
            let key = list(owner).create_subkey(dsn).unwrap().0;
            let driver = r"C:\Windows\system32\sqlite3odbc.dll";
            key.set_value("Driver", &driver).unwrap();
            key.set_value("Database", &format!(r"C:\{owner}.sqlite"))
                .unwrap();
            entry(driver, &format!(r"C:\{owner}.sqlite"))
        };
        let user = add("user", "Both");
        add("system", "Both");
        let system = add("system", "System");
        add("system_32", "Old");
        add("user", r"Nested\Name");
        let find = |dsn: &str| {
            registry::find_in(
                ["user", "system", "system_32"].map(|owner| Ok(list(owner))),
                dsn,
            )
        };
        assert_eq!(find("both"), Ok(("user", user)));
        assert_eq!(find("System"), Ok(("system", system)));
        assert!(find("Old").unwrap_err().contains("32-bit"));
        for name in ["None", r"Nested\Name"] {
            assert!(find(name).unwrap_err().contains("not found"), "{name}");
        }
        assert!(is_whole_path(r"C:\a") && !is_whole_path(r"C:\%TEMP%\a"));
    }
}
