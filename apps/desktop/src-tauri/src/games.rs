//! Telling a game's window from any other, for the Studio's Game and Window sources. There
//! is no one sign of a game, so three are looked for, and any one is enough:
//!
//! - Windows itself took the program for a game once (it keeps a list for Game Mode and
//!   the Game Bar, under `HKCU\System\GameConfigStore\Children`);
//! - it was installed where a game shop installs its games (Steam, Epic, Xbox, GOG, EA,
//!   Ubisoft, Riot);
//! - its file is named the way Unreal Engine names a shipped game's.
//!
//! A game none of these knows is still a window: the Studio lists every window under
//! Game too, after the ones found here, so one can be picked as a game by hand.

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
    RegOpenKeyExW,
};
use windows::core::{PCWSTR, PWSTR, w};

/// Folders game shops install into, as part of a path, in lower case.
const SHOP_FOLDERS: [&str; 9] = [
    "\\steamapps\\common\\",
    "\\epic games\\",
    "\\xboxgames\\",
    "\\gog galaxy\\games\\",
    "\\gog games\\",
    "\\ea games\\",
    "\\origin games\\",
    "\\ubisoft game launchers\\games\\",
    "\\riot games\\",
];
/// The shops' own programs, which live in those folders and are not games.
const NOT_GAMES: [&str; 4] = [
    "\\epic games\\launcher\\",
    "\\riot games\\riot client\\",
    "\\steamapps\\common\\steamworks shared\\",
    "\\steamapps\\common\\steamvr\\",
];
/// How many programs are read from Windows's list, at most.
const MOST_KNOWN: u32 = 2000;

/// The programs Windows has taken for games, by where their file is, in lower case. Empty
/// when its list cannot be read.
pub fn known_to_windows() -> Vec<String> {
    let mut found = Vec::new();
    unsafe {
        let mut children = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, w!("System\\GameConfigStore\\Children"), None, KEY_READ, &mut children) != ERROR_SUCCESS {
            return found;
        }
        for i in 0..MOST_KNOWN {
            let mut name = [0u16; 128];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(children, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None) != ERROR_SUCCESS {
                break;
            }
            let mut path = [0u16; 1024];
            let mut bytes = (path.len() * 2) as u32;
            let read = RegGetValueW(
                children,
                PCWSTR(name.as_ptr()),
                w!("MatchedExeFullPath"),
                RRF_RT_REG_SZ,
                None,
                Some(path.as_mut_ptr() as *mut _),
                Some(&mut bytes),
            );
            if read == ERROR_SUCCESS {
                let units = (bytes as usize / 2).min(path.len());
                let text = String::from_utf16_lossy(&path[..units]);
                let text = text.trim_end_matches('\0').to_lowercase();
                if !text.is_empty() {
                    found.push(text);
                }
            }
        }
        let _ = RegCloseKey(children);
    }
    found
}

/// Whether the program `exe` (its file's name), found at `path`, is a game. `known`:
/// [`known_to_windows`].
pub fn is_game(exe: &str, path: Option<&str>, known: &[String]) -> bool {
    let exe = exe.to_lowercase();
    if exe.ends_with("-win64-shipping.exe") || exe.ends_with("-wingdk-shipping.exe") {
        return true;
    }
    let Some(path) = path.map(str::to_lowercase) else {
        return false;
    };
    if NOT_GAMES.iter().any(|n| path.contains(n)) {
        return false;
    }
    known.contains(&path) || SHOP_FOLDERS.iter().any(|f| path.contains(f))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn games_are_told_by_where_they_are_and_what_they_are_called() {
        let known = vec!["d:\\emulators\\dolphin\\dolphin.exe".to_string()];
        let game = |exe: &str, path: Option<&str>| is_game(exe, path, &known);
        // Unreal's name for a shipped game is enough, even when the process may not be asked where it is.
        assert!(game("FortniteClient-Win64-Shipping.exe", None));
        assert!(game("eldenring.exe", Some("C:\\Program Files (x86)\\Steam\\steamapps\\common\\ELDEN RING\\Game\\eldenring.exe")));
        assert!(game("Dolphin.exe", Some("D:\\Emulators\\Dolphin\\Dolphin.exe")));
        // A shop's own program is not a game, and neither is anything else.
        assert!(!game("EpicGamesLauncher.exe", Some("C:\\Program Files (x86)\\Epic Games\\Launcher\\Portal\\Binaries\\Win64\\EpicGamesLauncher.exe")));
        assert!(!game("chrome.exe", Some("C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe")));
        assert!(!game("notepad.exe", None));
    }

    #[test]
    fn windows_own_list_is_read_without_failing() {
        // Whatever this PC has there: read, every entry a path in lower case.
        for path in known_to_windows() {
            assert_eq!(path, path.to_lowercase());
        }
    }
}
