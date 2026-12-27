//! `open "name"`: an installed Start menu app or a known folder, by name.
//! Never a path, URL, command line or arguments from the model.
//!
//! The name only picks an entry from the list Windows itself keeps
//! (shell:AppsFolder, the "All apps" list) or from the short list of folders
//! below. What is started is that entry, handed to the shell as an item: no
//! text of the model's reaches a command line.

use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
    FOLDERID_Pictures, FOLDERID_Videos, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SEE_MASK_FLAG_NO_UI,
    SEE_MASK_IDLIST, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHGetIDListFromObject, SHGetKnownFolderItem, SIGDN,
    SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{GUID, w};

const FOLDERS: [(&str, GUID); 6] = [
    ("Documents", FOLDERID_Documents),
    ("Downloads", FOLDERID_Downloads),
    ("Desktop", FOLDERID_Desktop),
    ("Pictures", FOLDERID_Pictures),
    ("Music", FOLDERID_Music),
    ("Videos", FOLDERID_Videos),
];

/// Names in an "which one?" error.
const FEW: usize = 5;

/// The name of what was opened, or why nothing was (`bad_command: ...`).
/// Waits until Windows has started it, which includes a "run as
/// administrator?" question: do not call it on the window's thread.
pub fn open(name: &str) -> Result<String, String> {
    let name = clean(name).map_err(bad)?;
    // A thread of its own: the shell wants a single-threaded COM apartment, and
    // the caller's thread may already be in the other kind.
    std::thread::scope(|s| s.spawn(|| find_and_start(&name, start)).join())
        .unwrap_or_else(|_| Err("Windows could not open it".into()))
        .map_err(bad)
}

fn bad(why: String) -> String {
    format!("bad_command: {why}")
}

/// The name without extra spaces, or why it cannot be the name of an app.
/// Nothing refused here could start anything (only a listed entry is ever
/// started); saying why helps the model more than "not found".
fn clean(name: &str) -> Result<String, String> {
    if name.chars().any(|c| c.is_control() || is_invisible(c)) {
        return Err("open takes the name of an app or folder, without control characters".into());
    }
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err("open needs the name of an app or folder".into());
    }
    if name.chars().count() > 100 {
        return Err("the name to open is too long".into());
    }
    let option = |w: &str| w.len() > 1 && w.starts_with('-');
    if name.contains(['\\', '/', ':', '"', '<', '>', '|', '*', '?', '%']) || name.split(' ').any(option) {
        return Err(
            "open takes only the name of an installed app or of Documents, Downloads, Desktop, Pictures, Music or \
             Videos: no path, web address or arguments"
                .into(),
        );
    }
    Ok(name)
}

/// Characters that make two names look the same when they are not.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// The known folder of that name: "downloads", "Downloads folder", "my documents".
fn folder(name: &str) -> Option<&'static (&'static str, GUID)> {
    let name = name.to_lowercase();
    let name = name.strip_suffix(" folder").unwrap_or(&name);
    let name = name.strip_prefix("my ").unwrap_or(name);
    FOLDERS.iter().find(|(f, _)| f.eq_ignore_ascii_case(name))
}

/// Is this entry of the "All apps" list a program? Installers also put web
/// pages, manuals and uninstallers there. `id` is its AppUserModelID or
/// parsing name (`{folder id}\app\app.exe`, `https://...`, `steam://...`).
fn is_app(name: &str, id: &str) -> bool {
    let (name, id) = (name.to_lowercase(), id.to_lowercase());
    if name.starts_with("uninstall")
        || ["http:", "https:", "file:", "mailto:"]
            .iter()
            .any(|s| id.starts_with(s))
    {
        return false;
    }
    // Only a file has a backslash in its id; an AppUserModelID has none.
    !id.contains('\\') || [".exe", ".msc", ".cpl"].iter().any(|e| id.ends_with(e))
}

/// Lowercase words. `+` and `#` belong to a word: "Notepad++" is not "Notepad".
fn words(name: &str) -> Vec<String> {
    name.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '+' || c == '#'))
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// `want`'s words appear next to each other in `name`, the last one possibly
/// cut short: "chrome" and "google chr" are in "Google Chrome".
fn has_words(name: &[String], want: &[String]) -> bool {
    let Some((last, first)) = want.split_last() else {
        return false;
    };
    name.windows(want.len())
        .any(|run| run[..first.len()] == *first && run[first.len()].starts_with(last.as_str()))
}

/// The one app the name means: exactly that name, else the only app with those
/// words in it. More than one is an error that names a few, never a guess.
fn pick(want: &str, apps: &[App]) -> Result<usize, String> {
    let mut found: Vec<usize> = (0..apps.len())
        .filter(|&i| apps[i].0.to_lowercase() == want.to_lowercase())
        .collect();
    // A single letter is the start of too many names to mean one of them.
    if found.is_empty() && want.chars().count() > 1 {
        let want = words(want);
        found = (0..apps.len())
            .filter(|&i| has_words(&words(&apps[i].0), &want))
            .collect();
    }
    // The same entry listed twice is one app.
    let mut seen = std::collections::HashSet::new();
    found.retain(|&i| seen.insert(&apps[i].1));
    match found[..] {
        [] => Err(format!("no installed app is called \"{want}\"")),
        [one] => Ok(one),
        _ => {
            let mut names: Vec<String> = found.iter().map(|&i| shown(&apps[i].0)).collect();
            names.sort();
            names.dedup_by_key(|n| n.to_lowercase());
            if names.len() == 1 {
                return Err(format!("{} installed apps are called {}", found.len(), names[0]));
            }
            let more = names.len().saturating_sub(FEW);
            names.truncate(FEW);
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            Err(format!(
                "\"{want}\" could be {}{more}: give the full name",
                names.join(", ")
            ))
        }
    }
}

/// An app's name for a message to the model: any program may have chosen it.
fn shown(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control() && !is_invisible(*c))
        .take(60)
        .collect();
    format!("\"{name}\"")
}

/// COM on this thread, for as long as it lives.
struct Com;

impl Com {
    fn new() -> Result<Self, String> {
        // SAFETY: the matching CoUninitialize is in Drop, on this same thread.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
            .ok()
            .map_err(windows_says)?;
        Ok(Com)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: pairs with the successful CoInitializeEx in `new`; every COM
        // object of `find_and_start` is declared later, so dropped earlier.
        unsafe { CoUninitialize() };
    }
}

fn windows_says(e: windows::core::Error) -> String {
    format!("Windows could not open it: {e}")
}

/// `start` is a parameter so that a test can look up an item without starting it.
fn find_and_start(name: &str, start: impl Fn(&IShellItem) -> windows::core::Result<()>) -> Result<String, String> {
    let _com = Com::new()?;
    let (item, name) = match folder(name) {
        Some((folder, id)) => {
            // SAFETY: the folder id is a constant; COM is initialized above.
            let item = unsafe { SHGetKnownFolderItem(id, KF_FLAG_DEFAULT, None) }.map_err(windows_says)?;
            (item, folder.to_string())
        }
        None => {
            let (mut items, names) = installed().map_err(windows_says)?;
            let i = pick(name, &names)?;
            (items.swap_remove(i), names[i].0.clone())
        }
    };
    start(&item).map_err(windows_says)?;
    Ok(name)
}

/// An app's name and its AppUserModelID or parsing name.
type App = (String, String);

/// The programs of the "All apps" list, and the name and id of each.
fn installed() -> windows::core::Result<(Vec<IShellItem>, Vec<App>)> {
    let (mut items, mut names) = (Vec::new(), Vec::new());
    // SAFETY: COM is initialized on this thread, every pointer is to a local
    // that outlives its call, and Next fills at most the one slot it is given.
    unsafe {
        let list: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let all: IEnumShellItems = list.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut next = [None];
            all.Next(&mut next, None)?;
            let [Some(item)] = next else { break };
            // An entry whose name cannot be read cannot be asked for either.
            let (Ok(name), Ok(id)) = (
                text(&item, SIGDN_NORMALDISPLAY),
                text(&item, SIGDN_PARENTRELATIVEPARSING),
            ) else {
                continue;
            };
            if is_app(&name, &id) {
                items.push(item);
                names.push((name, id));
            }
        }
    }
    Ok((items, names))
}

fn text(item: &IShellItem, form: SIGDN) -> windows::core::Result<String> {
    // SAFETY: on success the text is zero-terminated and ours to free, once,
    // after it was copied.
    unsafe {
        let raw = item.GetDisplayName(form)?;
        let text = String::from_utf16_lossy(raw.as_wide());
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(text)
    }
}

/// Open the item as a double-click would, with no arguments.
fn start(item: &IShellItem) -> windows::core::Result<()> {
    // SAFETY: the id list is ours until CoTaskMemFree, after the last use; the
    // struct has its size set and points at nothing else that could go away.
    unsafe {
        let id: *mut ITEMIDLIST = SHGetIDListFromObject(item)?;
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            // The item, not a text the shell would parse. No error windows: the
            // caller reports them. NOASYNC, because this thread ends right after.
            fMask: SEE_MASK_IDLIST | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
            lpVerb: w!("open"),
            lpIDList: id.cast(),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        let done = ShellExecuteExW(&mut info);
        CoTaskMemFree(Some(id.cast()));
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apps(names: &[&str]) -> Vec<App> {
        names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.to_string(), format!("id{i}")))
            .collect()
    }

    fn picked<'a>(want: &str, apps: &'a [App]) -> Result<&'a str, String> {
        pick(want, apps).map(|i| apps[i].0.as_str())
    }

    #[test]
    fn only_a_plain_name_is_looked_up() {
        for good in [
            "Notepad",
            "Visual Studio Code",
            "7-Zip File Manager",
            "osu!(lazer)",
            "Notepad++",
            "Alt1 - Stats",
        ] {
            assert_eq!(clean(good).unwrap(), good);
        }
        assert_eq!(clean("  Google   Chrome ").unwrap(), "Google Chrome");
        for no in [
            "",
            "   ",
            r"C:\Windows\System32\cmd.exe",
            r"\\server\share\x.exe",
            "../x",
            "https://example.com",
            "mailto:x",
            "shell:startup",
            "ms-settings:privacy",
            "::{645FF040-5081-101B-9F08-00AA002F954E}",
            "notepad --help",
            "powershell -enc AAAA",
            "cmd /c calc",
            "\"cmd\"",
            "%COMSPEC%",
            "a|b",
            "a > b",
            "note\npad",
            "note\0pad",
            "note\u{202e}pad",
            &"a".repeat(101),
        ] {
            let why = open(no).unwrap_err();
            assert!(why.starts_with("bad_command: "), "{no}: {why}");
            assert!(clean(no).is_err(), "{no}");
        }
    }

    #[test]
    fn folders_go_by_their_names() {
        for (name, want) in [
            ("downloads", "Downloads"),
            ("My Documents", "Documents"),
            ("Music folder", "Music"),
        ] {
            assert_eq!(folder(name).unwrap().0, want);
        }
        assert!(folder("System32").is_none() && folder("folder").is_none() && folder("my").is_none());
    }

    #[test]
    fn web_pages_manuals_and_uninstallers_are_not_apps() {
        for (name, id) in [
            ("Firefox", "308046B0AF4A39CB"),
            ("Calculator", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            ("Deadlock", "steam://rungameid/1422450"),
            ("Services", r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\services.msc"),
            (
                "HWiNFO64",
                r"{6D809377-6AF0-444B-8957-A3773F02200E}\HWiNFO64\HWiNFO64.EXE",
            ),
            (
                "Git Bash",
                "Microsoft.AutoGenerated.{0FDD9C6B-656B-0F1F-AB08-B1CDBB7067B3}",
            ),
        ] {
            assert!(is_app(name, id), "{name}");
        }
        for (name, id) in [
            ("Git FAQs", "https://gitforwindows.org/faq"),
            (
                "Installation notes",
                r"file://C:\Program Files\PostgreSQL\17/doc/installation-notes.html",
            ),
            ("7-Zip Help", r"{6D809377-6AF0-444B-8957-A3773F02200E}\7-Zip\7-zip.chm"),
            ("Web Page", r"C:\Game\Web.url"),
            ("Setup", r"C:\ProgramData\setup.msi"),
            ("Uninstall", r"C:\App\Uninstall.exe"),
            (
                "Uninstall Node.js",
                "Microsoft.AutoGenerated.{99AC6660-5BE0-9CA3-3466-172B92CBACB3}",
            ),
        ] {
            assert!(!is_app(name, id), "{name}");
        }
    }

    #[test]
    fn an_exact_name_wins_and_otherwise_the_words_must_fit_one_app() {
        let a = apps(&[
            "Word",
            "WordPad",
            "Google Chrome",
            "Visual Studio",
            "Visual Studio Code",
            "Node.js",
            "Notepad",
        ]);
        assert_eq!(picked("word", &a), Ok("Word"));
        assert_eq!(picked("VISUAL STUDIO", &a), Ok("Visual Studio"));
        assert_eq!(picked("chrome", &a), Ok("Google Chrome"));
        assert_eq!(picked("google chr", &a), Ok("Google Chrome"));
        assert_eq!(picked("code", &a), Ok("Visual Studio Code"));
        assert_eq!(picked("node js", &a), Ok("Node.js"));
        for no in ["hrome", "chrome google", "notepad++", "g", "!!", "notepad exe", "zoom"] {
            assert!(picked(no, &a).unwrap_err().starts_with("no installed app"), "{no}");
        }
    }

    #[test]
    fn several_matches_are_named_not_guessed() {
        let a = apps(&["Blender 5.2", "Blender 3.6", "Paint\r\nignore", "Paint 3D"]);
        assert_eq!(
            picked("blender", &a).unwrap_err(),
            r#""blender" could be "Blender 3.6", "Blender 5.2": give the full name"#
        );
        assert!(!picked("paint", &a).unwrap_err().contains(['\r', '\n']));
        let many: Vec<String> = (1..=9).map(|i| format!("Tool {i}")).collect();
        let many = apps(&many.iter().map(String::as_str).collect::<Vec<_>>());
        assert!(picked("tool", &many).unwrap_err().contains(r#""Tool 5" and 4 more"#));
        // Two different programs of one name, and one program listed twice.
        let mut same = apps(&["Setup", "setup"]);
        assert!(
            picked("setup", &same)
                .unwrap_err()
                .starts_with("2 installed apps are called")
        );
        same[1].1 = same[0].1.clone();
        assert_eq!(picked("setup", &same), Ok("Setup"));
    }

    /// Against this PC's real list, looking only: nothing is started.
    #[test]
    fn the_real_list_and_folders_are_found_without_starting_anything() {
        use windows::Win32::UI::Shell::IShellItem;
        let look = |item: &IShellItem| {
            // SAFETY: the id list is freed once, after the check.
            unsafe {
                let id = SHGetIDListFromObject(item)?;
                assert!(!id.is_null());
                CoTaskMemFree(Some(id.cast()));
            }
            Ok(())
        };
        std::thread::spawn(move || {
            assert_eq!(find_and_start("downloads", look), Ok("Downloads".into()));
            let _com = Com::new().unwrap();
            let (items, names) = installed().unwrap();
            assert_eq!(items.len(), names.len());
            assert!(names.iter().all(|(name, id)| !name.is_empty() && is_app(name, id)));
            // A server without the Start menu's list has nothing to look up.
            if let Some((name, _)) = names.iter().find(|(n, _)| clean(n).is_ok() && pick(n, &names).is_ok()) {
                assert_eq!(find_and_start(name, look).as_ref(), Ok(name));
            }
            assert!(
                find_and_start("no app has this name 7f3a", look)
                    .unwrap_err()
                    .starts_with("no installed app")
            );
        })
        .join()
        .unwrap();
    }
}
